//! Update coalescing and batched transcript application for [`Chats`].

use std::{future::poll_fn, ops::Range, task::Poll};

use gpui_kit::{Context, Window};
use renoa_protocol::ExecutionEventKind;
use renoa_rcp_wire::{TaskEvent, TaskEventKind};

use super::{Chats, SignedOut, joined};
use crate::{chat::app_chat_task_id, link::Update, notice::now_ms};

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
        let mut changed = false;

        for update in updates {
            match update {
                Update::Linked(linked) => {
                    self.linked = linked;
                    if !linked {
                        self.stopping.clear();
                        for transcript in self.transcripts.values_mut() {
                            transcript.clear_live();
                        }
                    }
                    self.home.update(cx, |home, cx| home.set_linked(linked, cx));
                    changed = true;
                }
                Update::Agents(agents) => {
                    self.listed = agents;
                    self.arrange_agents(window, cx);
                    self.forget_gone_chats();
                    members_changed = true;
                    changed = true;
                }
                Update::Purpose {
                    node_id,
                    target,
                    purpose,
                } => {
                    self.purposes
                        .insert(app_chat_task_id(node_id, &target), purpose.into());
                    changed = true;
                }
                Update::Look {
                    node_id,
                    target,
                    look,
                } => {
                    self.looks.insert(app_chat_task_id(node_id, &target), look);
                    members_changed = true;
                    changed = true;
                }
                Update::Main(main) => {
                    self.main = main;
                    self.arrange_agents(window, cx);
                    members_changed = true;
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
                            !self.on_home && self.sheet.is_none() && self.jumping.is_none();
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
                Update::SetupLinks(links) => {
                    self.setup_links.set(links);
                    changed = true;
                }
                Update::SignedOut => {
                    cx.emit(SignedOut);
                    changed = true;
                }
            }
        }

        if members_changed {
            // Home shows each agent as the chats do.
            let members = self.members();
            self.home
                .update(cx, |home, cx| home.set_members(members, cx));
        }
        if changed {
            cx.notify();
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
            }
            let transcript = self.transcripts.entry(event.task_id).or_default();
            let before = transcript.through();
            let timed = transcript.apply(&event, now);
            if transcript.through() != before {
                any_applied = true;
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

        if chosen_touched {
            self.show_rows(cx);
            if let Some(range) = remeasure {
                self.scroller
                    .update(cx, |scroller, cx| scroller.remeasure_items(range, cx));
            }
        }

        any_applied
    }
}
