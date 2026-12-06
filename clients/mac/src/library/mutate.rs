//! Direct owner mutations for [`Library`]: serialized FIFO patch queue so rapid
//! checklist edits never collide on `expected_revision`, draft-preserving
//! quick-add submission, and revision-checked 2-step board deletion.

use gpui_kit::{Context, Window};
use renoa_rcp_wire::HostMethod;
use uuid::Uuid;

use super::{
    Library,
    model::{
        AddChecklistItem, Block, BlockItemRef, ChecklistItem, LibraryDelete, LibraryItem,
        LibraryPatch, ToggleChecklistItem,
    },
};
use crate::{link::host::Answer, sheets::Loaded};

pub(super) struct QueuedPatch {
    pub(super) slug: String,
    op_key: String,
    patch: LibraryPatch,
    /// Board snapshot before the optimistic change, used to roll back on transient failure.
    rollback: Option<LibraryItem>,
    /// `(block_id, label)` to restore into the quick-add input if this add fails.
    restore_draft: Option<(String, String)>,
}

impl Library {
    /// Unified handler for Enter and Add button on a checklist quick-add field.
    /// Leaves the draft untouched if offline or the board is not ready.
    pub(super) fn submit_add_input(
        &mut self,
        block_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.add_inputs.get(&block_id).cloned() else {
            return;
        };
        let label = input.read(cx).value().trim().to_owned();
        if label.is_empty() {
            return;
        }
        if !self.linked {
            self.notice = Some("Renoa can't be reached just now.".into());
            cx.notify();
            return;
        }
        if !matches!(self.board, Loaded::Ready(_)) {
            return;
        }
        input.update(cx, |s, cx| s.set_value("", window, cx));
        self.add_checklist_item(block_id, label, cx);
    }

    /// Optimistically toggles a checklist item and queues its patch for serialized dispatch.
    pub fn toggle_item(
        &mut self,
        block_id: String,
        item_id: String,
        checked: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((slug, previous)) = self.current_board_snapshot() else {
            return;
        };
        apply_local_toggle(&mut self.board, &block_id, &item_id, checked);
        let op_key = format!("toggle:{slug}:{block_id}:{item_id}:{checked}");
        let operation_id = self.op_id_for(&op_key);
        let patch = LibraryPatch {
            operation_id,
            toggle_item: Some(ToggleChecklistItem {
                block_id,
                item_id,
                checked,
            }),
            ..LibraryPatch::default()
        };
        self.enqueue_patch(
            QueuedPatch {
                slug,
                op_key,
                patch,
                rollback: Some(previous),
                restore_draft: None,
            },
            cx,
        );
    }

    /// Appends a new item to a checklist block directly without waking an agent.
    pub fn add_checklist_item(&mut self, block_id: String, label: String, cx: &mut Context<Self>) {
        let label = label.trim().to_owned();
        if label.is_empty() {
            return;
        }
        let Some((slug, _)) = self.current_board_snapshot() else {
            return;
        };
        let op_key = format!("add:{slug}:{block_id}:{label}");
        let operation_id = self.op_id_for(&op_key);
        let restore_draft = Some((block_id.clone(), label.clone()));
        let patch = LibraryPatch {
            operation_id,
            add_item: Some(AddChecklistItem {
                block_id,
                item: ChecklistItem {
                    id: String::new(),
                    label,
                    meta: None,
                    amount: None,
                    checked: false,
                },
            }),
            ..LibraryPatch::default()
        };
        self.enqueue_patch(
            QueuedPatch {
                slug,
                op_key,
                patch,
                rollback: None,
                restore_draft,
            },
            cx,
        );
    }

    pub fn remove_checklist_item(
        &mut self,
        block_id: String,
        item_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some((slug, _)) = self.current_board_snapshot() else {
            return;
        };
        let op_key = format!("rem:{slug}:{block_id}:{item_id}");
        let operation_id = self.op_id_for(&op_key);
        let patch = LibraryPatch {
            operation_id,
            remove_item: Some(BlockItemRef { block_id, item_id }),
            ..LibraryPatch::default()
        };
        self.enqueue_patch(
            QueuedPatch {
                slug,
                op_key,
                patch,
                rollback: None,
                restore_draft: None,
            },
            cx,
        );
    }

    pub fn clear_checked(&mut self, block_id: String, cx: &mut Context<Self>) {
        let Some((slug, prev)) = self.current_board_snapshot() else {
            return;
        };
        let op_key = format!("clear:{slug}:{block_id}:{}", prev.revision);
        let operation_id = self.op_id_for(&op_key);
        let patch = LibraryPatch {
            operation_id,
            clear_checked: Some(block_id),
            ..LibraryPatch::default()
        };
        self.enqueue_patch(
            QueuedPatch {
                slug,
                op_key,
                patch,
                rollback: None,
                restore_draft: None,
            },
            cx,
        );
    }

