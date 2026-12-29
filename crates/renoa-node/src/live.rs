//! A running turn's events, reported as they happen so attached surfaces see
//! the turn before it ends.
//!
//! Complete events (tool calls and intermediate assistant messages) are
//! recorded durably, and the end-of-turn projection records whatever is still
//! missing. Visible text deltas are ephemeral: they are sent to the session
//! loop as live frames and never stored. Raw reasoning never leaves the Host;
//! summarized reasoning may emit a bounded one-line plain-text `activity`.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex, PoisonError},
    time::Instant,
};

use renoa_agent::{AgentEvent, AgentEventSink, AssistantContent, BoxFuture};
use renoa_protocol::{
    CommandId, ExecutionEventKind, LiveActivity, normalize_progress_note, progress_note_activity,
};
use renoa_rcp_wire::TaskId;

use crate::{
    bridge::NodeRuntime,
    live_text::LiveText,
    node_log,
    node_store::{LiveLedger, NodeStoreError},
    projection::{project_tool_result, project_tool_start},
};

/// One piece of ephemeral live activity, on its way to the coordinator.
#[derive(Debug, Clone)]
pub(crate) struct LiveFrame {
    pub(crate) task_id: TaskId,
    pub(crate) command_id: CommandId,
    pub(crate) activity: LiveActivity,
}

pub(crate) struct LiveEvents {
    runtime: Arc<NodeRuntime>,
    task_id: TaskId,
    command_id: CommandId,
    /// Held only to count a report, never across an await.
    ledger: Mutex<LiveLedger>,
    /// Held only to coalesce a delta, never across an await.
    text: Mutex<LiveText>,
    /// Tool names configured for the session whose schemas use Renoa's
    /// injected synthetic `activity` property.
    synthetic_activity_tools: HashSet<String>,
    inner: Arc<dyn AgentEventSink>,
}

impl LiveEvents {
    pub(crate) async fn start(
        runtime: Arc<NodeRuntime>,
        task_id: TaskId,
        command_id: CommandId,
        synthetic_activity_tools: HashSet<String>,
        inner: Arc<dyn AgentEventSink>,
    ) -> Result<Self, NodeStoreError> {
        let ledger = runtime.state.live_ledger(command_id).await?;
        Ok(Self {
            runtime,
            task_id,
            command_id,
            ledger: Mutex::new(ledger),
            text: Mutex::new(LiveText::default()),
            synthetic_activity_tools,
            inner,
        })
    }

    fn uses_synthetic_activity(&self, tool_name: &str) -> bool {
        self.synthetic_activity_tools.contains(tool_name)
    }

    /// No receiver is a node with no coordinator session, which drops the
    /// frame: live activity is never kept for later.
    fn send_live(&self, activity: LiveActivity) {
        let _ = self.runtime.live.send(LiveFrame {
            task_id: self.task_id,
            command_id: self.command_id,
            activity,
        });
    }

    /// The durable events one agent event completes.
    fn complete(&self, event: &AgentEvent) -> Vec<ExecutionEventKind> {
        match event {
            AgentEvent::ToolExecutionStart { call } => {
                vec![project_tool_start(
                    call,
                    self.uses_synthetic_activity(&call.name),
                )]
            }
            AgentEvent::ToolExecutionEnd { result, .. } => {
                match project_tool_result(result.clone()) {
                    Ok(finished) => vec![finished],
                    Err(error) => {
                        self.warn(&error.to_string());
                        Vec::new()
                    }
                }
            }
            _ => completion_events(event),
        }
    }

    async fn record(&self, kind: ExecutionEventKind) {
        // The ledger only decides what to record live. The end-of-turn
        // projection reconciles against the database, so counts left by a
        // panic cannot lose an event.
        let admitted = self
            .ledger
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .admit(&kind);
        match admitted {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => return self.warn(&error.to_string()),
        }
        match self
            .runtime
            .state
            .append_progress(self.command_id, kind)
            .await
        {
            Ok(true) => self.runtime.signal_commit(),
            Ok(false) => {}
            Err(error) => self.warn(&error.to_string()),
        }
    }

    fn warn(&self, error: &str) {
        node_log::event(
            "warn",
            "progress_unrecorded",
            &serde_json::json!({ "command_id": self.command_id, "error": error }),
        );
    }
}

