//! Home: the day in a line, what the agents ask, the notes they left while
//! the owner was away, and what runs next, as the phone's Home shows them.
//! Answering a question sends the answer to the agent's chat.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use gpui_kit::{Context, EventEmitter, IntoElement, Render, SharedString, Task, Window};
use renoa_rcp_wire::{HostMethod, TaskId};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::{
    link::{Command, host::Answer},
    sheets::{
        Host, Loaded, Member, Page, apps,
        routines::held::{Automation, Observation, own},
    },
    theme::Palette,
};
use feed::Held;

pub mod feed;

/// How often Home reads the feed again on its own.
const READ_EVERY: Duration = Duration::from_secs(60);

/// How many routines Home shows coming up.
const COMING: usize = 3;

/// What Home asks of the chats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeEvent {
    /// Opens this chat.
    Open(TaskId),
    Sheet(Page),
}

/// An enabled app/MCP connection surfaced on Home and in the sidebar status strip.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ConnectedApp {
    pub connection: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub on: bool,
}

impl ConnectedApp {
    /// Plain human-readable name for display and icon lookup.
    pub fn label(&self) -> String {
        apps::label_for(self.name.as_deref(), &self.connection)
    }
}

#[derive(Debug, Default, Deserialize)]
struct HomeApps {
    #[serde(default)]
    apps: Vec<ConnectedApp>,
}

pub struct Home {
    host: Host,
    commands: mpsc::UnboundedSender<Command>,
    members: Vec<Member>,
    feed: Loaded<Held>,
    /// The routines that run next, soonest first.
    coming: Vec<Automation>,
    /// Enabled apps connected to the owner's primary (or first) agent.
    apps: Vec<ConnectedApp>,
    reading: bool,
    /// The run asked of each failed routine the Host has not confirmed, by
    /// its feed item: asked again, it is the same run.
    runs: HashMap<Uuid, Uuid>,
    /// Something that did not go through, said once.
    refused: Option<SharedString>,
    here_zone: Option<String>,
    /// Whether Renoa can be reached, as the chats last heard.
    linked: bool,
    _reads: Task<()>,
}

impl EventEmitter<HomeEvent> for Home {}

