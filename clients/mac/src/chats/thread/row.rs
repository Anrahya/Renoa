//! Conversation row projection from [`Chats`] state for the virtualized
//! [`gpui_kit::component::message_scroller::MessageScroller`].

use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

use gpui_kit::Image;
use uuid::Uuid;

use crate::{
    chat::{Line, Transcript, WorkStep},
    chats::Chats,
};

/// What a row of the conversation shows.
pub(in crate::chats) struct Row {
    /// `None` past the last line: the agent at work.
    pub(super) line: Option<Line>,
    pub(super) before: Option<Line>,
    /// Whether it is coming in.
    pub(super) live: bool,
    /// What the agent is doing while working (`None` when `line.is_some()` or unknown).
    pub(super) doing: Option<String>,
    /// In-flight tool/note steps shown live while working.
    pub(super) live_steps: Vec<WorkStep>,
    /// Ephemeral live reply text currently streaming while working.
    pub(super) streaming_text: Option<String>,
    /// Shared-file links in this row whose one-time link request failed.
    pub(in crate::chats) failed_shares: BTreeSet<Uuid>,
    /// Whether this row's expandable disclosure (exchange or scheduled run) is open.
    pub(super) expanded: bool,
    /// Cached local previews for sent image attachments on this row, if available.
    pub(super) attachment_previews: HashMap<Uuid, Arc<Image>>,
}

impl Chats {
    /// The rows the conversation shows: its lines, then a working row while
    /// the agent answers.
    pub(in crate::chats) fn rows(&self) -> usize {
        self.transcript().map_or(0, |transcript| {
            transcript.lines().len() + usize::from(transcript.working())
        })
    }

    /// What row `index` shows: a line, with the one before it; past the
    /// last line, the agent at work.
    pub(in crate::chats) fn row(&self, index: usize) -> Row {
        let transcript = self.transcript();
        let lines = transcript.map_or(&[][..], Transcript::lines);
        let line = lines.get(index).cloned();
        let (doing, live_steps, streaming_text) = if line.is_none() {
            (
                transcript.and_then(|t| t.doing().map(str::to_owned)),
                transcript.map_or_else(Vec::new, Transcript::live_steps),
                transcript.and_then(|t| t.streaming_text().map(str::to_owned)),
            )
        } else {
            (None, Vec::new(), None)
        };
        let failed_shares = self
            .chosen_task()
            .and_then(|task_id| self.failed_shares.get(&(task_id, index)))
            .cloned()
            .unwrap_or_default();
        let expanded = self
            .chosen_task()
            .is_some_and(|task_id| self.expanded_exchanges.contains(&(task_id, index)));
        let attachment_previews = line
            .as_ref()
            .filter(|line| !line.attachments.is_empty())
            .map(|line| {
                line.attachments
                    .iter()
                    .filter_map(|att| {
                        self.attachments
                            .preview(att.upload_id())
                            .map(|img| (att.upload_id(), img))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Row {
            line,
            before: index
                .checked_sub(1)
                .and_then(|before| lines.get(before))
                .cloned(),
            live: transcript.is_some_and(|transcript| transcript.coming_in(index)),
            doing,
            live_steps,
            streaming_text,
            failed_shares,
            expanded,
            attachment_previews,
        }
    }
}
