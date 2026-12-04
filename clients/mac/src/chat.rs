//! The one chat the app keeps with each agent, and the lines it shows.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    time::{Duration, Instant},
};

use renoa_protocol::{
    AgentMessageKind, CommandId, CommandInput, ExecutionEventKind, ExecutionTerminal, LiveActivity,
    normalize_activity,
};
pub use renoa_rcp_wire::app_chat_task_id;
use renoa_rcp_wire::{TaskEvent, TaskEventKind};
use serde::{Deserialize, Serialize};

/// What kind of agent-to-agent exchange a compact pill represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExchangeKind {
    /// This chat's agent sent a message to `peer` via `message_agent`.
    Sent,
    /// `peer` sent a request to this chat's agent; responses on that command
    /// fold into [`AgentExchange::replies`] so the main chat stays quiet.
    Received,
    /// `peer` replied to an earlier message from this chat's agent.
    Replied,
    /// `peer` could not answer an earlier message from this chat's agent.
    Failed,
}

/// One folded reply turn inside an [`AgentExchange`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExchangeTurn {
    pub text: String,
    pub failed: bool,
}

/// Compact summary and expandable thread of an agent-to-agent exchange.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentExchange {
    pub peer: String,
    pub kind: ExchangeKind,
    pub replies: Vec<ExchangeTurn>,
}

impl AgentExchange {
    /// Short one-line label for the collapsed pill.
    pub fn pill_label(&self, self_name: &str) -> String {
        let self_name = self_name.trim();
        match self.kind {
            ExchangeKind::Sent => {
                if self_name.is_empty() {
                    format!("Messaged {}", self.peer)
                } else {
                    format!("{self_name} messaged {}", self.peer)
                }
            }
            ExchangeKind::Received => {
                if self_name.is_empty() {
                    format!("{} messaged", self.peer)
                } else {
                    format!("{} messaged {self_name}", self.peer)
                }
            }
            ExchangeKind::Replied => format!("{} replied", self.peer),
            ExchangeKind::Failed => format!("{} couldn't answer", self.peer),
        }
    }
}

/// Who said a line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Speaker {
    Owner,
    /// The agent of this chat.
    Agent,
    /// A compact, expandable agent-to-agent exchange pill.
    AgentExchange(AgentExchange),
}

impl Speaker {
    /// Short heading for an agent exchange (without knowing the local chat's agent name).
    #[cfg(test)]
    pub fn heading(&self) -> Option<String> {
        let Self::AgentExchange(exchange) = self else {
            return None;
        };
        Some(match exchange.kind {
            ExchangeKind::Sent => format!("Messaged {}", exchange.peer),
            ExchangeKind::Received => format!("Message from {}", exchange.peer),
            ExchangeKind::Replied => format!("{} replied", exchange.peer),
            ExchangeKind::Failed => format!("{} couldn't answer", exchange.peer),
        })
    }
}

/// One line of a chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub speaker: Speaker,
    pub text: String,
    /// Whether the line says a turn failed rather than what the agent said.
    pub failed: bool,
    /// When it was said, in Unix milliseconds. An owner's line has no time of
    /// its own: it takes the time the agent began answering it.
    pub at_ms: Option<i64>,
}

/// How long after it was said a line still counts as new: a replay of older
/// lines, on first opening a chat, comes in still.
const FRESH_FOR_MS: i64 = 30_000;

/// How long a new line takes to come in.
const COMING_IN: Duration = Duration::from_millis(600);

/// A chat as its task's events tell it, in order, each event once.
#[derive(Debug, Default)]
pub struct Transcript {
    lines: Vec<Line>,
    /// When each line arrived, if it was new then.
    arrived: Vec<Option<Instant>>,
    through: Option<u64>,
    working: bool,
    doing: Option<String>,
    active_command: Option<CommandId>,
    latest_command: Option<CommandId>,
    terminated: HashSet<CommandId>,
    /// Incoming `Request` commands whose replies fold into their exchange pill.
    request_lines: HashMap<CommandId, usize>,
    /// In-flight `message_agent` tool calls awaiting a non-error `ToolFinished`.
    pending_sends: HashMap<(CommandId, String), (String, String)>,
    /// Until when the avatar should animate live talking lip-sync.
    speaking_until: Option<Instant>,
}

impl Transcript {
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// The last sequence applied, to attach after when reconnecting.
    pub const fn through(&self) -> Option<u64> {
        self.through
    }

    /// Whether the agent is answering.
    pub const fn working(&self) -> bool {
        self.working
    }

    /// Plain-text one-line summary of what the agent is currently doing, if any.
    pub fn doing(&self) -> Option<&str> {
        self.doing.as_deref()
    }