impl Home {
    pub fn new(
        commands: mpsc::UnboundedSender<Command>,
        members: Vec<Member>,
        cx: &mut Context<Self>,
    ) -> Self {
        let _reads = cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |home, cx| home.read(cx)).is_err() {
                    return;
                }
                cx.background_executor().timer(READ_EVERY).await;
            }
        });
        Self {
            host: Host(commands.clone()),
            commands,
            members,
            feed: Loaded::Waiting,
            coming: Vec::new(),
            apps: Vec::new(),
            reading: false,
            runs: HashMap::new(),
            refused: None,
            here_zone: iana_time_zone::get_timezone().ok(),
            linked: false,
            _reads,
        }
    }

    pub fn set_members(&mut self, members: Vec<Member>, cx: &mut Context<Self>) {
        if self.members != members {
            let prev_target = self.apps_agent();
            self.members = members;
            if self.apps_agent() != prev_target && self.apps_agent().is_some() && self.linked {
                self.read_apps(cx);
            }
            cx.notify();
        }
    }

    /// Enabled apps connected to the primary agent, sorted alphabetically.
    pub fn connected_apps(&self) -> &[ConnectedApp] {
        &self.apps
    }

    fn apps_agent(&self) -> Option<Uuid> {
        self.members
            .iter()
            .find(|member| member.primary)
            .or_else(|| self.members.first())
            .map(|member| member.host_id)
    }

    /// Reads the connected apps for the primary agent when members arrive
    /// after the initial feed read.
    fn read_apps(&mut self, cx: &mut Context<Self>) {
        let Some(agent_id) = self.apps_agent() else {
            return;
        };
        let host = self.host.clone();
        cx.spawn(async move |this, cx| {
            let fetched = host
                .get::<HomeApps>(format!("/v1/host/agents/{agent_id}/apps"))
                .await;
            let _ = this.update(cx, |home, cx| {
                if let Answer::Said(found) = fetched {
                    home.apps = enabled_apps(found.apps);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Hears whether Renoa can be reached; once it can again, Home reads
    /// what it may have missed.
    pub fn set_linked(&mut self, linked: bool, cx: &mut Context<Self>) {
        let back = linked && !self.linked;
        self.linked = linked;
        if back {
            self.read(cx);
        }
    }

    /// How many things wait on the owner, once the feed is read: each
    /// question this Mac can answer, and each failed routine.
    pub fn needing_you(&self) -> Option<usize> {
        match &self.feed {
            Loaded::Ready(held) => Some(held.needing_you(|agent| self.member(agent).is_some())),
            Loaded::Waiting | Loaded::Unread => None,
        }
    }

    /// Reads the feed, every page of it, and the routines; a read already
    /// on its way is enough.
    pub fn read(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            return;
        }
        self.reading = true;
        let host = self.host.clone();
        let apps_agent = self.apps_agent();
        cx.spawn(async move |this, cx| {
            let first = host.get::<feed::Page>(feed::page_path(None)).await;
            let read = match first {
                Answer::Said(first) => {
                    let mut items = first.items.clone();
                    let mut at = feed::next(None, &first);
                    let mut whole = true;
                    while let Some(before) = at {
                        // Home went, as at sign-out: the session is not kept
                        // up for it.
                        if this.upgrade().is_none() {
                            return;
                        }
                        match host.get::<feed::Page>(feed::page_path(Some(before))).await {
                            Answer::Said(older) => {
                                at = feed::next(Some(before), &older);
                                items.extend(older.items);
                            }
                            _ => {
                                whole = false;
                                break;
                            }
                        }
                    }
                    whole.then_some((first.today, items))
                }
                _ => None,
            };
            let coming = host.get::<Observation>("/v1/host".to_owned()).await;
            let fetched_apps = match apps_agent {
                Some(agent_id) => Some(
                    host.get::<HomeApps>(format!("/v1/host/agents/{agent_id}/apps"))
                        .await,
                ),
                None => None,
            };
            let _ = this.update(cx, |home, cx| {
                home.reading = false;
                match (read, &mut home.feed) {
                    (Some((today, items)), Loaded::Ready(held)) => held.read(today, items),
                    (Some((today, items)), shown) => {
                        let mut held = Held::default();
                        held.read(today, items);
                        *shown = Loaded::Ready(held);
                    }
                    // What is shown stays while Renoa is out of reach.
                    (None, Loaded::Ready(_)) => {}
                    (None, shown) => *shown = Loaded::Unread,
                }
                if let Answer::Said(observed) = coming {
                    home.coming = soonest(own(observed.automations));
                }
                if let Some(Answer::Said(found)) = fetched_apps {
                    home.apps = enabled_apps(found.apps);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn held(&mut self) -> Option<&mut Held> {
        match &mut self.feed {
            Loaded::Ready(held) => Some(held),
            Loaded::Waiting | Loaded::Unread => None,
        }
    }

    fn member(&self, agent: Uuid) -> Option<&Member> {
        self.members.iter().find(|member| member.host_id == agent)
    }

    /// The newest unanswered question waiting on the owner from `host_agent`.
    pub fn ask_for_agent(&self, host_agent: Uuid) -> Option<feed::Item> {
        let Loaded::Ready(held) = &self.feed else {
            return None;
        };
        held.asks()
            .into_iter()
            .find(|item| item.agent.id == host_agent)
            .cloned()
    }

    /// Sends `choice` to the asking agent's chat, naming the question when it
    /// was asked in another conversation, which is then put away. The
    /// question hides at once and shows again if Renoa refuses the answer.
    pub fn answer(&mut self, id: Uuid, choice: String, cx: &mut Context<Self>) {
        let Some(ask) = self.held().and_then(|held| held.item(id)).cloned() else {
            return;
        };
        let Some(member) = self.member(ask.agent.id).cloned() else {
            return;
        };
        if !self.linked {
            self.refused = Some("Renoa can't be reached just now. Answer once it's back.".into());
            cx.notify();
            return;
        }
        let chat = member.task_id;
        let choice = choice.trim().to_owned();
        let elsewhere = Uuid::parse_str(&ask.subject_id).ok() != Some(chat.as_uuid());
        let text = if elsewhere {
            feed::from_elsewhere(&ask.body, &choice)
        } else {
            choice
        };
        let (sent, heard) = oneshot::channel();
        // Renoa takes a message only in a chat this Mac has opened; opening
        // one already open changes nothing.
        let follow = Command::Follow {
            task_id: chat,
            node_id: member.node_id,
            target: member.target,
            after: None,
        };
        let send = Command::Send {
            task_id: chat,
            text,
            context: None,
            attachments: Vec::new(),
            steer: false,
            sent: Some(sent),
        };
        if self.commands.send(follow).is_err() || self.commands.send(send).is_err() {
            return;
        }
        if let Some(held) = self.held() {
            held.deal(id);
        }
        self.refused = None;
        cx.notify();
        let host = self.host.clone();
        cx.spawn(async move |this, cx| {
            let took = heard.await.unwrap_or(false);
            if took && elsewhere {
                // The answer is sent, so the question stays hidden here even
                // if the Host cannot be told now.
                let _ = host.call(HostMethod::Post, dismissal(id), None).await;
            }
            let _ = this.update(cx, |home, cx| {
                if !took {
                    if let Some(held) = home.held() {
                        held.restore(id);
                    }
                    home.refused = Some("Renoa couldn't send that answer. Try again.".into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn dismiss(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(held) = self.held() else {
            return;
        };
        held.deal(id);
        self.refused = None;
        cx.notify();
        let host = self.host.clone();
        cx.spawn(async move |this, cx| {
            let answer = host.call(HostMethod::Post, dismissal(id), None).await;
            let _ = this.update(cx, |home, cx| {
                if !matches!(answer, Answer::Said(_) | Answer::Missing) {
                    if let Some(held) = home.held() {
                        held.restore(id);
                    }
                    home.refused = Some("Renoa couldn't put that away just now.".into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs a failed routine again, then puts its note away on the Host,
    /// which opens a new one if the routine fails again. A routine the Host
    /// no longer has is put away too.
    fn run_again(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(routine) = self
            .held()
            .and_then(|held| held.item(id))
            .filter(|problem| problem.can_retry())
            .map(|problem| problem.subject_id.clone())
        else {
            return;
        };
        let operation_id = *self.runs.entry(id).or_insert_with(Uuid::new_v4);
        if let Some(held) = self.held() {
            held.deal(id);
        }
        self.refused = None;
        cx.notify();
        let body = serde_json::json!({ "operation_id": operation_id }).to_string();
        let host = self.host.clone();
        cx.spawn(async move |this, cx| {
            let path = format!("/v1/host/automations/{routine}/run");
            let answer = host.call(HostMethod::Post, path, Some(body)).await;
            if !matches!(answer, Answer::Later | Answer::Lost) {
                // Hidden here either way; a note the Host keeps shows again
                // once it closes or a later read finds it.
                let _ = host.call(HostMethod::Post, dismissal(id), None).await;
            }
            let _ = this.update(cx, |home, cx| {
                if matches!(answer, Answer::Later | Answer::Lost) {
                    if let Some(held) = home.held() {
                        held.restore(id);
                    }
                    home.refused = Some(
                        "Renoa couldn't confirm that routine started. Try again in a moment."
                            .into(),
                    );
                } else {
                    home.runs.remove(&id);
                    if answer == Answer::Missing {
                        home.refused = Some("That routine is gone.".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn dismissal(id: Uuid) -> String {
    format!("/v1/host/feed/items/{id}/dismissal")
}

/// The routines that are on, soonest first, as many as Home shows.
fn soonest(mut routines: Vec<Automation>) -> Vec<Automation> {
    routines.retain(|routine| routine.enabled);
    routines.sort_by_key(|routine| routine.next_due_ms);
    routines.truncate(COMING);
    routines
}

/// Enabled apps deduplicated by connection and sorted alphabetically by label.
fn enabled_apps(apps: Vec<ConnectedApp>) -> Vec<ConnectedApp> {
    let mut seen = HashSet::new();
    let mut enabled: Vec<ConnectedApp> = apps
        .into_iter()
        .filter(|app| app.on && seen.insert(app.connection.clone()))
        .collect();
    enabled.sort_by_cached_key(|app| app.label().to_ascii_lowercase());
    enabled
}

mod cards;
mod view;

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        view::render(self, Palette::of(window, cx), cx)
    }
}

#[cfg(test)]
mod tests;