    pub fn set_pinned(&mut self, pinned: bool, cx: &mut Context<Self>) {
        let Some((slug, _)) = self.current_board_snapshot() else {
            return;
        };
        let op_key = format!("pin:{slug}:{pinned}");
        let operation_id = self.op_id_for(&op_key);
        let patch = LibraryPatch {
            operation_id,
            pinned: Some(pinned),
            ..LibraryPatch::default()
        };
        self.enqueue_patch(
            QueuedPatch {
                slug,
                op_key,
                patch,
                rollback: None,
                restore_draft: None,
            },
            cx,
        );
    }

    pub fn set_archived(&mut self, archived: bool, cx: &mut Context<Self>) {
        let Some((slug, _)) = self.current_board_snapshot() else {
            return;
        };
        let op_key = format!("archive:{slug}:{archived}");
        let operation_id = self.op_id_for(&op_key);
        let patch = LibraryPatch {
            operation_id,
            archived: Some(archived),
            ..LibraryPatch::default()
        };
        self.enqueue_patch(
            QueuedPatch {
                slug,
                op_key,
                patch,
                rollback: None,
                restore_draft: None,
            },
            cx,
        );
    }

    /// Two-step delete: first call arms confirmation with the displayed revision;
    /// second call deletes only if the Host still holds that exact revision.
    pub fn request_delete(&mut self, cx: &mut Context<Self>) {
        let Some((slug, board)) = self.current_board_snapshot() else {
            return;
        };
        match &self.confirm_delete {
            Some((armed_slug, armed_rev)) if armed_slug == &slug => {
                let rev = armed_rev.clone();
                self.delete_board(slug, Some(rev), cx);
            }
            _ => {
                self.confirm_delete = Some((slug, board.revision));
                cx.notify();
            }
        }
    }

