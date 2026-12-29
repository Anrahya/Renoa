//! The one chat the app keeps with each agent, and the lines it shows.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    time::{Duration, Instant},
};

use renoa_protocol::{
    AgentMessageKind, Attachment, CommandId, CommandInput, ExecutionEventKind, ExecutionTerminal,
    LiveActivity, normalize_activity,
};
pub use renoa_rcp_wire::app_chat_task_id;
use renoa_rcp_wire::{TaskEvent, TaskEventKind};
use serde::{Deserialize, Serialize};

use self::exchange::parse_message_agent_args;
pub use self::exchange::{AgentExchange, ExchangeKind, ExchangeTurn};
use self::trace::{AUTOMATIONS_SURFACE, LiveDraft, parse_automation_submission};
pub use self::trace::{WorkStep, trace_summary_label, unique_tool_medallions};
use crate::library::model::LibraryToolEvent;

/// Who said a line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Speaker {
    Owner,
    /// The agent of this chat.
    Agent,
    /// A mid-turn progress note kept plain-text, never Markdown or a reply bubble.
    ProgressNote,
    /// A compact, expandable agent-to-agent exchange pill.
    AgentExchange(AgentExchange),
    /// A scheduled routine or internal follow-up trigger submitted by the node's automation surface.
    SystemRun {
        title: String,
    },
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
    /// Files attached by the owner to this message, if any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// Chronological tool calls and folded interim notes from the turn that produced this line.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trace: Vec<WorkStep>,
    /// Verified mutating `library` tool updates produced during this turn, rendered as chat cards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub library_updates: Vec<LibraryToolEvent>,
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
    /// In-flight work trace steps (tool calls + folded interim notes) per command.
    active_traces: HashMap<CommandId, Vec<WorkStep>>,
    /// Maps `(command_id, call_id)` to the open tool step's index in `active_traces`.
    open_tools: HashMap<(CommandId, String), usize>,
    /// In-flight `library` tool calls awaiting `ToolFinished` to verify chat cards & live sync.
    open_library_calls: HashSet<(CommandId, String)>,
    /// Verified mutating `library` updates accumulated for the open command's next agent line.
    active_library_updates: HashMap<CommandId, Vec<LibraryToolEvent>>,
    /// Fresh live `library` updates waiting to trigger an immediate Library view refresh.
    live_library_events: Vec<LibraryToolEvent>,
    /// Index of the most recent `Speaker::Agent` line emitted by each command so a
    /// following tool call on the same command folds that interim narration into the trace.
    last_agent_line: HashMap<CommandId, usize>,
    /// Number of recorded `AssistantMessage` events per command (for live draft indexing).
    recorded_counts: HashMap<CommandId, usize>,
    /// Ephemeral live reply text currently streaming over `LiveActivity::TextDelta`.
    draft: Option<LiveDraft>,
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
                    attachments,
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
                } else if !quiet && command.surface.as_str() == AUTOMATIONS_SURFACE {
                    let (title, body) = parse_automation_submission(text);
                    self.say(Speaker::SystemRun { title }, &body, false, None, true);
                } else if !quiet && author.is_principal() {
                    // A quiet command is not the owner speaking.
                    self.say_owner(text, attachments.clone());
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
                    ExecutionEventKind::AssistantMessage { text, note } => {
                        self.active_command = Some(*command_id);
                        let count = self.recorded_counts.entry(*command_id).or_insert(0);
                        let recorded_idx = *count;
                        *count += 1;
                        if self
                            .draft
                            .as_ref()
                            .is_some_and(|d| d.command_id == *command_id && d.index <= recorded_idx)
                        {
                            self.draft = None;
                        }
                        if *note {
                            self.working = true;
                            if let Some(activity) = renoa_protocol::progress_note_activity(text) {
                                self.doing = Some(activity);
                            }
                            if !self.request_lines.contains_key(command_id) {
                                self.record_progress_note(*command_id, text, event.recorded_at_ms);
                            }
                        } else {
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
                            } else if !text.trim().is_empty() {
                                if fresh {
                                    let ms = (1_800 + text.len() as u64 * 22).min(5_500);
                                    self.speaking_until =
                                        Some(Instant::now() + Duration::from_millis(ms));
                                }
                                let trace = self.take_turn_trace(*command_id);
                                let library_updates = self.take_library_updates(*command_id);
                                self.say_with_details(
                                    Speaker::Agent,
                                    text,
                                    false,
                                    at_ms,
                                    fresh,
                                    trace,
                                    library_updates,
                                );
                                self.last_agent_line
                                    .insert(*command_id, self.lines.len() - 1);
                            }
                        }
                    }
                    ExecutionEventKind::ExecutionTerminated { terminal } => {
                        self.terminated.insert(*command_id);
                        self.pending_sends.retain(|(cmd, _), _| cmd != command_id);
                        self.open_library_calls.retain(|(cmd, _)| cmd != command_id);
                        self.last_agent_line.remove(command_id);
                        self.recorded_counts.remove(command_id);
                        if self
                            .draft
                            .as_ref()
                            .is_some_and(|d| d.command_id == *command_id)
                        {
                            self.draft = None;
                        }
                        let request_line = self.request_lines.remove(command_id);
                        if self.active_command == Some(*command_id) {
                            self.active_command = None;
                        }
                        self.working = false;
                        self.doing = None;
                        let failed_turn = matches!(terminal, ExecutionTerminal::Failed { .. });
                        self.close_open_tools(*command_id, failed_turn, event.recorded_at_ms);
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
                                let trace = self.take_turn_trace(*command_id);
                                let library_updates = self.take_library_updates(*command_id);
                                self.say_with_details(
                                    Speaker::Agent,
                                    notice,
                                    true,
                                    at_ms,
                                    fresh,
                                    trace,
                                    library_updates,
                                );
                            }
                        } else if request_line.is_none() {
                            self.restore_folded_note_if_unanswered(*command_id, at_ms, fresh);
                        } else {
                            let _ = self.take_turn_trace(*command_id);
                            let _ = self.take_library_updates(*command_id);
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
                        if name == "library" {
                            self.open_library_calls
                                .insert((*command_id, call_id.clone()));
                        }
                        if name == "message_agent" {
                            if let Some((to, body)) = parse_message_agent_args(arguments) {
                                self.pending_sends
                                    .insert((*command_id, call_id.clone()), (to, body));
                            }
                        } else if !self.request_lines.contains_key(command_id) {
                            self.record_tool_start(
                                *command_id,
                                call_id,
                                name,
                                arguments,
                                activity.as_deref(),
                                event.recorded_at_ms,
                            );
                        }
                    }
                    ExecutionEventKind::ToolFinished {
                        call_id,
                        output,
                        is_error,
                    } => {
                        let is_request = self.request_lines.contains_key(command_id);
                        self.record_library_finish(
                            *command_id,
                            call_id,
                            output,
                            *is_error,
                            fresh,
                            is_request,
                        );
                        if let Some((to, body)) =
                            self.pending_sends.remove(&(*command_id, call_id.clone()))
                        {
                            if !*is_error {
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
                        } else if !is_request {
                            self.record_tool_finish(
                                *command_id,
                                call_id,
                                *is_error,
                                event.recorded_at_ms,
                            );
                        }
                    }
                }
                changed
            }
        }
    }

    /// Applies one ephemeral live activity frame, returning whether visible live state changed.
    pub fn apply_live(&mut self, command_id: CommandId, activity: &LiveActivity) -> bool {
        self.apply_live_frame(command_id, activity)
    }

    /// Clears transient live activity after the coordinator link drops.
    pub fn clear_live(&mut self) {
        self.doing = None;
        self.draft = None;
        self.speaking_until = None;
    }
}

fn merge_range(existing: Option<Range<usize>>, added: Range<usize>) -> Option<Range<usize>> {
    Some(match existing {
        Some(prev) => prev.start.min(added.start)..prev.end.max(added.end),
        None => added,
    })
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

mod exchange;
mod live;
mod snapshot;
#[cfg(test)]
mod tests;
mod trace;
