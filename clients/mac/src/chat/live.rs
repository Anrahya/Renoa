//! Live streaming draft and turn work-trace transitions on [`Transcript`].

use std::time::{Duration, Instant};

use renoa_protocol::{CommandId, LiveActivity, normalize_activity, normalize_progress_note};
use serde_json::Value;

use super::{
    Line, Speaker, Transcript,
    trace::{LiveDraft, MAX_TRACE_STEPS, WorkStep, WorkStepKind, label_for_tool},
};
use crate::library::model::LibraryToolEvent;

impl Transcript {
    /// Active work steps (tools + folded interim progress notes) for the
    /// currently running command, shown live before the final reply lands.
    pub fn live_steps(&self) -> Vec<WorkStep> {
        self.running_command()
            .and_then(|cmd| self.active_traces.get(&cmd))
            .cloned()
            .unwrap_or_default()
    }

    /// Ephemeral live reply text streaming for the currently running command.
    pub fn streaming_text(&self) -> Option<&str> {
        let draft = self.draft.as_ref()?;
        if self.running_command() == Some(draft.command_id)
            || self.latest_command == Some(draft.command_id)
        {
            let text = draft.text.as_str();
            (!text.trim().is_empty()).then_some(text)
        } else {
            None
        }
    }

    /// Records a model progress note written alongside tool calls as one plain-text
    /// trace step, never a reply bubble.
    pub(super) fn record_progress_note(&mut self, command_id: CommandId, raw: &str, at_ms: i64) {
        let Some(text) = normalize_progress_note(raw) else {
            return;
        };
        let steps = self.active_traces.entry(command_id).or_default();
        if steps.len() < MAX_TRACE_STEPS {
            steps.push(WorkStep {
                label: text,
                kind: WorkStepKind::ProgressNote,
                started_at_ms: at_ms,
                finished_at_ms: Some(at_ms),
            });
        }
    }

    /// Records the start of a tool call into the turn's work trace, folding any
    /// immediately preceding intermediate assistant narration from the same command.
    pub(super) fn record_tool_start(
        &mut self,
        command_id: CommandId,
        call_id: &str,
        name: &str,
        arguments: &Value,
        activity: Option<&str>,
        at_ms: i64,
    ) {
        if let Some(prev_idx) = self.last_agent_line.remove(&command_id)
            && prev_idx + 1 == self.lines.len()
            && matches!(self.lines[prev_idx].speaker, Speaker::Agent)
            && !self.lines[prev_idx].failed
            && let Some(prev) = self.lines.pop()
        {
            let _ = self.arrived.pop();
            let steps = self.active_traces.entry(command_id).or_default();
            for step in prev.trace {
                if steps.len() < MAX_TRACE_STEPS {
                    steps.push(step);
                }
            }
            if steps.len() < MAX_TRACE_STEPS {
                steps.push(WorkStep {
                    label: prev.text,
                    kind: WorkStepKind::Note,
                    started_at_ms: prev.at_ms.unwrap_or(at_ms),
                    finished_at_ms: Some(at_ms),
                });
            }
            if !prev.library_updates.is_empty() {
                self.active_library_updates
                    .entry(command_id)
                    .or_default()
                    .extend(prev.library_updates);
            }
        }

        let label = label_for_tool(name, arguments, activity);
        let steps = self.active_traces.entry(command_id).or_default();
        if steps.len() < MAX_TRACE_STEPS {
            let idx = steps.len();
            steps.push(WorkStep {
                label,
                kind: WorkStepKind::Tool {
                    name: name.to_owned(),
                    failed: false,
                },
                started_at_ms: at_ms,
                finished_at_ms: None,
            });
            self.open_tools
                .insert((command_id, call_id.to_owned()), idx);
        }
    }

    /// Records a verified `library` tool completion for live refresh (including
    /// delegated agent-to-agent turns) and chat cards (for regular turns).
    pub(super) fn record_library_finish(
        &mut self,
        command_id: CommandId,
        call_id: &str,
        output: &str,
        is_error: bool,
        fresh: bool,
        is_request: bool,
    ) {
        if self
            .open_library_calls
            .remove(&(command_id, call_id.to_owned()))
            && !is_error
            && let Some(ev) = LibraryToolEvent::parse_tool_output(output)
        {
            if fresh {
                self.live_library_events.push(ev.clone());
            }
            if !is_request {
                let list = self.active_library_updates.entry(command_id).or_default();
                if list.len() < MAX_TRACE_STEPS {
                    list.push(ev);
                }
            }
        }
    }

    /// Marks an in-flight tool call finished.
    pub(super) fn record_tool_finish(
        &mut self,
        command_id: CommandId,
        call_id: &str,
        is_error: bool,
        at_ms: i64,
    ) {
        let Some(idx) = self.open_tools.remove(&(command_id, call_id.to_owned())) else {
            return;
        };
        let Some(step) = self
            .active_traces
            .get_mut(&command_id)
            .and_then(|steps| steps.get_mut(idx))
        else {
            return;
        };
        step.finished_at_ms = Some(at_ms);
        if let WorkStepKind::Tool { failed, .. } = &mut step.kind {
            *failed = is_error;
        }
    }

    /// Closes any still-open tool steps for `command_id` when its turn ends.
    pub(super) fn close_open_tools(
        &mut self,
        command_id: CommandId,
        failed_turn: bool,
        at_ms: i64,
    ) {
        self.open_tools.retain(|(cmd, _), _| *cmd != command_id);
        if let Some(steps) = self.active_traces.get_mut(&command_id) {
            for step in steps {
                if step.finished_at_ms.is_none() {
                    step.finished_at_ms = Some(at_ms);
                    if failed_turn && let WorkStepKind::Tool { failed, .. } = &mut step.kind {
                        *failed = true;
                    }
                }
            }
        }
    }

