//! Library: durable living boards and research briefs shared between the owner
//! and their agents, read and mutated directly through `/v1/host/library`.

pub mod model;

mod blocks;
mod mutate;
#[cfg(test)]
mod tests;
mod view;

use std::{
    collections::{HashMap, VecDeque},
    time::Duration,
};

use gpui_kit::{
    Context, Entity, IntoElement, Render, SharedString, Task, Window, component::input::InputState,
};
use tokio::sync::mpsc;
use uuid::Uuid;

use self::model::{LibraryItem, LibraryPage, LibrarySummary};
use crate::{
    link::{Command, host::Answer},
    sheets::{Host, Loaded, Member},
    theme::Palette,
};

/// How often Library refreshes while the owner is actively viewing it vs in the background.
const ACTIVE_READ_EVERY: Duration = Duration::from_secs(10);
const BACKGROUND_READ_EVERY: Duration = Duration::from_secs(60);

pub struct Library {
    host: Host,
    members: Vec<Member>,
    linked: bool,
    viewing: bool,
    reading_list: bool,
    loading_more: bool,
    reading_board: Option<String>,
    list: Loaded<Vec<LibrarySummary>>,
    next_cursor: Option<String>,
    /// How many list pages the owner has loaded so background refreshes keep them all.
    pages_loaded: usize,
    selected_slug: Option<String>,
    board: Loaded<LibraryItem>,
    show_archived: bool,
    /// Armed two-step delete target `(slug, expected_revision)`.
    confirm_delete: Option<(String, String)>,
    notice: Option<SharedString>,
    /// Stable `operation_id` per in-flight mutation key so retries stay idempotent.
    pending_ops: HashMap<String, Uuid>,
    /// Slug currently running a Host patch, plus serialized FIFO queue of follow-up patches.
    patch_in_flight: Option<String>,
    patch_queue: VecDeque<mutate::QueuedPatch>,
    /// Failed quick-add drafts queued to restore into empty inputs on next render.
    restore_drafts: HashMap<String, String>,
    /// Lazy window-bound inputs: sidebar filter and per-checklist quick-add fields.
    filter_input: Option<Entity<InputState>>,
    add_inputs: HashMap<String, Entity<InputState>>,
    /// Slug that owns `add_inputs`, so switching boards resets stale fields.
    add_inputs_slug: Option<String>,
    _reads: Task<()>,
}

impl Library {
    pub fn new(
        commands: mpsc::UnboundedSender<Command>,
        members: Vec<Member>,
        cx: &mut Context<Self>,
    ) -> Self {
        let _reads = cx.spawn(async move |this, cx| {
            loop {
                let wait = this
                    .read_with(cx, |lib, _| {
                        if lib.viewing {
                            ACTIVE_READ_EVERY
                        } else {
                            BACKGROUND_READ_EVERY
                        }
                    })
                    .unwrap_or(BACKGROUND_READ_EVERY);
                cx.background_executor().timer(wait).await;
                let keep_going = this
                    .update(cx, |lib, cx| {
                        if lib.linked {
                            lib.read_list(cx);
                        }
                    })
                    .is_ok();
                if !keep_going {
                    return;
                }
            }
        });
        Self {
            host: Host(commands),
            members,
            linked: false,
            viewing: false,
            reading_list: false,
            loading_more: false,
            reading_board: None,
            list: Loaded::Waiting,
            next_cursor: None,
            pages_loaded: 1,
            selected_slug: None,
            board: Loaded::Waiting,
            show_archived: false,
            confirm_delete: None,
            notice: None,
            pending_ops: HashMap::new(),
            patch_in_flight: None,
            patch_queue: VecDeque::new(),
            restore_drafts: HashMap::new(),
            filter_input: None,
            add_inputs: HashMap::new(),
            add_inputs_slug: None,
            _reads,
        }
    }

    pub fn set_members(&mut self, members: Vec<Member>, cx: &mut Context<Self>) {
        if self.members != members {
            self.members = members;
            cx.notify();
        }
    }

    pub fn set_viewing(&mut self, viewing: bool, cx: &mut Context<Self>) {
        self.viewing = viewing;
        if viewing && self.linked {
            self.read_list(cx);
        }
    }

    pub fn set_linked(&mut self, linked: bool, cx: &mut Context<Self>) {
        let reconnected = linked && !self.linked;
        self.linked = linked;
        if reconnected {
            self.read_list(cx);
            if let Some(slug) = self.selected_slug.clone() {
                self.fetch_board(slug, cx);
            }
        }
        cx.notify();
    }

