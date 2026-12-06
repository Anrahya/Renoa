//! Direct owner mutations for [`Library`]: optimistic checklist edits, pin/archive
//! toggles, and 2-step board deletion sent directly over `/v1/host/library` with
//! idempotent `operation_id`s and `expected_revision` conflict recovery.

use gpui_kit::Context;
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

impl Library {
    /// Optimistically toggles a checklist item and persists via `/v1/host/library/{slug}/patch`.
    pub fn toggle_item(
        &mut self,
        block_id: String,
        item_id: String,
        checked: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((slug, revision, previous)) = self.current_snapshot() else {
            return;
        };
        if let Loaded::Ready(board) = &mut self.board {
            for block in &mut board.blocks {
                if let Block::Checklist { id, items, .. } = block
                    && *id == block_id
                    && let Some(item) = items.iter_mut().find(|i| i.id == item_id)
                {
                    item.checked = checked;
                }
            }
        }
        let op_key = format!("toggle:{slug}:{block_id}:{item_id}:{checked}");
        let operation_id = *self
            .pending_ops
            .entry(op_key.clone())
            .or_insert_with(Uuid::new_v4);
        let patch = LibraryPatch {
            operation_id,
            expected_revision: Some(revision),
            toggle_item: Some(ToggleChecklistItem {
                block_id,
                item_id,
                checked,
            }),
            ..LibraryPatch::default()
        };
        self.apply_patch(slug, op_key, patch, Some(previous), cx);
    }

