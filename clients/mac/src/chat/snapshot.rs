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
        Some(TranscriptSnapshot {
            through,
            lines: self.lines.clone(),
            working: self.working,
            active_command: self.active_command,
            latest_command: self.latest_command,
            terminated,
            request_lines,
            pending_sends,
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
            speaking_until: None,
        }
    }
}