    /// Drains the accumulated work steps (tools + folded progress notes) for
    /// `command_id` to render as a visual provenance thread above the final reply.
    pub(super) fn take_turn_trace(&mut self, command_id: CommandId) -> Vec<WorkStep> {
        self.open_tools.retain(|(cmd, _), _| *cmd != command_id);
        self.active_traces.remove(&command_id).unwrap_or_default()
    }

    /// Drains verified `library` tool updates accumulated for `command_id`.
    pub(super) fn take_library_updates(&mut self, command_id: CommandId) -> Vec<LibraryToolEvent> {
        self.active_library_updates
            .remove(&command_id)
            .unwrap_or_default()
    }

    /// Drains fresh live `library` updates so the open Library pane refreshes immediately.
    pub fn take_live_library_events(&mut self) -> Vec<LibraryToolEvent> {
        std::mem::take(&mut self.live_library_events)
    }

    /// Adds an owner line carrying optional file/image attachments.
    pub(super) fn say_owner(&mut self, text: &str, attachments: Vec<renoa_protocol::Attachment>) {
        let text = text.trim();
        if !text.is_empty() || !attachments.is_empty() {
            self.lines.push(Line {
                speaker: Speaker::Owner,
                text: text.to_owned(),
                failed: false,
                at_ms: None,
                attachments,
                trace: Vec::new(),
                library_updates: Vec::new(),
            });
            self.arrived.push(Some(Instant::now()));
        }
    }

    /// Adds a line, unless it says nothing. An agent exchange or system-run
    /// chip always shows: its label says something even when its text is empty.
    pub(super) fn say(
        &mut self,
        speaker: Speaker,
        text: &str,
        failed: bool,
        at_ms: Option<i64>,
        fresh: bool,
    ) {
        self.say_with_details(speaker, text, failed, at_ms, fresh, Vec::new(), Vec::new());
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn say_with_details(
        &mut self,
        speaker: Speaker,
        text: &str,
        failed: bool,
        at_ms: Option<i64>,
        fresh: bool,
        trace: Vec<WorkStep>,
        library_updates: Vec<LibraryToolEvent>,
    ) {
        let text = text.trim();
        if !text.is_empty()
            || matches!(
                speaker,
                Speaker::AgentExchange(_) | Speaker::SystemRun { .. }
            )
        {
            self.lines.push(Line {
                speaker,
                text: text.to_owned(),
                failed,
                at_ms,
                attachments: Vec::new(),
                trace,
                library_updates,
            });
            self.arrived.push(fresh.then(Instant::now));
        }
    }

    /// If a turn ended cleanly after folding an intermediate assistant note into
    /// its trace without emitting a later final message, restore that note as the
    /// visible agent reply so nothing the agent told the owner is ever lost.
    pub(super) fn restore_folded_note_if_unanswered(
        &mut self,
        command_id: CommandId,
        at_ms: Option<i64>,
        fresh: bool,
    ) {
        self.open_tools.retain(|(cmd, _), _| *cmd != command_id);
        let mut remaining = self.active_traces.remove(&command_id).unwrap_or_default();
        let library_updates = self.take_library_updates(command_id);
        let Some(note_pos) = remaining.iter().rposition(WorkStep::is_note) else {
            return;
        };
        let note = remaining.remove(note_pos);
        let speaker = if matches!(note.kind, WorkStepKind::ProgressNote) {
            Speaker::ProgressNote
        } else {
            Speaker::Agent
        };
        let tools: Vec<WorkStep> = remaining.into_iter().filter(WorkStep::is_tool).collect();
        self.lines.push(Line {
            speaker,
            text: note.label,
            failed: false,
            at_ms: Some(note.started_at_ms).or(at_ms),
            attachments: Vec::new(),
            trace: tools,
            library_updates,
        });
        self.arrived.push(fresh.then(Instant::now));
    }

    /// Updates the ephemeral streaming draft from a live frame.
    pub(super) fn apply_live_frame(
        &mut self,
        command_id: CommandId,
        activity: &LiveActivity,
    ) -> bool {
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
            LiveActivity::TextReset => {
                let cleared_doing = self.doing.take().is_some();
                let cleared_draft = self
                    .draft
                    .as_ref()
                    .is_some_and(|d| d.command_id == command_id)
                    && {
                        if let Some(d) = &mut self.draft {
                            d.text.clear();
                            d.next_sequence = 0;
                        }
                        true
                    };
                cleared_doing || cleared_draft
            }
            LiveActivity::TextDelta { sequence, text } => {
                if self.request_lines.contains_key(&command_id) {
                    return false;
                }
                self.speaking_until = Some(Instant::now() + Duration::from_millis(1_400));
                let first = self.recorded_counts.get(&command_id).copied().unwrap_or(0);
                let current = self.draft.take().filter(|d| d.command_id == command_id);
                self.draft = match (*sequence, current) {
                    (0, Some(prev)) if !prev.text.is_empty() => Some(LiveDraft {
                        command_id,
                        index: (prev.index + 1).max(first),
                        text: text.clone(),
                        next_sequence: 1,
                    }),
                    (0, prev) => Some(LiveDraft {
                        command_id,
                        index: prev.map_or(first, |d| d.index).max(first),
                        text: text.clone(),
                        next_sequence: 1,
                    }),
                    (seq, Some(mut prev)) if seq == prev.next_sequence => {
                        prev.index = prev.index.max(first);
                        prev.text.push_str(text);
                        prev.next_sequence = seq + 1;
                        Some(prev)
                    }
                    _ => None,
                };
                self.draft.is_some()
            }
        }
    }
}