    /// Number of active (non-archived) boards currently loaded.
    pub fn active_count(&self) -> usize {
        match &self.list {
            Loaded::Ready(items) => items.iter().filter(|b| !b.archived).count(),
            Loaded::Waiting | Loaded::Unread => 0,
        }
    }

    /// The currently open board, if loaded (used by the docked "Ask Renoa" bar).
    pub fn selected_board(&self) -> Option<&LibraryItem> {
        match &self.board {
            Loaded::Ready(item) if self.selected_slug.as_deref() == Some(item.slug.as_str()) => {
                Some(item)
            }
            _ => None,
        }
    }

    /// Fetches the loaded pages of Library boards (`GET /v1/host/library` plus
    /// any additional pages already opened via `load_more`).
    pub fn read_list(&mut self, cx: &mut Context<Self>) {
        if self.reading_list {
            return;
        }
        self.reading_list = true;
        let host = self.host.clone();
        let target_pages = self.pages_loaded.max(1);
        cx.spawn(async move |this, cx| {
            let first = host.get::<LibraryPage>("/v1/host/library".to_owned()).await;
            let fetched = match first {
                Answer::Said(page) => {
                    let mut items = page.items;
                    let mut cursor = page.next_cursor;
                    let mut whole = true;
                    for _ in 1..target_pages {
                        let Some(c) = cursor.clone() else {
                            break;
                        };
                        match host
                            .get::<LibraryPage>(format!("/v1/host/library/after/{c}"))
                            .await
                        {
                            Answer::Said(more) => {
                                cursor = more.next_cursor;
                                for item in more.items {
                                    if !items.iter().any(|e| e.slug == item.slug) {
                                        items.push(item);
                                    }
                                }
                            }
                            _ => {
                                whole = false;
                                break;
                            }
                        }
                    }
                    whole.then_some(LibraryPage {
                        items,
                        next_cursor: cursor,
                    })
                }
                _ => None,
            };
            let _ = this.update(cx, |lib, cx| {
                lib.reading_list = false;
                match fetched {
                    Some(page) => {
                        lib.next_cursor = page.next_cursor;
                        lib.list = Loaded::Ready(page.items);
                        let removed_open = lib.sync_open_board_from_list(cx);
                        if !removed_open {
                            lib.ensure_selection(cx);
                        }
                    }
                    None => {
                        if !matches!(lib.list, Loaded::Ready(_)) {
                            lib.list = Loaded::Unread;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Fetches the next page of boards via `GET /v1/host/library/after/{cursor}`.
    pub fn load_more(&mut self, cx: &mut Context<Self>) {
        let Some(cursor) = self.next_cursor.clone() else {
            return;
        };
        if self.loading_more {
            return;
        }
        self.loading_more = true;
        let host = self.host.clone();
        cx.spawn(async move |this, cx| {
            let path = format!("/v1/host/library/after/{cursor}");
            let fetched = host.get::<LibraryPage>(path).await;
            let _ = this.update(cx, |lib, cx| {
                lib.loading_more = false;
                if let Answer::Said(page) = fetched {
                    lib.next_cursor = page.next_cursor;
                    lib.pages_loaded = lib.pages_loaded.saturating_add(1);
                    if let Loaded::Ready(existing) = &mut lib.list {
                        for item in page.items {
                            if !existing.iter().any(|e| e.slug == item.slug) {
                                existing.push(item);
                            }
                        }
                    } else {
                        lib.list = Loaded::Ready(page.items);
                    }
                } else {
                    lib.notice = Some("Couldn't load more boards just now.".into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Selects and loads `slug`.
    pub fn open_board(&mut self, slug: String, cx: &mut Context<Self>) {
        if self.selected_slug.as_deref() != Some(slug.as_str()) {
            self.selected_slug = Some(slug.clone());
            self.board = Loaded::Waiting;
            self.confirm_delete = None;
            self.notice = None;
            self.restore_drafts.clear();
            self.add_inputs.clear();
            self.add_inputs_slug = Some(slug.clone());
        }
        self.fetch_board(slug, cx);
        cx.notify();
    }

    /// Triggered when an agent's `library` tool call completes live over RCP.
    /// Refreshes the list and immediately reloads the open board if affected.
    pub fn refresh_live(
        &mut self,
        touched_slug: Option<&str>,
        deleted: bool,
        cx: &mut Context<Self>,
    ) {
        self.read_list(cx);
        let selected = self.selected_slug.clone();
        match (selected, touched_slug) {
            (Some(sel), Some(slug)) if sel == slug => {
                if deleted {
                    self.selected_slug = None;
                    self.board = Loaded::Waiting;
                    self.notice = Some("This board was removed by Renoa.".into());
                    cx.notify();
                } else {
                    self.fetch_board(sel, cx);
                }
            }
            (Some(sel), None) => {
                self.fetch_board(sel, cx);
            }
            _ => {}
        }
    }

    pub fn toggle_archived_section(&mut self, cx: &mut Context<Self>) {
        self.show_archived = !self.show_archived;
        cx.notify();
    }

    fn has_pending_patch(&self, slug: &str) -> bool {
        self.patch_in_flight.as_deref() == Some(slug)
            || self.patch_queue.iter().any(|p| p.slug == slug)
    }

    /// Reconciles the open board against a fresh index page so edits or deletes
    /// made on another device (such as a phone) appear automatically.
    /// Returns `true` when the open board was deleted elsewhere so callers do
    /// not silently auto-select a different board or clear the removal notice.
    fn sync_open_board_from_list(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(slug) = self.selected_slug.clone() else {
            return false;
        };
        if self.has_pending_patch(&slug) {
            return false;
        }
        let Loaded::Ready(items) = &self.list else {
            return false;
        };
        if let Some(summary) = items.iter().find(|i| i.slug == slug) {
            let stale = matches!(&self.board, Loaded::Ready(b) if b.revision != summary.revision);
            if stale {
                self.fetch_board(slug, cx);
            }
            false
        } else if self.next_cursor.is_none() {
            self.selected_slug = None;
            self.board = Loaded::Waiting;
            self.confirm_delete = None;
            self.add_inputs.clear();
            self.restore_drafts.clear();
            self.add_inputs_slug = None;
            self.notice = Some("This board was removed elsewhere.".into());
            true
        } else {
            self.fetch_board(slug, cx);
            false
        }
    }

    fn ensure_selection(&mut self, cx: &mut Context<Self>) {
        let Loaded::Ready(items) = &self.list else {
            return;
        };
        if let Some(sel) = &self.selected_slug {
            if items.iter().any(|i| i.slug == *sel) {
                return;
            }
            // Keep explicitly opened deep-linked board even if beyond page 1.
            if matches!(self.board, Loaded::Ready(_) | Loaded::Waiting) {
                return;
            }
        }
        if let Some(first) = items.iter().find(|i| !i.archived).or_else(|| items.first()) {
            let slug = first.slug.clone();
            self.open_board(slug, cx);
        }
    }

    fn fetch_board(&mut self, slug: String, cx: &mut Context<Self>) {
        if self.reading_board.as_deref() == Some(slug.as_str()) {
            return;
        }
        self.reading_board = Some(slug.clone());
        let host = self.host.clone();
        cx.spawn(async move |this, cx| {
            let fetched = host
                .get::<LibraryItem>(format!("/v1/host/library/{slug}"))
                .await;
            let _ = this.update(cx, |lib, cx| {
                if lib.reading_board.as_deref() == Some(slug.as_str()) {
                    lib.reading_board = None;
                }
                if lib.selected_slug.as_deref() != Some(slug.as_str()) {
                    return;
                }
                match fetched {
                    Answer::Said(item) => {
                        lib.upsert_summary(&item);
                        lib.board = Loaded::Ready(item);
                    }
                    Answer::Missing => {
                        lib.board = Loaded::Unread;
                        lib.notice = Some("That board no longer exists.".into());
                    }
                    _ => {
                        if !matches!(lib.board, Loaded::Ready(_)) {
                            lib.board = Loaded::Unread;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn upsert_summary(&mut self, item: &LibraryItem) {
        let summary = item.to_summary();
        if let Loaded::Ready(items) = &mut self.list {
            if let Some(existing) = items.iter_mut().find(|i| i.slug == summary.slug) {
                *existing = summary;
            } else {
                items.insert(0, summary);
            }
            items.sort_by(|a, b| {
                a.archived
                    .cmp(&b.archived)
                    .then_with(|| b.pinned.cmp(&a.pinned))
                    .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
                    .then_with(|| a.slug.cmp(&b.slug))
            });
        }
    }

    fn author_name(&self, agent_id: Option<&str>) -> Option<SharedString> {
        let id = agent_id.and_then(|s| Uuid::parse_str(s).ok())?;
        self.members
            .iter()
            .find(|m| m.host_id == id)
            .map(|m| m.name.clone())
    }
}

impl Render for Library {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        view::render(self, Palette::of(window, cx), window, cx)
    }
}
