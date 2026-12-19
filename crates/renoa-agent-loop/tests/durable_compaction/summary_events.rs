//! A compaction summary is not an assistant message, so no surface may be
//! told it is one. The loop gives the summary request its own effect binding
//! and that binding never emits the assistant-message events.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use futures_util::{StreamExt, stream};
use renoa_agent::{
    AgentEvent, AgentEventSink, AssistantDelta, BoxFuture, Model, ModelEvent, ModelEventStream,
    ModelRequest, ModelResponse, TokenUsage,
};
use renoa_agent_loop::{
    AgentLoopConfig, ContextBinding, ModelBinding, build_runtime_with_events, recorded_token_usage,
};
use renoa_kernel::{EffectRecovery, EventCursor};
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;

use crate::compaction_support::{
    SUMMARY, ThresholdSizer, compacting_strategy, create_session, nz32, submit_and_drive,
    text_response,
};

/// Streams every response's text as one delta, as a real provider does.
struct StreamingModel {
    responses: Mutex<VecDeque<ModelResponse>>,
}

impl Model for StreamingModel {
    fn stream(
        &self,
        _request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> ModelEventStream<'_> {
        let response = self
            .responses
            .lock()
            .expect("response lock")
            .pop_front()
            .expect("streaming model ran out of responses");
        let mut events = Vec::new();
        for (index, block) in response.content.iter().enumerate() {
            if let renoa_agent::AssistantContent::Text { text, .. } = block {
                events.push(Ok(ModelEvent::ContentDelta {
                    content_index: index,
                    delta: AssistantDelta::Text { text: text.clone() },
                }));
            }
        }
        events.push(Ok(ModelEvent::Completed { response }));
        stream::iter(events).boxed()
    }
}

#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<AgentEvent>>,
}

impl AgentEventSink for RecordingSink {
    fn emit(&self, event: AgentEvent) -> BoxFuture<'_, ()> {
        self.events.lock().expect("event lock").push(event);
        Box::pin(async {})
    }
}

fn with_usage(mut response: ModelResponse, input: u64) -> ModelResponse {
    response.usage = Some(TokenUsage {
        input,
        output: 1,
        cache_read: 0,
        cache_write: 0,
    });
    response
}

/// What one model request emitted: whether it was the summary request, how
/// many request-level and assistant-message events it produced, and how many
/// content blocks its end reported.
struct Invocation {
    is_summary: bool,
    request_chunks: usize,
    message_events: usize,
    response_blocks: usize,
}

fn invocations(events: &[AgentEvent]) -> Vec<Invocation> {
    let mut found: Vec<Invocation> = Vec::new();
    for event in events {
        match event {
            AgentEvent::ModelRequestStart { request, .. } => found.push(Invocation {
                is_summary: request
                    .system_prompt
                    .starts_with("You create durable context checkpoints"),
                request_chunks: 0,
                message_events: 0,
                response_blocks: 0,
            }),
            AgentEvent::ModelRequestChunk { .. } => {
                found
                    .last_mut()
                    .expect("chunk after a request")
                    .request_chunks += 1;
            }
            AgentEvent::MessageStart { .. }
            | AgentEvent::MessageUpdate { .. }
            | AgentEvent::MessageAbort => {
                found
                    .last_mut()
                    .expect("message after a request")
                    .message_events += 1;
            }
            AgentEvent::ModelRequestEnd { response, .. } => {
                found
                    .last_mut()
                    .expect("end after a request")
                    .response_blocks += response.content.len();
            }
            _ => {}
        }
    }
    found
}

#[tokio::test]
async fn a_summary_never_emits_assistant_message_events_and_a_reply_still_does() {
    let directory = tempdir().expect("temporary directory");
    let kernel =
        renoa_kernel::Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");
    let session_id = create_session(&kernel);
    let model = Arc::new(StreamingModel {
        responses: Mutex::new(VecDeque::from([
            with_usage(text_response("First answer."), 5),
            with_usage(text_response(SUMMARY), 7),
            with_usage(text_response("Second answer."), 11),
        ])),
    });
    let sink = Arc::new(RecordingSink::default());
    let strategy = compacting_strategy(Arc::new(ThresholdSizer), nz32(2));
    let runtime = build_runtime_with_events(
        AgentLoopConfig::new("Test summary events.", nz32(4), nz32(2)),
        ContextBinding::new("test-summary-events-v1", Arc::new(strategy)),
        ModelBinding::new("model-v1", model, EffectRecovery::SafeToReplay),
        Vec::new(),
        sink.clone(),
    )
    .expect("build runtime");

    submit_and_drive(&kernel, session_id, &runtime, "First question.").await;
    submit_and_drive(&kernel, session_id, &runtime, "Second question.").await;

    let events = sink.events.lock().expect("event lock");
    let found = invocations(&events);
    assert_eq!(found.len(), 3, "reply, summary, reply");
    assert!(!found[0].is_summary && !found[2].is_summary);
    assert!(found[1].is_summary);
    assert!(
        found[1].request_chunks > 0,
        "the summary's request-level events still reach observers"
    );
    assert_eq!(
        found[1].message_events, 0,
        "a summary is not an assistant message"
    );
    assert_eq!(
        found[1].response_blocks, 0,
        "a summary's end carries no content an observer could show"
    );
    assert!(
        found[0].response_blocks > 0 && found[2].response_blocks > 0,
        "a reply's end still carries its content"
    );
    assert!(
        found[0].message_events >= 2 && found[2].message_events >= 2,
        "a reply still starts and updates an assistant message"
    );
    drop(events);

    let usage = recorded_token_usage(
        &kernel
            .events_after(session_id, EventCursor::START)
            .expect("read semantic events")
            .events,
    )
    .expect("every response reported usage");
    assert_eq!(
        usage.input,
        5 + 7 + 11,
        "the summary attempt stays in the session's usage"
    );

    let bindings = &runtime.manifest().effect_bindings;
    assert!(bindings.contains_key("renoa.agent.compaction"));
    assert_eq!(
        bindings.get("renoa.agent.compaction"),
        bindings.get("renoa.agent.model"),
        "the summary binding runs the same model revision as a reply"
    );
}

