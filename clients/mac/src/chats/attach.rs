//! Per-chat staged file/folder attachments, native picker prompts, drag-and-drop,
//! clipboard paste interception, and background Host upload before `Command::Send`.

mod state;
mod view;

use std::path::PathBuf;

use gpui_kit::{ClipboardEntry, ClipboardItem, Context, ExternalPaths, PathPromptOptions, Window};
use renoa_rcp_wire::TaskId;
use tokio::sync::oneshot;

pub(super) use state::{AttachState, UploadProgress};
pub(super) use view::{attach_button, attach_menu, sent_attachments, staged_tray};

use super::{Chats, dictate::end_position, joined};
use crate::{
    attachments::{
        LoadReport, MAX_ATTACHMENTS, PendingAttachment, load_clipboard_images, load_paths, upload,
    },
    link::Command,
};

impl Chats {
    pub(super) fn toggle_attach_menu(&mut self, cx: &mut Context<Self>) {
        if !self.on_chat() || self.chosen_task().is_none() {
            return;
        }
        self.attachments.menu_open = !self.attachments.menu_open;
        cx.notify();
    }

    pub(super) fn close_attach_menu(&mut self, cx: &mut Context<Self>) {
        if self.attachments.menu_open {
            self.attachments.menu_open = false;
            cx.notify();
        }
    }

