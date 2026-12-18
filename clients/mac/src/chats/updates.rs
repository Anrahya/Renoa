//! Update coalescing and batched transcript application for [`Chats`].

use std::{collections::HashSet, future::poll_fn, ops::Range, task::Poll};

use gpui_kit::{Context, Window};
use renoa_protocol::ExecutionEventKind;
use renoa_rcp_wire::{TaskEvent, TaskEventKind, TaskId};

use super::{Chats, SignedOut, joined};
use crate::{
    cache::RosterSnapshot,
    chat::{Transcript, app_chat_task_id},
    link::Update,
    notice::now_ms,
};

/// Caps how many queued updates one frame drains before yielding to render.
pub(super) const MAX_UPDATES_PER_TICK: usize = 256;

/// Yields control back to the GPUI foreground executor so pending input and
/// frame rendering can run between capped update batches.
pub(super) async fn yield_now() {
    let mut yielded = false;
    poll_fn(|cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
}

impl Chats {
    /// Applies a burst of session updates together, rebuilding `Home` members
    /// and waking GPUI at most once when anything visible actually changed.
    pub(super) fn apply_batch(
        &mut self,
        updates: impl IntoIterator<Item = Update>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut members_changed = false;
        let mut roster_dirty = false;
        let mut changed = false;

        for update in updates {
            match update {
                Update::Linked(linked) => {
                    self.linked = linked;
                    if linked {
                        self.prewarm_dictation(window, cx);
                    } else {
                        self.dictation.clear_token_cache();
                        self.stopping.clear();
                        for transcript in self.transcripts.values_mut() {
                            transcript.clear_live();
                        }
                    }
                    self.home.update(cx, |home, cx| home.set_linked(linked, cx));
                    self.library
                        .update(cx, |lib, cx| lib.set_linked(linked, cx));
                    changed = true;
                }
                Update::Agents(agents) => {
                    self.listed = agents;
                    self.arrange_agents(window, cx);
                    self.forget_gone_chats();
                    members_changed = true;
                    roster_dirty = true;
                    changed = true;
                }
                Update::Purpose {
                    node_id,
                    target,
                    purpose,
                } => {
                    self.purposes
                        .insert(app_chat_task_id(node_id, &target), purpose.into());
                    roster_dirty = true;
                    changed = true;
                }
                Update::Look {
                    node_id,
                    target,
                    look,
                } => {
                    self.looks.insert(app_chat_task_id(node_id, &target), look);
                    members_changed = true;
                    roster_dirty = true;
                    changed = true;
                }
                Update::Main(main) => {
                    self.main = main;
                    self.arrange_agents(window, cx);
                    members_changed = true;
                    roster_dirty = true;
                    changed = true;
                }
                Update::Events(events) => {
                    changed |= self.apply_events(events, cx);
                }
                Update::Live {
                    task_id,
                    command_id,
                    activity,
                } => {
                    if let Some(transcript) = self.transcripts.get_mut(&task_id)
                        && transcript.apply_live(command_id, &activity)
                    {
                        if self.chosen_task() == Some(task_id) {
                            self.show_rows(cx);
                        }
                        changed = true;
                    }
                }
                Update::NotSent { task_id, text } => {
                    self.unsent.insert(task_id);
                    // Give the text back, ahead of anything the owner typed since.
                    if self.chosen_task() == Some(task_id) {
                        self.cancel_dictation(cx);
                        let typed = self.composer.read(cx).value().to_string();
                        let restored = joined(text, &typed);
                        let end = super::dictate::end_position(&restored);
                        let focus_composer =
                            self.on_chat() && self.sheet.is_none() && self.jumping.is_none();
                        self.composer.update(cx, |composer, cx| {
                            composer.set_value(restored, window, cx);
                            if focus_composer {
                                composer.set_cursor_position(end, window, cx);
                            }
                        });
                    } else {
                        let draft = self.drafts.remove(&task_id).unwrap_or_default();
                        self.drafts.insert(task_id, joined(text, &draft));
                    }
                    changed = true;
                }
                Update::ResetTask(task_id) => {
                    self.reset_task(task_id, cx);
                    changed = true;
                }
                Update::SetupLinks(links) => {
                    self.setup_links.set(links);
                    changed = true;
                }
                Update::SignedOut => {
                    self.dictation.clear_token_cache();
                    self.attachments.clear_all();
                    self.cache = None;
                    cx.emit(SignedOut);
                    return;
                }
            }
        }

        if members_changed {
            // Home and Library show each agent as the chats do.
            let members = self.members();
            self.home
                .update(cx, |home, cx| home.set_members(members.clone(), cx));
            self.library
                .update(cx, |lib, cx| lib.set_members(members, cx));
        }
        if roster_dirty {
            self.persist_roster();
        }
        if changed {
            cx.notify();
        }
    }

    pub(super) fn hydrate_from_cache(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(roster) = self.cache.as_ref().and_then(|cache| cache.load_roster()) else {
            return;
        };
        self.listed = roster.agents;
        self.main = roster.main;
        self.purposes = roster
            .purposes
            .into_iter()
            .map(|(task_id, purpose)| (task_id, purpose.into()))
            .collect();
        self.looks = roster.looks;
        self.arrange_agents(window, cx);
        let members = self.members();
        self.home
            .update(cx, |home, cx| home.set_members(members.clone(), cx));
        self.library
            .update(cx, |lib, cx| lib.set_members(members, cx));
    }

    pub(super) fn hydrate_task_from_cache(&mut self, task_id: TaskId) {
        if self.transcripts.contains_key(&task_id) {
            return;
        }
        if let Some(snapshot) = self
            .cache
            .as_ref()
            .and_then(|cache| cache.load_transcript(task_id))
        {
            self.transcripts
                .insert(task_id, Transcript::from_snapshot(snapshot));
        }
    }

    fn persist_roster(&self) {
        let Some(cache) = &self.cache else {
            return;
        };
        if self.listed.is_empty() {
            return;
        }
        cache.save_roster(RosterSnapshot {
            agents: self.listed.clone(),
            main: self.main,
            purposes: self
                .purposes
                .iter()
                .map(|(&task_id, purpose)| (task_id, purpose.to_string()))
                .collect(),
            looks: self.looks.clone(),
        });
    }

    fn reset_task(&mut self, task_id: TaskId, cx: &mut Context<Self>) {
        // Keep an empty Transcript entry so re-selecting before the async unlink
        // finishes never re-hydrates the stale snapshot from disk.
        self.transcripts.insert(task_id, Transcript::default());
        self.failed_shares.retain(|&(task, _), _| task != task_id);
        self.expanded_exchanges.retain(|&(task, _)| task != task_id);
        self.stop_notices.remove(&task_id);
        if let Some(cache) = &self.cache {
            cache.forget_task(task_id);
        }
        if self.chosen_task() == Some(task_id) {
            self.shown_working = false;
            self.scroller
                .update(cx, |scroller, cx| scroller.reset(0, cx));
        }
    }

    fn apply_events(&mut self, events: Vec<TaskEvent>, cx: &mut Context<Self>) -> bool {
        if events.is_empty() {
            return false;
        }
        let now = now_ms();
        let chosen = self.chosen_task();
        let settled_before = self
            .scroller
            .read(cx)
            .item_count()
            .saturating_sub(usize::from(self.shown_working));
        let mut any_applied = false;
        let mut chosen_touched = false;
        let mut refresh_home = false;
        let mut library_events = Vec::new();
        let mut dirty_tasks: HashSet<TaskId> = HashSet::new();
        let mut remeasure: Option<Range<usize>> = None;

        for event in events {
            if let TaskEventKind::ExecutionEvent {
                command_id,
                event: exec,
            } = &event.kind
                && matches!(exec.kind, ExecutionEventKind::ExecutionTerminated { .. })
            {
                self.stopping.remove(command_id);
                self.stop_notices.remove(&event.task_id);
                if now - exec.recorded_at_ms < 30_000 {
                    refresh_home = true;
                }
            }
            let transcript = self.transcripts.entry(event.task_id).or_default();
            let before = transcript.through();
            let timed = transcript.apply(&event, now);
            library_events.extend(transcript.take_live_library_events());
            if transcript.through() != before {
                any_applied = true;
                dirty_tasks.insert(event.task_id);
                if chosen == Some(event.task_id) {
                    chosen_touched = true;
                    if let Some(timed) = timed {
                        // Only rows already present before this batch need
                        // remeasuring; newly spliced rows are measured on insert.
                        let start = timed.start.min(settled_before);
                        let end = timed.end.min(settled_before);
                        if start < end {
                            remeasure = Some(match remeasure {
                                Some(prev) => prev.start.min(start)..prev.end.max(end),
                                None => start..end,
                            });
                        }
                    }
                }
            }
        }

        if let Some(cache) = &self.cache {
            for task_id in dirty_tasks {
                if let Some(snapshot) = self
                    .transcripts
                    .get(&task_id)
                    .and_then(Transcript::snapshot)
                {
                    cache.save_transcript(task_id, snapshot);
                }
            }
        }

        if chosen_touched {
            self.show_rows(cx);
            let total = self.scroller.read(cx).item_count();
            if let Some(range) = remeasure {
                let start = range.start.min(total);
                let end = range.end.min(total);
                if start < end {
                    self.scroller
                        .update(cx, |scroller, cx| scroller.remeasure_items(start..end, cx));
                }
            }
        }
        if refresh_home {
            self.home.update(cx, |home, cx| home.read(cx));
        }
        if !library_events.is_empty() {
            self.library.update(cx, |lib, cx| {
                for ev in &library_events {
                    lib.refresh_live(Some(&ev.slug), ev.is_deleted(), cx);
                }
            });
        }

        any_applied
    }

    /// Synchronises the scroller with the active transcript's rows, safely
    /// handling both growth and interim-note folding, and remeasuring the
    /// live working row when streaming text or tool steps change its height.
    pub(super) fn show_rows(&mut self, cx: &mut Context<Self>) {
        let rows = self.rows();
        let working = self.transcript().is_some_and(Transcript::working);
        let shown_working = std::mem::replace(&mut self.shown_working, working);
        self.scroller.update(cx, |scroller, cx| {
            let shown = scroller.item_count();
            let old_settled = shown.saturating_sub(usize::from(shown_working));
            let new_settled = rows.saturating_sub(usize::from(working));
            let keep = old_settled.min(new_settled);
            if rows != shown || working != shown_working || keep < old_settled {
                scroller.splice(keep..shown, rows - keep, cx);
            } else if working && rows > 0 {
                scroller.remeasure_items(rows - 1..rows, cx);
            }
        });
    }
}