/// The durable events one agent event completes without side effects.
///
/// A model response's text is recorded live only when the response also calls
/// a tool: that text is a progress note accompanying the tool calls, normalized
/// to one bounded plain sentence. A final answer has no tool call and is
/// recorded by the end-of-turn projection. A compaction summary's end reaches
/// the node without content (the loop's `renoa.agent.compaction` binding drops
/// it), so it is never recorded as an assistant message.
pub(crate) fn completion_events(event: &AgentEvent) -> Vec<ExecutionEventKind> {
    match event {
        AgentEvent::ModelRequestEnd { response, .. }
            if response
                .content
                .iter()
                .any(|block| matches!(block, AssistantContent::ToolCall { .. })) =>
        {
            response
                .content
                .iter()
                .filter_map(|block| match block {
                    AssistantContent::Text { text, .. } => normalize_progress_note(text)
                        .map(|text| ExecutionEventKind::AssistantMessage { text, note: true }),
                    _ => None,
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// The live `Activity` frames that progress notes in `kinds` publish.
fn note_activities(kinds: &[ExecutionEventKind]) -> Vec<LiveActivity> {
    kinds
        .iter()
        .filter_map(|kind| match kind {
            ExecutionEventKind::AssistantMessage { text, note: true } => {
                progress_note_activity(text).map(|text| LiveActivity::Activity { text })
            }
            _ => None,
        })
        .collect()
}

impl AgentEventSink for LiveEvents {
    fn emit(&self, event: AgentEvent) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let kinds = self.complete(&event);
            // Live text goes first, so it precedes the durable record that
            // supersedes it on the way to the coordinator.
            let activity = self
                .text
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .observe(&event, Instant::now());
            if let Some(activity) = activity {
                self.send_live(activity);
            }
            // A progress note also updates the working line right away, before
            // the next tool call arrives.
            for activity in note_activities(&kinds) {
                self.send_live(activity);
            }
            for kind in kinds {
                self.record(kind).await;
            }
            self.inner.emit(event).await;
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use renoa_agent::{AssistantContent, AssistantMetadata, ModelResponse, StopReason, ToolCall};
    use renoa_protocol::{MAX_ACTIVITY_BYTES, MAX_PROGRESS_NOTE_BYTES};
    use serde_json::json;

    fn response(content: Vec<AssistantContent>) -> AgentEvent {
        AgentEvent::ModelRequestEnd {
            invocation_id: "invocation".to_owned(),
            response: ModelResponse {
                content,
                stop_reason: StopReason::ToolUse,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
        }
    }

    fn call() -> AssistantContent {
        AssistantContent::ToolCall {
            call: ToolCall {
                id: "call-1".to_owned(),
                name: "read_file".to_owned(),
                arguments: json!({ "path": "Cargo.toml" }),
                thought_signature: None,
                namespace: None,
            },
        }
    }

    #[test]
    fn response_text_alongside_tools_is_a_bounded_plain_note_and_final_is_left_to_projection() {
        let long = format!("  Checking\n\nconfig\x1b\u{200B} {}  ", "x".repeat(400));
        let events = completion_events(&response(vec![
            AssistantContent::text(&long),
            AssistantContent::text("  \n\t "),
            call(),
        ]));
        assert_eq!(events.len(), 1);
        let ExecutionEventKind::AssistantMessage { text, note } = &events[0] else {
            panic!("a note is an assistant message");
        };
        assert!(*note);
        assert!(text.len() <= MAX_PROGRESS_NOTE_BYTES);
        assert!(text.starts_with("Checking config xxx"));
        assert!(!text.contains('\u{200B}'));
        assert!(!text.contains('\x1b'));

        let activities = note_activities(&events);
        assert_eq!(activities.len(), 1);
        let LiveActivity::Activity { text: activity } = &activities[0] else {
            panic!("a note publishes an activity line");
        };
        assert!(activity.len() <= MAX_ACTIVITY_BYTES);

        let final_reply = completion_events(&response(vec![AssistantContent::text("Done.")]));
        assert!(
            final_reply.is_empty(),
            "the projection records final replies"
        );
    }
}