struct ProbingModel {
    responses: Mutex<VecDeque<ModelResponse>>,
    kernel: Arc<renoa_kernel::Kernel>,
    session_id: renoa_kernel::SessionId,
    checkpoint_bytes: Arc<Mutex<Option<usize>>>,
}

impl Model for ProbingModel {
    fn stream(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> ModelEventStream<'_> {
        if request
            .system_prompt
            .starts_with("You create durable context checkpoints")
        {
            let snap = self
                .kernel
                .inspect(self.session_id)
                .expect("inspect in-flight");
            let cp = snap
                .operations
                .last()
                .and_then(|op| op.checkpoint.as_ref())
                .expect("in-flight compaction checkpoint");
            let size = serde_json::to_vec(cp.state())
                .expect("encode checkpoint")
                .len();
            *self.checkpoint_bytes.lock().expect("probe lock") = Some(size);
        }
        let response = self
            .responses
            .lock()
            .expect("responses lock")
            .pop_front()
            .expect("scripted response");
        stream::once(async move { Ok(ModelEvent::Completed { response }) }).boxed()
    }
}

#[tokio::test]
async fn compaction_checkpoint_stays_compact_and_retains_retry_usage_after_outcome_release() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let kernel = Arc::new(renoa_kernel::Kernel::open(&database).expect("open kernel"));
    let session_id = create_session(&kernel);

    // Use a large 256 KiB conversation message so the summary ModelRequest is > 256 KiB,
    // and check both in-flight checkpoint compactness and retry token accounting.
    let big_reply = "A".repeat(256 * 1024);
    let inspected_checkpoint_bytes = Arc::new(Mutex::new(None::<usize>));
    let checkpoint_probe = Arc::clone(&inspected_checkpoint_bytes);
    let kernel_probe = Arc::clone(&kernel);

    let model = Arc::new(ProbingModel {
        responses: Mutex::new(VecDeque::from([
            with_usage(text_response(&big_reply), 5),
            // Attempt 1 fails compaction summary validation but consumes 13 input tokens.
            with_usage(text_response("invalid summary without headings"), 13),
            // Attempt 2 succeeds and consumes 17 input tokens.
            with_usage(text_response(SUMMARY), 17),
            with_usage(text_response("Second answer."), 11),
        ])),
        kernel: kernel_probe,
        session_id,
        checkpoint_bytes: checkpoint_probe,
    });
    let strategy = compacting_strategy(Arc::new(ThresholdSizer), nz32(2));
    let runtime = renoa_agent_loop::build_runtime(
        AgentLoopConfig::new("Test compact checkpoint.", nz32(4), nz32(2)),
        ContextBinding::new("test-compact-checkpoint-v1", Arc::new(strategy)),
        ModelBinding::new("model-v1", model, EffectRecovery::SafeToReplay),
        Vec::new(),
    )
    .expect("build runtime");

    submit_and_drive(&kernel, session_id, &runtime, "First question.").await;
    submit_and_drive(&kernel, session_id, &runtime, "Second question.").await;

    let cp_bytes = inspected_checkpoint_bytes
        .lock()
        .expect("probe lock")
        .expect("compaction ran");
    assert!(
        cp_bytes < 1024,
        "AwaitingCompaction checkpoint must store only a digest, not the 256 KiB summary request (got {cp_bytes} B)"
    );

    // Every effect outcome on the finished operations was released by Schema 6.
    let snap = kernel.inspect(session_id).expect("inspect finished");
    for effect in snap
        .operations
        .iter()
        .flat_map(|op| &op.effect_batches)
        .flat_map(|batch| &batch.effects)
    {
        assert_eq!(effect.request, None);
        assert_eq!(effect.outcome, None);
    }

    // Durable token usage still totals reply 1 + failed retry + valid summary + reply 2!
    let events = kernel
        .events_after(session_id, EventCursor::START)
        .expect("events")
        .events;
    let usage = recorded_token_usage(&events).expect("usage recorded in durable events");
    assert_eq!(usage.input, 5 + 13 + 17 + 11);
    assert_eq!(usage.output, 4);
}
