//! Durable snapshot export/restore for [`Transcript`].

use super::{Line, Speaker, Transcript};
use crate::cache::TranscriptSnapshot;

impl Transcript {
    /// Exports the durable projection state for disk caching, or `None` when no
    /// task event has been applied yet.
    pub(crate) fn snapshot(&self) -> Option<TranscriptSnapshot> {
        let through = self.through?;
        let terminated = [self.active_command, self.latest_command]
            .into_iter()
            .flatten()
            .filter(|id| self.terminated.contains(id))
            .collect();
        let request_lines = self.request_lines.iter().map(|(&k, &v)| (k, v)).collect();
        let pending_sends = self
            .pending_sends
            .iter()
            .map(|((cmd, call), (to, body))| (*cmd, call.clone(), to.clone(), body.clone()))
            .collect();
        let active_traces = self
            .active_traces
            .iter()
            .filter(|(cmd, steps)| !self.terminated.contains(cmd) && !steps.is_empty())
            .map(|(&cmd, steps)| (cmd, steps.clone()))
            .collect();
        Some(TranscriptSnapshot {
            through,
            lines: self.lines.clone(),
            working: self.working,
            active_command: self.active_command,
            latest_command: self.latest_command,
            terminated,
            request_lines,
            pending_sends,
            active_traces,
        })
    }

    /// Restores a transcript at rest from a validated cached snapshot.
    pub(crate) fn from_snapshot(snapshot: TranscriptSnapshot) -> Self {
        let line_count = snapshot.lines.len();
        let request_lines = snapshot
            .request_lines
            .into_iter()
            .filter(|&(_, idx)| {
                matches!(
                    snapshot.lines.get(idx),
                    Some(Line {
                        speaker: Speaker::AgentExchange(_),
                        ..
                    })
                )
            })
            .collect();
        let pending_sends = snapshot
            .pending_sends
            .into_iter()
            .map(|(cmd, call, to, body)| ((cmd, call), (to, body)))
            .collect();
        let active_traces = snapshot.active_traces.into_iter().collect();
        Self {
            lines: snapshot.lines,
            arrived: vec![None; line_count],
            through: Some(snapshot.through),
            working: snapshot.working,
            doing: None,
            active_command: snapshot.active_command,
            latest_command: snapshot.latest_command,
            terminated: snapshot.terminated.into_iter().collect(),
            request_lines,
            pending_sends,
            active_traces,
            open_tools: Default::default(),
            open_library_calls: Default::default(),
            active_library_updates: Default::default(),
            live_library_events: Vec::new(),
            last_agent_line: Default::default(),
            recorded_counts: Default::default(),
            draft: None,
            speaking_until: None,
        }
    }
}