    pub fn delete_board(
        &mut self,
        slug: String,
        expected_revision: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if !self.linked {
            self.notice = Some("Renoa can't be reached just now.".into());
            cx.notify();
            return;
        }
        let op_key = format!(
            "delete:{slug}:{}",
            expected_revision.as_deref().unwrap_or("")
        );
        let operation_id = self.op_id_for(&op_key);
        let Ok(body) = serde_json::to_string(&LibraryDelete {
            operation_id,
            expected_revision,
        }) else {
            return;
        };
        self.confirm_delete = None;
        self.notice = None;
        let host = self.host.clone();
        cx.spawn(async move |this, cx| {
            let path = format!("/v1/host/library/{slug}/delete");
            let answer = host.call(HostMethod::Post, path, Some(body)).await;
            let _ = this.update(cx, |lib, cx| {
                match answer {
                    Answer::Said(_) | Answer::Missing => {
                        lib.pending_ops.remove(&op_key);
                        lib.drop_queued_patches(&slug);
                        if let Loaded::Ready(items) = &mut lib.list {
                            items.retain(|i| i.slug != slug);
                        }
                        if lib.selected_slug.as_deref() == Some(slug.as_str()) {
                            lib.selected_slug = None;
                            lib.board = Loaded::Waiting;
                            lib.add_inputs.clear();
                            lib.restore_drafts.clear();
                            lib.add_inputs_slug = None;
                        }
                        lib.ensure_selection(cx);
                    }
                    Answer::Conflict => {
                        lib.pending_ops.remove(&op_key);
                        lib.notice = Some(
                            "Board was updated elsewhere — reloaded. Click Delete again to confirm."
                                .into(),
                        );
                        lib.fetch_board(slug.clone(), cx);
                        lib.read_list(cx);
                    }
                    Answer::Later | Answer::Lost => {
                        lib.notice = Some(
                            "Renoa couldn't confirm that delete. Try again in a moment.".into(),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn op_id_for(&mut self, op_key: &str) -> Uuid {
        *self
            .pending_ops
            .entry(op_key.to_owned())
            .or_insert_with(Uuid::new_v4)
    }

    fn current_board_snapshot(&mut self) -> Option<(String, LibraryItem)> {
        if !self.linked {
            self.notice = Some("Renoa can't be reached just now.".into());
            return None;
        }
        let Loaded::Ready(board) = &self.board else {
            return None;
        };
        Some((board.slug.clone(), board.clone()))
    }

    fn enqueue_patch(&mut self, queued: QueuedPatch, cx: &mut Context<Self>) {
        self.confirm_delete = None;
        self.notice = None;
        self.patch_queue.push_back(queued);
        cx.notify();
        self.dispatch_next_patch(cx);
    }

    fn dispatch_next_patch(&mut self, cx: &mut Context<Self>) {
        if self.patch_in_flight.is_some() {
            return;
        }
        let Some(mut next) = self.patch_queue.pop_front() else {
            return;
        };
        // Stamp the freshest known revision right before sending.
        let latest_revision = match &self.board {
            Loaded::Ready(b) if b.slug == next.slug => Some(b.revision.clone()),
            _ => None,
        };
        next.patch.expected_revision = latest_revision;
        let Ok(body) = serde_json::to_string(&next.patch) else {
            return;
        };
        self.patch_in_flight = Some(next.slug.clone());
        let host = self.host.clone();
        let slug = next.slug.clone();
        let op_key = next.op_key;
        let rollback = next.rollback;
        let restore_draft = next.restore_draft;
        cx.spawn(async move |this, cx| {
            let path = format!("/v1/host/library/{slug}/patch");
            let answer = host
                .call(HostMethod::Post, path, Some(body))
                .await
                .read::<LibraryItem>();
            let _ = this.update(cx, |lib, cx| {
                lib.patch_in_flight = None;
                match answer {
                    Answer::Said(mut updated) => {
                        lib.pending_ops.remove(&op_key);
                        lib.upsert_summary(&updated);
                        if lib.selected_slug.as_deref() == Some(updated.slug.as_str()) {
                            // Keep still-queued optimistic toggles visible without flicker.
                            for queued in &lib.patch_queue {
                                if queued.slug == updated.slug
                                    && let Some(t) = &queued.patch.toggle_item
                                {
                                    apply_toggle_on_item(
                                        &mut updated,
                                        &t.block_id,
                                        &t.item_id,
                                        t.checked,
                                    );
                                }
                            }
                            lib.board = Loaded::Ready(updated);
                        }
                    }
                    Answer::Conflict => {
                        lib.pending_ops.remove(&op_key);
                        lib.restore_failed_draft(restore_draft);
                        lib.drop_queued_patches(&slug);
                        lib.notice =
                            Some("Updated elsewhere — reloaded the latest version.".into());
                        lib.fetch_board(slug.clone(), cx);
                        lib.read_list(cx);
                    }
                    Answer::Missing => {
                        lib.pending_ops.remove(&op_key);
                        lib.restore_failed_draft(restore_draft);
                        lib.drop_queued_patches(&slug);
                        lib.notice = Some("That board no longer exists.".into());
                        if let Loaded::Ready(items) = &mut lib.list {
                            items.retain(|i| i.slug != slug);
                        }
                        if lib.selected_slug.as_deref() == Some(slug.as_str()) {
                            lib.selected_slug = None;
                            lib.board = Loaded::Unread;
                        }
                    }
                    Answer::Later | Answer::Lost => {
                        lib.restore_failed_draft(restore_draft);
                        lib.drop_queued_patches(&slug);
                        if let Some(prev) = rollback
                            && lib.selected_slug.as_deref() == Some(prev.slug.as_str())
                        {
                            lib.board = Loaded::Ready(prev);
                        }
                        lib.notice = Some("Couldn't save that change just now. Try again.".into());
                    }
                }
                lib.dispatch_next_patch(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn restore_failed_draft(&mut self, draft: Option<(String, String)>) {
        if let Some((block_id, label)) = draft {
            self.restore_drafts.entry(block_id).or_insert(label);
        }
    }

    fn drop_queued_patches(&mut self, slug: &str) {
        let mut kept = std::collections::VecDeque::new();
        while let Some(item) = self.patch_queue.pop_front() {
            if item.slug == slug {
                self.pending_ops.remove(&item.op_key);
                self.restore_failed_draft(item.restore_draft);
            } else {
                kept.push_back(item);
            }
        }
        self.patch_queue = kept;
    }
}

fn apply_local_toggle(
    board: &mut Loaded<LibraryItem>,
    block_id: &str,
    item_id: &str,
    checked: bool,
) {
    if let Loaded::Ready(item) = board {
        apply_toggle_on_item(item, block_id, item_id, checked);
    }
}

fn apply_toggle_on_item(board: &mut LibraryItem, block_id: &str, item_id: &str, checked: bool) {
    for block in &mut board.blocks {
        if let Block::Checklist { id, items, .. } = block
            && *id == block_id
            && let Some(item) = items.iter_mut().find(|i| i.id == item_id)
        {
            item.checked = checked;
        }
    }
}