    /// Whether the agent is actively streaming or just delivered a fresh reply.
    pub fn speaking(&self) -> bool {
        self.speaking_until
            .is_some_and(|until| Instant::now() < until)
    }

    /// The command a stop would cancel: the active command, or else the latest
    /// non-terminated command while the agent is working.
    pub fn running_command(&self) -> Option<CommandId> {
        if !self.working {
            return None;
        }
        self.active_command
            .filter(|id| !self.terminated.contains(id))
            .or_else(|| {
                self.latest_command
                    .filter(|id| !self.terminated.contains(id))
            })
    }

    /// Whether the line at `index` is still coming in: it was new when it
    /// arrived, a moment ago. Decided once, so a line scrolled away and back
    /// does not come in again.
    pub fn coming_in(&self, index: usize) -> bool {
        self.arrived
            .get(index)
            .copied()
            .flatten()
            .is_some_and(|arrived| arrived.elapsed() < COMING_IN)
    }

    /// Applies `event`, arriving at `now_ms` by this Mac's clock, unless an
    /// event at or past its sequence already was: a replay after a reconnect
    /// repeats events. Returns the lines that took its time, which may now
    /// show a time above them.
    pub fn apply(&mut self, event: &TaskEvent, now_ms: i64) -> Option<Range<usize>> {
        if self
            .through
            .is_some_and(|through| event.sequence <= through)
        {
            return None;
        }
        self.through = Some(event.sequence);
        match &event.kind {
            TaskEventKind::CommandSubmitted { command } => {
                let CommandInput::Text {
                    text,
                    quiet,
                    author,
                    ..
                } = &command.input;
                // Commands run one at a time in the order they arrive, so one
                // that comes in while another runs, such as another agent's
                // message, waits: the running one keeps its activity.
                if self
                    .latest_command
                    .is_none_or(|latest| self.terminated.contains(&latest))
                {
                    self.latest_command = Some(command.command_id);
                    self.doing = None;
                }
                // Each is new until its time says otherwise.
                if let Some(origin) = &command.origin {
                    let kind = match origin.kind {
                        AgentMessageKind::Request => ExchangeKind::Received,
                        AgentMessageKind::Reply => ExchangeKind::Replied,
                        AgentMessageKind::Failure => ExchangeKind::Failed,
                    };
                    let speaker = Speaker::AgentExchange(AgentExchange {
                        peer: origin.name.clone(),
                        kind,
                        replies: Vec::new(),
                    });
                    self.say(speaker, text, false, None, true);
                    if kind == ExchangeKind::Received {
                        self.request_lines
                            .insert(command.command_id, self.lines.len() - 1);
                    }
                } else if !quiet && author.is_principal() {
                    // A quiet command is not the owner speaking.
                    self.say(Speaker::Owner, text, false, None, true);
                }
                None
            }
            TaskEventKind::ExecutionEvent { command_id, event } => {
                let at_ms = Some(event.recorded_at_ms);
                let fresh = now_ms - event.recorded_at_ms < FRESH_FOR_MS;
                let untimed = self
                    .lines
                    .iter()
                    .rev()
                    .take_while(|line| line.at_ms.is_none())
                    .count();
                let mut changed = if untimed > 0 {
                    Some(self.lines.len() - untimed..self.lines.len())
                } else {
                    None
                };
                if let Some(took) = changed.clone() {
                    for (line, arrived) in self.lines[took.clone()]
                        .iter_mut()
                        .zip(&mut self.arrived[took])
                    {
                        line.at_ms = at_ms;
                        if !fresh {
                            *arrived = None;
                        }
                    }
                }
                match &event.kind {
                    ExecutionEventKind::TurnStarted | ExecutionEventKind::ExecutionStarted => {
                        self.working = true;
                        self.active_command = Some(*command_id);
                        self.latest_command = Some(*command_id);
                    }
                    ExecutionEventKind::AssistantMessage { text } => {
                        self.active_command = Some(*command_id);
                        self.doing = None;
                        if let Some(&line_idx) = self.request_lines.get(command_id) {
                            let trimmed = text.trim();
                            if !trimmed.is_empty()
                                && let Some(Line {
                                    speaker: Speaker::AgentExchange(exchange),
                                    ..
                                }) = self.lines.get_mut(line_idx)
                            {
                                exchange.replies.push(ExchangeTurn {
                                    text: trimmed.to_owned(),
                                    failed: false,
                                });
                                changed = merge_range(changed, line_idx..line_idx + 1);
                            }
                        } else {
                            if fresh && !text.trim().is_empty() {
                                let ms = (1_800 + text.len() as u64 * 22).min(5_500);
                                self.speaking_until =
                                    Some(Instant::now() + Duration::from_millis(ms));
                            }
                            self.say(Speaker::Agent, text, false, at_ms, fresh);
                        }
                    }
                    ExecutionEventKind::ExecutionTerminated { terminal } => {
                        self.terminated.insert(*command_id);
                        self.pending_sends.retain(|(cmd, _), _| cmd != command_id);
                        let request_line = self.request_lines.remove(command_id);
                        if self.active_command == Some(*command_id) {
                            self.active_command = None;
                        }
                        self.working = false;
                        self.doing = None;
                        if let ExecutionTerminal::Failed { error } = terminal {
                            let notice = failure_text(error);
                            if let Some(line_idx) = request_line
                                && let Some(Line {
                                    speaker: Speaker::AgentExchange(exchange),
                                    ..
                                }) = self.lines.get_mut(line_idx)
                            {
                                exchange.replies.push(ExchangeTurn {
                                    text: notice.to_owned(),
                                    failed: true,
                                });
                                changed = merge_range(changed, line_idx..line_idx + 1);
                            } else {
                                self.say(Speaker::Agent, notice, true, at_ms, fresh);
                            }
                        }
                    }
                    ExecutionEventKind::ToolStarted {
                        call_id,
                        name,
                        arguments,
                        activity,
                    } => {
                        self.working = true;
                        self.active_command = Some(*command_id);
                        self.doing = activity.as_deref().and_then(normalize_activity);
                        if name == "message_agent"
                            && let Some((to, body)) = parse_message_agent_args(arguments)
                        {
                            self.pending_sends
                                .insert((*command_id, call_id.clone()), (to, body));
                        }
                    }
                    ExecutionEventKind::ToolFinished {
                        call_id, is_error, ..
                    } => {
                        if let Some((to, body)) =
                            self.pending_sends.remove(&(*command_id, call_id.clone()))
                            && !*is_error
                        {
                            self.say(
                                Speaker::AgentExchange(AgentExchange {
                                    peer: to,
                                    kind: ExchangeKind::Sent,
                                    replies: Vec::new(),
                                }),
                                &body,
                                false,
                                at_ms,
                                fresh,
                            );
                        }
                    }
                }
                changed
            }
        }
    }

