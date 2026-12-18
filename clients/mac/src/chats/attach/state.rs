//! Per-chat staged attachment state, upload progress, and bounded preview cache.

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

use gpui_kit::{Image, Task};
use renoa_rcp_wire::TaskId;
use uuid::Uuid;

use crate::attachments::{MAX_ATTACHMENTS, PendingAttachment};

/// Bounded count of sent-photo previews retained locally for transcript display.
const MAX_SENT_PREVIEWS: usize = 32;

/// Live upload progress for one chat while its staged files stream to the Host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::chats) struct UploadProgress {
    pub(super) done_parts: usize,
    pub(super) total_parts: usize,
    pub(super) file_count: usize,
}

impl UploadProgress {
    pub(in crate::chats) fn label(self) -> String {
        let noun = if self.file_count == 1 {
            "file"
        } else {
            "files"
        };
        if self.total_parts <= 1 {
            format!("Uploading {} {noun}…", self.file_count)
        } else {
            let pct = ((self.done_parts.min(self.total_parts) * 100) / self.total_parts).min(100);
            format!("Uploading {} {noun} · {pct}%…", self.file_count)
        }
    }
}

#[derive(Default)]
pub(in crate::chats) struct AttachState {
    pub(super) staged: HashMap<TaskId, Vec<PendingAttachment>>,
    pub(super) menu_open: bool,
    pub(super) uploading: HashMap<TaskId, UploadProgress>,
    pub(super) notices: HashMap<TaskId, String>,
    previews: HashMap<Uuid, Arc<Image>>,
    preview_order: VecDeque<Uuid>,
    pub(super) upload_tasks: HashMap<TaskId, Task<()>>,
    /// Incremented on sign-out so stale background disk reads never re-populate staged files.
    pub(super) session_epoch: u64,
}

impl AttachState {
    pub(in crate::chats) fn staged(&self, task_id: TaskId) -> &[PendingAttachment] {
        self.staged.get(&task_id).map_or(&[], Vec::as_slice)
    }

    pub(in crate::chats) fn has_staged(&self, task_id: TaskId) -> bool {
        self.staged
            .get(&task_id)
            .is_some_and(|items| !items.is_empty())
    }

    pub(in crate::chats) fn uploading(&self, task_id: TaskId) -> Option<UploadProgress> {
        self.uploading.get(&task_id).copied()
    }

    pub(in crate::chats) fn notice(&self, task_id: TaskId) -> Option<&str> {
        self.notices.get(&task_id).map(String::as_str)
    }

    pub(in crate::chats) const fn menu_open(&self) -> bool {
        self.menu_open
    }

    pub(in crate::chats) fn preview(&self, upload_id: Uuid) -> Option<Arc<Image>> {
        self.previews.get(&upload_id).cloned()
    }

    pub(in crate::chats) fn clear_all(&mut self) {
        self.session_epoch = self.session_epoch.wrapping_add(1);
        self.staged.clear();
        self.menu_open = false;
        self.uploading.clear();
        self.notices.clear();
        self.previews.clear();
        self.preview_order.clear();
        self.upload_tasks.clear();
    }

    pub(in crate::chats) fn retain_tasks(&mut self, keep: impl Fn(&TaskId) -> bool) {
        self.staged.retain(|id, _| keep(id));
        self.notices.retain(|id, _| keep(id));
    }

    pub(super) fn remember_previews(&mut self, files: &[PendingAttachment]) {
        for file in files {
            let Some(image) = &file.preview else {
                continue;
            };
            if self.previews.contains_key(&file.upload_id) {
                continue;
            }
            while self.preview_order.len() >= MAX_SENT_PREVIEWS {
                if let Some(oldest) = self.preview_order.pop_front() {
                    self.previews.remove(&oldest);
                }
            }
            self.previews.insert(file.upload_id, Arc::clone(image));
            self.preview_order.push_back(file.upload_id);
        }
    }

    pub(super) fn prepend_restored(
        &mut self,
        task_id: TaskId,
        mut restored: Vec<PendingAttachment>,
    ) {
        let entry = self.staged.entry(task_id).or_default();
        restored.append(entry);
        restored.truncate(MAX_ATTACHMENTS);
        *entry = restored;
    }
}