    /// Appends a new item to a checklist block directly without waking an agent.
    pub fn add_checklist_item(&mut self, block_id: String, label: String, cx: &mut Context<Self>) {
        let label = label.trim().to_owned();
        if label.is_empty() {
            return;
        }
        let Some((slug, revision, _)) = self.current_snapshot() else {
            return;
        };
        let op_key = format!("add:{slug}:{block_id}:{label}");
        let operation_id = *self
            .pending_ops
            .entry(op_key.clone())
            .or_insert_with(Uuid::new_v4);
        let patch = LibraryPatch {
            operation_id,
            expected_revision: Some(revision),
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
        self.apply_patch(slug, op_key, patch, None, cx);
    }

    pub fn remove_checklist_item(
        &mut self,
        block_id: String,
        item_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some((slug, revision, _)) = self.current_snapshot() else {
            return;
        };
        let op_key = format!("rem:{slug}:{block_id}:{item_id}");
        let operation_id = *self
            .pending_ops
            .entry(op_key.clone())
            .or_insert_with(Uuid::new_v4);
        let patch = LibraryPatch {
            operation_id,
            expected_revision: Some(revision),
            remove_item: Some(BlockItemRef { block_id, item_id }),
            ..LibraryPatch::default()
        };
        self.apply_patch(slug, op_key, patch, None, cx);
    }

    pub fn clear_checked(&mut self, block_id: String, cx: &mut Context<Self>) {
        let Some((slug, revision, _)) = self.current_snapshot() else {
            return;
        };
        let op_key = format!("clear:{slug}:{block_id}:{revision}");
        let operation_id = *self
            .pending_ops
            .entry(op_key.clone())
            .or_insert_with(Uuid::new_v4);
        let patch = LibraryPatch {
            operation_id,
            expected_revision: Some(revision),
            clear_checked: Some(block_id),
            ..LibraryPatch::default()
        };
        self.apply_patch(slug, op_key, patch, None, cx);
    }

    pub fn set_pinned(&mut self, pinned: bool, cx: &mut Context<Self>) {
        let Some((slug, revision, _)) = self.current_snapshot() else {
            return;
        };
        let op_key = format!("pin:{slug}:{pinned}");
        let operation_id = *self
            .pending_ops
            .entry(op_key.clone())
            .or_insert_with(Uuid::new_v4);
        let patch = LibraryPatch {
            operation_id,
            expected_revision: Some(revision),
            pinned: Some(pinned),
            ..LibraryPatch::default()
        };
        self.apply_patch(slug, op_key, patch, None, cx);
    }

    pub fn set_archived(&mut self, archived: bool, cx: &mut Context<Self>) {
        let Some((slug, revision, _)) = self.current_snapshot() else {
            return;
        };
        let op_key = format!("archive:{slug}:{archived}");
        let operation_id = *self
            .pending_ops
            .entry(op_key.clone())
            .or_insert_with(Uuid::new_v4);
        let patch = LibraryPatch {
            operation_id,
            expected_revision: Some(revision),
            archived: Some(archived),
            ..LibraryPatch::default()
        };
        self.apply_patch(slug, op_key, patch, None, cx);
    }

    /// Two-step delete: first call arms confirmation; second call deletes on Host.
    pub fn request_delete(&mut self, cx: &mut Context<Self>) {
        let Some(slug) = self.selected_slug.clone() else {
            return;
        };
        if self.confirm_delete.as_deref() != Some(slug.as_str()) {
            self.confirm_delete = Some(slug);
            cx.notify();
            return;
        }
        self.delete_board(slug, cx);
    }

    pub fn delete_board(&mut self, slug: String, cx: &mut Context<Self>) {
        if !self.linked {
            self.notice = Some("Renoa can't be reached just now.".into());
            cx.notify();
            return;
        }
        let op_key = format!("delete:{slug}");
        let operation_id = *self
            .pending_ops
            .entry(op_key.clone())
            .or_insert_with(Uuid::new_v4);
        let Ok(body) = serde_json::to_string(&LibraryDelete { operation_id }) else {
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
                        if let Loaded::Ready(items) = &mut lib.list {
                            items.retain(|i| i.slug != slug);
                        }
                        if lib.selected_slug.as_deref() == Some(slug.as_str()) {
                            lib.selected_slug = None;
                            lib.board = Loaded::Waiting;
                            lib.add_inputs.clear();
                            lib.add_inputs_slug = None;
                        }
                        lib.ensure_selection(cx);
                    }
                    Answer::Conflict => {
                        lib.pending_ops.remove(&op_key);
                        lib.notice = Some("Couldn't delete — please try again.".into());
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

    fn current_snapshot(&mut self) -> Option<(String, String, LibraryItem)> {
        if !self.linked {
            self.notice = Some("Renoa can't be reached just now.".into());
            return None;
        }
        let Loaded::Ready(board) = &self.board else {
            return None;
        };
        Some((board.slug.clone(), board.revision.clone(), board.clone()))
    }

    fn apply_patch(
        &mut self,
        slug: String,
        op_key: String,
        patch: LibraryPatch,
        rollback: Option<LibraryItem>,
        cx: &mut Context<Self>,
    ) {
        let Ok(body) = serde_json::to_string(&patch) else {
            return;
        };
        self.confirm_delete = None;
        self.notice = None;
        cx.notify();
        let host = self.host.clone();
        cx.spawn(async move |this, cx| {
            let path = format!("/v1/host/library/{slug}/patch");
            let answer = host
                .call(HostMethod::Post, path, Some(body))
                .await
                .read::<LibraryItem>();
            let _ = this.update(cx, |lib, cx| {
                match answer {
                    Answer::Said(updated) => {
                        lib.pending_ops.remove(&op_key);
                        lib.upsert_summary(&updated);
                        if lib.selected_slug.as_deref() == Some(updated.slug.as_str()) {
                            lib.board = Loaded::Ready(updated);
                        }
                    }
                    Answer::Conflict => {
                        lib.pending_ops.remove(&op_key);
                        lib.notice =
                            Some("Updated elsewhere — reloaded the latest version.".into());
                        lib.fetch_board(slug.clone(), cx);
                        lib.read_list(cx);
                    }
                    Answer::Missing => {
                        lib.pending_ops.remove(&op_key);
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
                        if let Some(prev) = rollback
                            && lib.selected_slug.as_deref() == Some(prev.slug.as_str())
                        {
                            lib.board = Loaded::Ready(prev);
                        }
                        lib.notice = Some("Couldn't save that change just now. Try again.".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
