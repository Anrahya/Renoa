//! The one chat the app keeps with each agent, and the lines it shows.

use std::{
    collections::HashSet,
    ops::Range,
    time::{Duration, Instant},
};

use renoa_protocol::{
    AgentMessageKind, CommandId, CommandInput, ExecutionEventKind, ExecutionTerminal, LiveActivity,
    normalize_activity,
};
pub use renoa_rcp_wire::app_chat_task_id;
use renoa_rcp_wire::{TaskEvent, TaskEventKind};

/// Who said a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Speaker {
    Owner,
    /// The agent of this chat.
    Agent,
    /// Another of the owner's agents, messaging the agent of this chat or
    /// answering it.
    OtherAgent {
        name: String,
        kind: AgentMessageKind,
    },
}

impl Speaker {
    /// The line over what another agent said, naming it.
    pub fn heading(&self) -> Option<String> {
        let Self::OtherAgent { name, kind } = self else {
            return None;
        };
        Some(match kind {
            AgentMessageKind::Request => format!("Message from {name}"),
            AgentMessageKind::Reply => format!("{name} replied"),
            AgentMessageKind::Failure => format!("{name} couldn't answer"),
        })
    }
}

/// One line of a chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub speaker: Speaker,
    pub text: String,
    /// Whether the line says a turn failed rather than what the agent said.
    pub failed: bool,
    /// When it was said, in Unix milliseconds. An owner's line has no time of
    /// its own: it takes the time the agent began answering it.
    pub at_ms: Option<i64>,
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
                    // Shown even when quiet, so the agent's answer reads as one.
                    let speaker = Speaker::OtherAgent {
                        name: origin.name.clone(),
                        kind: origin.kind,
                    };
                    self.say(speaker, text, false, None, true);
                } else if !quiet && author.is_principal() {
                    // A quiet command is not the owner speaking.
                    self.say(Speaker::Owner, text, false, None, true);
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
                let took = self.lines.len() - untimed..self.lines.len();
                for (line, arrived) in self.lines[took.clone()]
                    .iter_mut()
                    .zip(&mut self.arrived[took.clone()])
                {
                    line.at_ms = at_ms;
                    if !fresh {
                        *arrived = None;
                    }
                }
                match &event.kind {
                    ExecutionEventKind::TurnStarted | ExecutionEventKind::ExecutionStarted => {
                        self.working = true;
                        self.active_command = Some(*command_id);
                        self.latest_command = Some(*command_id);
                    }
                    ExecutionEventKind::AssistantMessage { text } => {
                        self.active_command = Some(*command_id);
                        self.doing = None;
                        if fresh && !text.trim().is_empty() {
                            let ms = (1_800 + text.len() as u64 * 22).min(5_500);
                            self.speaking_until = Some(Instant::now() + Duration::from_millis(ms));
                        }
                        self.say(Speaker::Agent, text, false, at_ms, fresh);
                    }
                    ExecutionEventKind::ExecutionTerminated { terminal } => {
                        self.terminated.insert(*command_id);
                        if self.active_command == Some(*command_id) {
                            self.active_command = None;
                        }
                        self.working = false;
                        self.doing = None;
                        if let ExecutionTerminal::Failed { error } = terminal {
                            self.say(Speaker::Agent, failure_text(error), true, at_ms, fresh);
                        }
                    }
                    ExecutionEventKind::ToolStarted { activity, .. } => {
                        self.working = true;
                        self.active_command = Some(*command_id);
                        self.doing = activity.as_deref().and_then(normalize_activity);
                    }
                    ExecutionEventKind::ToolFinished { .. } => {}
                }
                (!took.is_empty()).then_some(took)
            }
        }
    }

    /// Applies one ephemeral live activity frame, returning whether `doing` changed.
    pub fn apply_live(&mut self, command_id: CommandId, activity: &LiveActivity) -> bool {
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
            LiveActivity::TextReset => self.doing.take().is_some(),
            LiveActivity::TextDelta { .. } => {
                self.speaking_until = Some(Instant::now() + Duration::from_millis(1_400));
                false
            }
        }
    }

    /// Clears transient live activity after the coordinator link drops.
    pub fn clear_live(&mut self) {
        self.doing = None;
        self.speaking_until = None;
    }

    /// Adds a line, unless it says nothing. Another agent's line always
    /// shows: its heading says something even when its text is empty.
    fn say(&mut self, speaker: Speaker, text: &str, failed: bool, at_ms: Option<i64>, fresh: bool) {
        let text = text.trim();
        if !text.is_empty() || matches!(speaker, Speaker::OtherAgent { .. }) {
            self.lines.push(Line {
                speaker,
                text: text.to_owned(),
                failed,
                at_ms,
            });
            self.arrived.push(fresh.then(Instant::now));
        }
    }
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

#[cfg(test)]
mod tests;