    /// Applies one ephemeral live activity frame, returning whether `doing` changed.
    pub fn apply_live(&mut self, command_id: CommandId, activity: &LiveActivity) -> bool {
        if self.terminated.contains(&command_id)
            || self
                .latest_command
                .is_some_and(|latest| latest != command_id)
        {
            return false;
        }
        match activity {
            LiveActivity::Activity { text } => {
                let next = normalize_activity(text);
                if next == self.doing {
                    return false;
                }
                self.doing = next;
                true
            }
            LiveActivity::TextReset => self.doing.take().is_some(),
            LiveActivity::TextDelta { .. } => {
                if !self.request_lines.contains_key(&command_id) {
                    self.speaking_until = Some(Instant::now() + Duration::from_millis(1_400));
                }
                false
            }
        }
    }

    /// Clears transient live activity after the coordinator link drops.
    pub fn clear_live(&mut self) {
        self.doing = None;
        self.speaking_until = None;
    }

    /// Adds a line, unless it says nothing. An agent exchange pill always
    /// shows: its label says something even when its text is empty.
    fn say(&mut self, speaker: Speaker, text: &str, failed: bool, at_ms: Option<i64>, fresh: bool) {
        let text = text.trim();
        if !text.is_empty() || matches!(speaker, Speaker::AgentExchange(_)) {
            self.lines.push(Line {
                speaker,
                text: text.to_owned(),
                failed,
                at_ms,
            });
            self.arrived.push(fresh.then(Instant::now));
        }
    }
}

fn merge_range(existing: Option<Range<usize>>, added: Range<usize>) -> Option<Range<usize>> {
    Some(match existing {
        Some(prev) => prev.start.min(added.start)..prev.end.max(added.end),
        None => added,
    })
}

fn parse_message_agent_args(arguments: &serde_json::Value) -> Option<(String, String)> {
    let to = arguments.get("to")?.as_str()?.trim();
    if to.is_empty() {
        return None;
    }
    let text = arguments
        .get("text")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim();
    Some((to.to_owned(), text.to_owned()))
}

/// What a failed turn shows: only a notice the model adapter words for people
/// (`adapters/model-provider-node`, `conciseMessage`) reaches the owner; any
/// other failure is plumbing and shows as a plain apology.
fn failure_text(error: &str) -> &str {
    if error == "Vertex busy" {
        error
    } else {
        "Something went wrong with that one."
    }
}

mod snapshot;
#[cfg(test)]
mod tests;