    /// Opens the native OS multi-file picker and stages chosen files into the active chat.
    pub(super) fn pick_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_attachments(
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some("Attach".into()),
            },
            window,
            cx,
        );
    }

    /// Opens the native OS folder picker and stages the chosen folder into the active chat.
    pub(super) fn pick_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_attachments(
            PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some("Attach Folder".into()),
            },
            window,
            cx,
        );
    }

    fn prompt_attachments(
        &mut self,
        options: PathPromptOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attachments.menu_open = false;
        let Some(task_id) = self.chosen_task() else {
            return;
        };
        if self.attachments.uploading(task_id).is_some() {
            return;
        }
        let epoch = self.attachments.session_epoch;
        let receiver = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let picked = match receiver.await {
                Ok(Ok(Some(paths))) if !paths.is_empty() => paths,
                Ok(Ok(_)) => return,
                Ok(Err(error)) => {
                    let message = format!("Couldn't open file picker: {error}");
                    let _ = this.update(cx, |this, cx| {
                        if this.attachments.session_epoch == epoch {
                            this.attachments.notices.insert(task_id, message);
                            cx.notify();
                        }
                    });
                    return;
                }
                Err(_) => return,
            };
            let _ = this.update_in(cx, |this, window, cx| {
                if this.attachments.session_epoch == epoch {
                    this.stage_paths_for(task_id, picked, window, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Handles external files or folders dropped onto the active conversation.
    pub(super) fn on_drop_paths(
        &mut self,
        dropped: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attachments.menu_open = false;
        let Some(task_id) = self.chosen_task() else {
            return;
        };
        if !self.on_chat() || self.sheet.is_some() || self.jumping.is_some() {
            return;
        }
        let paths: Vec<PathBuf> = dropped.paths().to_vec();
        if paths.is_empty() {
            return;
        }
        self.stage_paths_for(task_id, paths, window, cx);
    }

    /// Intercepts composer `Paste`: attaches pasted images or copied file paths,
    /// returning `true` when consumed or `false` to let plain text paste normally.
    pub(super) fn handle_composer_paste(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(task_id) = self.chosen_task() else {
            return false;
        };
        if self.attachments.uploading(task_id).is_some() {
            return false;
        }
        let mut paths = Vec::new();
        let mut images = Vec::new();
        for entry in item.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(ext) => paths.extend(ext.paths().iter().cloned()),
                ClipboardEntry::Image(image) => images.push(image),
                ClipboardEntry::String(_) => {}
            }
        }
        if paths.is_empty() && images.is_empty() {
            return false;
        }
        if !paths.is_empty() {
            self.stage_paths_for(task_id, paths, window, cx);
        }
        if !images.is_empty() {
            let room = MAX_ATTACHMENTS.saturating_sub(self.attachments.staged(task_id).len());
            let report = load_clipboard_images(images, room);
            self.apply_load_report(task_id, report, window, cx);
        }
        true
    }

    /// Reads `paths` on a background thread so large files or folder tar packing
    /// never stalls UI rendering.
    pub(super) fn stage_paths_for(
        &mut self,
        task_id: TaskId,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.attachments.uploading(task_id).is_some() {
            return;
        }
        let room = MAX_ATTACHMENTS.saturating_sub(self.attachments.staged(task_id).len());
        if room == 0 {
            self.attachments.notices.insert(
                task_id,
                format!("A message holds {MAX_ATTACHMENTS} files at most."),
            );
            cx.notify();
            return;
        }
        let epoch = self.attachments.session_epoch;
        cx.spawn_in(window, async move |this, cx| {
            let report = cx
                .background_executor()
                .spawn(async move { load_paths(&paths, room) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.attachments.session_epoch == epoch
                    && this.agent_index(task_id).is_some()
                    && this.attachments.uploading(task_id).is_none()
                {
                    this.apply_load_report(task_id, report, window, cx);
                }
            });
        })
        .detach();
    }

    fn apply_load_report(
        &mut self,
        task_id: TaskId,
        report: LoadReport,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entry = self.attachments.staged.entry(task_id).or_default();
        let mut overflowed = false;
        for item in report.items {
            if entry.len() >= MAX_ATTACHMENTS {
                overflowed = true;
                break;
            }
            entry.push(item);
        }
        let notice = if overflowed {
            Some(format!("A message holds {MAX_ATTACHMENTS} files at most."))
        } else {
            report.notice
        };
        if let Some(message) = notice {
            self.attachments.notices.insert(task_id, message);
        } else {
            self.attachments.notices.remove(&task_id);
        }
        self.unsent.remove(&task_id);
        if self.chosen_task() == Some(task_id)
            && self.on_chat()
            && self.sheet.is_none()
            && self.jumping.is_none()
        {
            self.composer
                .update(cx, |composer, cx| composer.focus(window, cx));
        }
        cx.notify();
    }

    /// Removes one staged attachment from the open chat's composer.
    pub(super) fn remove_attachment(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(task_id) = self.chosen_task() else {
            return;
        };
        if self.attachments.uploading(task_id).is_some() {
            return;
        }
        if let Some(items) = self.attachments.staged.get_mut(&task_id)
            && index < items.len()
        {
            items.remove(index);
            if items.is_empty() {
                self.attachments.staged.remove(&task_id);
            }
            self.attachments.notices.remove(&task_id);
            cx.notify();
        }
    }

    /// Uploads `files` to the Host in 512 KiB parts, then submits `Command::Send`
    /// carrying the verified `Attachment` descriptors. Restores text and files
    /// (with their original `upload_id`s for resumable retry) on any failure.
    pub(super) fn send_with_attachments(
        &mut self,
        task_id: TaskId,
        text: String,
        files: Vec<PendingAttachment>,
        steer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file_count = files.len();
        let total_parts: usize = files
            .iter()
            .map(|file| {
                file.size_bytes()
                    .div_ceil(crate::attachments::UPLOAD_PART_BYTES)
                    .max(1)
            })
            .sum();
        self.attachments.uploading.insert(
            task_id,
            UploadProgress {
                done_parts: 0,
                total_parts,
                file_count,
            },
        );
        self.attachments.notices.remove(&task_id);
        self.unsent.remove(&task_id);
        self.stop_notices.remove(&task_id);

        let commands = self.commands.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let uploaded = upload::upload_all(&commands, &files, |done_parts, total_parts| {
                let _ = this.update(cx, |this, cx| {
                    if let Some(state) = this.attachments.uploading.get_mut(&task_id) {
                        state.done_parts = done_parts;
                        state.total_parts = total_parts;
                        cx.notify();
                    }
                });
            })
            .await;

            match uploaded {
                Ok(attachments) => {
                    let (sent_tx, sent_rx) = oneshot::channel();
                    let queued = commands.send(Command::Send {
                        task_id,
                        text: text.clone(),
                        context: None,
                        attachments,
                        steer,
                        sent: Some(sent_tx),
                    });
                    let took = if queued.is_ok() {
                        sent_rx.await.unwrap_or(false)
                    } else {
                        false
                    };
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.attachments.uploading.remove(&task_id);
                        this.attachments.upload_tasks.remove(&task_id);
                        if took {
                            this.attachments.remember_previews(&files);
                        } else {
                            this.restore_failed_send(task_id, text, files, None, window, cx);
                        }
                        cx.notify();
                    });
                }
                Err(reason) => {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.attachments.uploading.remove(&task_id);
                        this.attachments.upload_tasks.remove(&task_id);
                        this.restore_failed_send(task_id, text, files, Some(reason), window, cx);
                        cx.notify();
                    });
                }
            }
        });
        self.attachments.upload_tasks.insert(task_id, task);
        cx.notify();
    }

    fn restore_failed_send(
        &mut self,
        task_id: TaskId,
        text: String,
        files: Vec<PendingAttachment>,
        notice: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attachments.prepend_restored(task_id, files);
        if let Some(reason) = notice {
            self.attachments.notices.insert(task_id, reason);
        } else {
            self.unsent.insert(task_id);
        }
        if !text.is_empty() {
            if self.chosen_task() == Some(task_id) {
                self.cancel_dictation(cx);
                let typed = self.composer.read(cx).value().to_string();
                let restored = joined(text, &typed);
                let end = end_position(&restored);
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
        }
    }

    /// Takes all staged attachments for `task_id` when initiating a send.
    pub(super) fn take_staged_attachments(&mut self, task_id: TaskId) -> Vec<PendingAttachment> {
        self.attachments.staged.remove(&task_id).unwrap_or_default()
    }
}
