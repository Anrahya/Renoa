use std::{collections::HashMap, num::NonZeroU32, sync::Arc};

use renoa_agent::{
    AssistantContent, AssistantMetadata, Closing, ContentBlock, Message, ModelRequest, StopReason,
    TokenUsage, ToolCall, ToolResult,
};
use renoa_kernel::OperationId;
use serde_json::json;

use super::{
    CompactingContextStrategy, CompactionLimits, CompactionLimitsError, ContextSizer,
    byte_budget::request_visible_json_bytes,
};
use crate::{
    ContextInput, ContextPreparation, ContextStrategy,
    context::{ContextOrigin, model_visible_messages},
};

#[test]
fn limits_reject_every_invalid_budget_ordering() {
    assert!(matches!(
        CompactionLimits::new(nz(10), 10, nz(5), nz(1)),
        Err(CompactionLimitsError::ReservedTokensExhaustWindow { .. })
    ));
    assert!(matches!(
        CompactionLimits::new(nz(100), 20, nz(80), nz(10)),
        Err(CompactionLimitsError::TargetNotBelowDispatchLimit { .. })
    ));
    assert!(matches!(
        CompactionLimits::new(nz(100), 20, nz(50), nz(50)),
        Err(CompactionLimitsError::SummaryNotBelowTarget { .. })
    ));
    let limits = CompactionLimits::new(nz(100), 20, nz(50), nz(10)).expect("valid default limits");
    assert!(matches!(
        limits.with_automatic_compaction_input_tokens(nz(81)),
        Err(CompactionLimitsError::AutomaticCompactionAboveDispatchLimit { .. })
    ));
    assert!(matches!(
        limits.with_automatic_compaction_input_tokens(nz(50)),
        Err(CompactionLimitsError::TargetNotBelowAutomaticCompaction { .. })
    ));
}

#[test]
fn automatic_trigger_compacts_at_the_exact_configured_input_size() {
    let first = OperationId::new();
    let second = OperationId::new();
    let active = OperationId::new();
    let input = context(
        active,
        vec![
            (first, Message::user_text("first request")),
            (first, assistant_text("first response")),
            (second, Message::user_text("second request")),
            (second, assistant_text("second response")),
            (active, Message::user_text("active request")),
        ],
    );
    let strategy = strategy(Arc::new(MessageCountSizer));

    assert!(matches!(
        strategy.prepare(input).expect("prepare context"),
        ContextPreparation::Compact { .. }
    ));
}

#[test]
fn the_default_policy_allows_the_exact_provider_dispatch_limit() {
    let prior = OperationId::new();
    let active = OperationId::new();
    let limits = CompactionLimits::new(nz(100), 20, nz(30), nz(10)).expect("valid limits");
    let strategy = CompactingContextStrategy::new(
        limits,
        NonZeroU32::new(2).expect("non-zero attempts"),
        Arc::new(DispatchLimitSizer),
    );

    assert!(matches!(
        strategy
            .prepare(context(
                active,
                vec![
                    (prior, Message::user_text("prior request")),
                    (prior, assistant_text("prior response")),
                    (active, Message::user_text("active request")),
                ],
            ))
            .expect("prepare context"),
        ContextPreparation::Model { .. }
    ));
}

#[test]
fn an_uncompactable_active_request_can_use_remaining_provider_capacity() {
    let active = OperationId::new();
    let strategy = strategy(Arc::new(FixedSizer(50)));

    assert!(matches!(
        strategy
            .prepare(context(
                active,
                vec![(active, Message::user_text("one indivisible request"))]
            ))
            .expect("prepare context"),
        ContextPreparation::Model { .. }
    ));
}

fn strategy(sizer: Arc<dyn ContextSizer>) -> CompactingContextStrategy {
    let limits = CompactionLimits::new(nz(100), 20, nz(30), nz(10))
        .expect("valid limits")
        .with_automatic_compaction_input_tokens(nz(50))
        .expect("valid automatic trigger");
    CompactingContextStrategy::new(
        limits,
        NonZeroU32::new(2).expect("non-zero attempts"),
        sizer,
    )
}

fn context(active: OperationId, entries: Vec<(OperationId, Message)>) -> ContextInput {
    ContextInput::new(
        active,
        entries
            .into_iter()
            .enumerate()
            .map(|(sequence, (operation, message))| {
                (
                    ContextOrigin::new(
                        operation,
                        u64::try_from(sequence).expect("test sequence fits u64"),
                    ),
                    message,
                )
            })
            .collect(),
        &HashMap::new(),
        None,
        "system",
        &[],
        false,
    )
}

fn assistant_text(text: impl Into<String>) -> Message {
    Message::Assistant {
        content: vec![renoa_agent::AssistantContent::text(text)],
        stop_reason: StopReason::Stop,
        usage: None,
        metadata: AssistantMetadata::default(),
    }
}

fn nz(value: u64) -> std::num::NonZeroU64 {
    std::num::NonZeroU64::new(value).expect("test value is non-zero")
}

struct MessageCountSizer;

impl ContextSizer for MessageCountSizer {
    fn estimate_input_tokens(&self, request: &ModelRequest) -> u64 {
        if request.system_prompt == "system" {
            u64::try_from(request.messages.len()).expect("message count fits u64") * 10
        } else {
            10
        }
    }
}

struct FixedSizer(u64);

impl ContextSizer for FixedSizer {
    fn estimate_input_tokens(&self, _request: &ModelRequest) -> u64 {
        self.0
    }
}

struct DispatchLimitSizer;

impl ContextSizer for DispatchLimitSizer {
    fn estimate_input_tokens(&self, request: &ModelRequest) -> u64 {
        assert_eq!(request.system_prompt, "system", "must not plan compaction");
        80
    }
}

#[test]
fn byte_budget_validation_rejects_invalid_ordering() {
    let limits = CompactionLimits::new(nz(1_000), 100, nz(400), nz(100)).expect("valid limits");
    assert!(matches!(
        limits.with_request_byte_budget(nz(1_000), nz(1_001), nz(500)),
        Err(CompactionLimitsError::AutomaticBytesAboveDispatchLimit { .. })
    ));
    assert!(matches!(
        limits.with_request_byte_budget(nz(1_000), nz(800), nz(800)),
        Err(CompactionLimitsError::TailBytesNotBelowAutomaticCompaction { .. })
    ));
}

#[test]
fn request_visible_json_bytes_matches_model_visible_serialization() {
    let messages = vec![
        Message::User {
            content: vec![
                ContentBlock::text("look at this"),
                ContentBlock::image("AAAA", "image/jpeg"),
            ],
        },
        Message::Assistant {
            content: vec![AssistantContent::tool_call(ToolCall {
                id: "call-1".to_owned(),
                name: "read_file".to_owned(),
                arguments: json!({"path": "img.png"}),
                thought_signature: Some("sig".to_owned()),
                namespace: None,
            })],
            stop_reason: StopReason::ToolUse,
            usage: Some(TokenUsage {
                input: 10,
                output: 5,
                cache_read: 2,
                cache_write: 1,
            }),
            metadata: AssistantMetadata::default(),
        },
        Message::Tool {
            result: ToolResult {
                call_id: "call-1".to_owned(),
                name: "read_file".to_owned(),
                content: vec![ContentBlock::image("BBBB", "image/jpeg")],
                details: Some(json!({"host_only": "x".repeat(50_000)})),
                is_error: false,
                closing: Some(Closing {
                    message: "done".to_owned(),
                    not_run: "skip".to_owned(),
                }),
            },
        },
    ];
    let req = ModelRequest {
        system_prompt: "system".to_owned(),
        messages: messages.clone(),
        tools: Vec::new(),
    };
    let expected = serde_json::to_vec(&ModelRequest {
        system_prompt: "system".to_owned(),
        messages: model_visible_messages(messages),
        tools: Vec::new(),
    })
    .expect("encode model request")
    .len();
    assert_eq!(
        request_visible_json_bytes(&req).expect("measure visible bytes"),
        u64::try_from(expected).expect("fits u64")
    );
}

#[test]
fn byte_trigger_compacts_low_token_image_sessions_and_bounds_tail_bytes() {
    let first = OperationId::new();
    let second = OperationId::new();
    let third = OperationId::new();
    let active = OperationId::new();
    let limits = CompactionLimits::new(nz(400_000), 10_000, nz(80_000), nz(10_000))
        .expect("valid token limits")
        .with_request_byte_budget(nz(20_000), nz(8_000), nz(3_500))
        .expect("valid byte limits");
    let strategy = CompactingContextStrategy::new(
        limits,
        NonZeroU32::new(2).expect("attempts"),
        Arc::new(FixedSizer(1_000)),
    );
    let image_msg = |tag: &str, data_len: usize| Message::User {
        content: vec![
            ContentBlock::text(tag),
            ContentBlock::image("a".repeat(data_len), "image/jpeg"),
        ],
    };

    let entries = vec![
        (first, image_msg("img-1", 2_500)),
        (first, assistant_text("ok-1")),
        (second, image_msg("img-2", 2_500)),
        (second, assistant_text("ok-2")),
        (third, image_msg("img-3", 2_500)),
        (third, assistant_text("ok-3")),
        (active, Message::user_text("u there?")),
    ];
    let prep = strategy
        .prepare(context(active, entries.clone()))
        .expect("prepare image-heavy context");
    let ContextPreparation::Compact { plan, .. } = prep else {
        panic!("expected byte trigger to initiate compaction: {prep:?}");
    };
    let summary_encoded =
        serde_json::to_string(plan.summary_request()).expect("encode summary request");
    assert!(summary_encoded.contains("image_metadata"));
    assert!(!summary_encoded.contains(&"a".repeat(500)));

    // Retained tail (messages strictly after covered_through_sequence) fits the 3.5 KB tail byte budget.
    let tail_start = usize::try_from(plan.covered_through_sequence() + 1).expect("tail start");
    let tail_req = ModelRequest {
        system_prompt: "system".to_owned(),
        messages: entries[tail_start..]
            .iter()
            .map(|(_, msg)| msg.clone())
            .collect(),
        tools: Vec::new(),
    };
    assert!(
        request_visible_json_bytes(&tail_req).expect("tail bytes") <= 3_500,
        "retained tail must stay within tail_budget_bytes"
    );
}

#[test]
fn host_only_tool_details_do_not_trigger_byte_compaction() {
    let prior = OperationId::new();
    let active = OperationId::new();
    let limits = CompactionLimits::new(nz(400_000), 10_000, nz(80_000), nz(10_000))
        .expect("valid limits")
        .with_request_byte_budget(nz(20_000), nz(8_000), nz(3_500))
        .expect("valid byte limits");
    let strategy = CompactingContextStrategy::new(
        limits,
        NonZeroU32::new(2).expect("attempts"),
        Arc::new(FixedSizer(100)),
    );
    let entries = vec![
        (prior, Message::user_text("inspect")),
        (
            prior,
            Message::Assistant {
                content: vec![AssistantContent::tool_call(ToolCall {
                    id: "c1".to_owned(),
                    name: "read".to_owned(),
                    arguments: json!({}),
                    thought_signature: None,
                    namespace: None,
                })],
                stop_reason: StopReason::ToolUse,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
        ),
        (
            prior,
            Message::Tool {
                result: ToolResult {
                    call_id: "c1".to_owned(),
                    name: "read".to_owned(),
                    content: vec![ContentBlock::text("small")],
                    details: Some(json!({ "blob": "z".repeat(40_000) })),
                    is_error: false,
                    closing: None,
                },
            },
        ),
        (active, Message::user_text("next")),
    ];

    assert!(matches!(
        strategy
            .prepare(context(active, entries))
            .expect("prepare context"),
        ContextPreparation::Model { .. }
    ));
}

#[test]
fn uncompactable_request_over_byte_dispatch_limit_reports_payload_limit_exceeded() {
    let active = OperationId::new();
    let limits = CompactionLimits::new(nz(400_000), 10_000, nz(80_000), nz(10_000))
        .expect("valid limits")
        .with_request_byte_budget(nz(2_000), nz(1_000), nz(500))
        .expect("valid byte limits");
    let strategy = CompactingContextStrategy::new(
        limits,
        NonZeroU32::new(2).expect("attempts"),
        Arc::new(FixedSizer(100)),
    );
    let prep = strategy
        .prepare(context(
            active,
            vec![(active, Message::user_text("x".repeat(5_000)))],
        ))
        .expect("prepare oversized payload");
    assert!(matches!(
        prep,
        ContextPreparation::PayloadLimitExceeded {
            estimated_bytes,
            dispatch_limit_bytes: 2_000,
        } if estimated_bytes > 2_000
    ));
}

#[test]
fn uncompactable_request_between_byte_trigger_and_dispatch_limit_still_dispatches() {
    let active = OperationId::new();
    let limits = CompactionLimits::new(nz(400_000), 10_000, nz(80_000), nz(10_000))
        .expect("valid limits")
        .with_request_byte_budget(nz(4_000), nz(1_000), nz(500))
        .expect("valid byte limits");
    let strategy = CompactingContextStrategy::new(
        limits,
        NonZeroU32::new(2).expect("attempts"),
        Arc::new(FixedSizer(100)),
    );
    let prep = strategy
        .prepare(context(
            active,
            vec![(active, Message::user_text("x".repeat(2_000)))],
        ))
        .expect("prepare active request within dispatch limit");
    assert!(matches!(prep, ContextPreparation::Model { .. }));
}

#[test]
fn automatic_compaction_bytes_equal_to_dispatch_limit_allows_exact_limit() {
    let prior = OperationId::new();
    let active = OperationId::new();
    let entries = vec![
        (
            prior,
            Message::User {
                content: vec![
                    ContentBlock::text("prior"),
                    ContentBlock::image("a".repeat(2_000), "image/jpeg"),
                ],
            },
        ),
        (prior, assistant_text("answer")),
        (active, Message::user_text("next")),
    ];
    let exact_bytes = request_visible_json_bytes(&ModelRequest {
        system_prompt: "system".to_owned(),
        messages: entries.iter().map(|(_, msg)| msg.clone()).collect(),
        tools: Vec::new(),
    })
    .expect("exact byte count");
    let limits = CompactionLimits::new(nz(400_000), 10_000, nz(80_000), nz(10_000))
        .expect("valid limits")
        .with_request_byte_budget(nz(exact_bytes), nz(exact_bytes), nz(exact_bytes - 1))
        .expect("equal trigger and dispatch limits are permitted");
    let strategy = CompactingContextStrategy::new(
        limits,
        NonZeroU32::new(2).expect("attempts"),
        Arc::new(FixedSizer(100)),
    );
    assert!(matches!(
        strategy
            .prepare(context(active, entries))
            .expect("prepare exact dispatch byte limit"),
        ContextPreparation::Model { .. }
    ));
}

#[test]
fn compaction_required_and_explicit_compaction_enforce_byte_dispatch_limits() {
    let prior = OperationId::new();
    let active = OperationId::new();
    let limits = CompactionLimits::new(nz(400_000), 10_000, nz(80_000), nz(10_000))
        .expect("valid limits")
        .with_request_byte_budget(nz(2_000), nz(1_000), nz(500))
        .expect("valid byte limits");
    let strategy = CompactingContextStrategy::new(
        limits,
        NonZeroU32::new(2).expect("attempts"),
        Arc::new(FixedSizer(100)),
    );
    let compactable = ContextInput::new(
        active,
        vec![
            (ContextOrigin::new(prior, 0), Message::user_text("small")),
            (ContextOrigin::new(prior, 1), assistant_text("answer")),
            (ContextOrigin::new(active, 2), Message::user_text("next")),
        ],
        &HashMap::new(),
        None,
        "system",
        &[],
        true,
    );
    assert!(matches!(
        strategy
            .prepare(compactable)
            .expect("compaction_required prepares compact plan"),
        ContextPreparation::Compact { .. }
    ));

    let oversized_explicit = ContextInput::new(
        active,
        vec![
            (
                ContextOrigin::new(prior, 0),
                Message::user_text("x".repeat(5_000)),
            ),
            (ContextOrigin::new(prior, 1), assistant_text("answer")),
        ],
        &HashMap::new(),
        None,
        "system",
        &[],
        false,
    );
    assert!(matches!(
        strategy
            .prepare_explicit_compaction(&oversized_explicit)
            .expect("oversized explicit compaction fails"),
        crate::ExplicitCompactionPreparation::PayloadLimitExceeded {
            dispatch_limit_bytes: 2_000,
            ..
        }
    ));
}

fn image_byte_strategy() -> CompactingContextStrategy {
    let limits = CompactionLimits::new(nz(400_000), 10_000, nz(80_000), nz(10_000))
        .expect("valid token limits")
        .with_request_byte_budget(nz(20_000), nz(8_000), nz(3_500))
        .expect("valid byte limits");
    CompactingContextStrategy::new(
        limits,
        NonZeroU32::new(2).expect("attempts"),
        Arc::new(FixedSizer(1_000)),
    )
}

fn image_message(tag: &str, data_len: usize) -> Message {
    Message::User {
        content: vec![
            ContentBlock::text(tag),
            ContentBlock::image("a".repeat(data_len), "image/jpeg"),
        ],
    }
}

/// An image a tool just returned lands on a history over the byte trigger.
/// Optional compaction summarizes earlier completed operations so the active
/// unanswered tool image stays in the retained tail and reaches the model raw.
#[test]
fn an_unanswered_tool_image_is_not_summarized_away_by_optional_compaction() {
    let first = OperationId::new();
    let second = OperationId::new();
    let active = OperationId::new();
    let entries = vec![
        (first, image_message("img-1", 2_500)),
        (first, assistant_text("ok-1")),
        (second, image_message("img-2", 2_500)),
        (second, assistant_text("ok-2")),
        (active, Message::user_text("look at the screenshot")),
        (
            active,
            Message::Assistant {
                content: vec![AssistantContent::tool_call(ToolCall {
                    id: "c1".to_owned(),
                    name: "read".to_owned(),
                    arguments: json!({}),
                    thought_signature: None,
                    namespace: None,
                })],
                stop_reason: StopReason::ToolUse,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
        ),
        (
            active,
            Message::Tool {
                result: ToolResult {
                    call_id: "c1".to_owned(),
                    name: "read".to_owned(),
                    content: vec![ContentBlock::image("s".repeat(4_000), "image/jpeg")],
                    details: None,
                    is_error: false,
                    closing: None,
                },
            },
        ),
    ];
    let prep = image_byte_strategy()
        .prepare(context(active, entries))
        .expect("prepare context");
    let ContextPreparation::Compact { plan, .. } = prep else {
        panic!(
            "earlier turns must still compact while preserving the unanswered tool image: {prep:?}"
        );
    };
    assert_eq!(
        plan.covered_through_sequence(),
        3,
        "optional compaction must stop before the active unanswered tool image"
    );
}

/// When no earlier safe cut exists before an unanswered tool image, optional
/// compaction is skipped so the image reaches the model directly.
#[test]
fn an_unanswered_tool_image_without_earlier_cuts_dispatches_directly() {
    let active = OperationId::new();
    let entries = vec![
        (active, image_message("context", 4_500)),
        (
            active,
            Message::Assistant {
                content: vec![AssistantContent::tool_call(ToolCall {
                    id: "c1".to_owned(),
                    name: "read".to_owned(),
                    arguments: json!({}),
                    thought_signature: None,
                    namespace: None,
                })],
                stop_reason: StopReason::ToolUse,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
        ),
        (
            active,
            Message::Tool {
                result: ToolResult {
                    call_id: "c1".to_owned(),
                    name: "read".to_owned(),
                    content: vec![ContentBlock::image("s".repeat(4_000), "image/jpeg")],
                    details: None,
                    is_error: false,
                    closing: None,
                },
            },
        ),
    ];
    let prep = image_byte_strategy()
        .prepare(context(active, entries))
        .expect("prepare context");
    let ContextPreparation::Model { messages } = prep else {
        panic!("the unanswered image must reach the model directly: {prep:?}");
    };
    assert!(
        matches!(messages.last(), Some(Message::Tool { result }) if result.call_id == "c1"),
        "{messages:?}"
    );
}

/// A new message that is itself over the byte trigger leaves a request over
/// the trigger whatever is summarized, so compacting would only repeat at
/// every step; it is dispatched while it fits the dispatch limit.
#[test]
fn compaction_that_cannot_get_under_the_trigger_is_skipped() {
    let first = OperationId::new();
    let active = OperationId::new();
    let entries = vec![
        (first, image_message("img-1", 2_500)),
        (first, assistant_text("ok-1")),
        (active, image_message("huge", 9_000)),
    ];
    let prep = image_byte_strategy()
        .prepare(context(active, entries))
        .expect("prepare context");
    assert!(matches!(prep, ContextPreparation::Model { .. }), "{prep:?}");
}

/// Optional compaction must include `max_summary_tokens` when checking whether
/// the retained tail will stay under the automatic trigger; otherwise activating
/// the summary immediately re-crosses the trigger on the next turn.
#[test]
fn optional_compaction_skips_when_retained_tail_plus_max_summary_reaches_trigger() {
    struct PayloadTokenSizer;
    impl ContextSizer for PayloadTokenSizer {
        fn estimate_input_tokens(&self, request: &ModelRequest) -> u64 {
            if request.system_prompt != "system" {
                return 10;
            }
            request
                .messages
                .iter()
                .map(|msg| match msg {
                    Message::User { content } => content
                        .iter()
                        .map(|block| match block {
                            ContentBlock::Text { text } => text.len() as u64,
                            ContentBlock::Image { data, .. } => data.len() as u64,
                        })
                        .sum(),
                    Message::Assistant { .. } | Message::Tool { .. } => 5,
                })
                .sum()
        }
    }

    // dispatch = 80, auto_trigger = 50, target = 30, max_summary = 10.
    // Prior = 15 tokens; active = 42 tokens -> total = 57 (over trigger 50, under dispatch 80).
    // Retained tail = 42 (< 50 alone!), but 42 + max_summary(10) = 52 >= 50 -> skip optional compaction!
    let prior = OperationId::new();
    let active = OperationId::new();
    let strategy = strategy(Arc::new(PayloadTokenSizer));
    let prep = strategy
        .prepare(context(
            active,
            vec![
                (prior, Message::user_text("p".repeat(10))),
                (prior, assistant_text("ok")),
                (active, Message::user_text("a".repeat(42))),
            ],
        ))
        .expect("prepare context");
    assert!(
        matches!(prep, ContextPreparation::Model { .. }),
        "must skip optional compaction that would immediately re-cross trigger: {prep:?}"
    );
}

/// Host-only `ToolResult::details` must be stripped before token sizing in
/// `prepare` and explicit compaction so bulky details never trigger compaction.
#[test]
fn host_only_tool_details_do_not_trigger_token_compaction() {
    struct JsonByteTokenSizer;
    impl ContextSizer for JsonByteTokenSizer {
        fn estimate_input_tokens(&self, request: &ModelRequest) -> u64 {
            let bytes = serde_json::to_vec(request).map_or(0, |v| v.len() as u64);
            (bytes / 4).max(1)
        }
    }

    let prior = OperationId::new();
    let active = OperationId::new();
    let limits = CompactionLimits::new(nz(10_000), 1_000, nz(800), nz(200))
        .expect("limits")
        .with_automatic_compaction_input_tokens(nz(1_000))
        .expect("auto trigger");
    let strategy = CompactingContextStrategy::new(
        limits,
        NonZeroU32::new(2).expect("attempts"),
        Arc::new(JsonByteTokenSizer),
    );
    let entries = vec![
        (prior, Message::user_text("inspect")),
        (
            prior,
            Message::Assistant {
                content: vec![AssistantContent::tool_call(ToolCall {
                    id: "c1".to_owned(),
                    name: "read".to_owned(),
                    arguments: json!({}),
                    thought_signature: None,
                    namespace: None,
                })],
                stop_reason: StopReason::ToolUse,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
        ),
        (
            prior,
            Message::Tool {
                result: ToolResult {
                    call_id: "c1".to_owned(),
                    name: "read".to_owned(),
                    content: vec![ContentBlock::text("small")],
                    details: Some(json!({ "blob": "d".repeat(24_000) })),
                    is_error: false,
                    closing: None,
                },
            },
        ),
        (active, Message::user_text("next")),
    ];

    let prep = strategy
        .prepare(context(active, entries))
        .expect("prepare context");
    assert!(
        matches!(prep, ContextPreparation::Model { .. }),
        "host-only ToolResult::details must not trigger token compaction: {prep:?}"
    );
}

fn tool_call_msg(call_id: &str, preface: Option<&str>) -> Message {
    let mut content = Vec::new();
    if let Some(text) = preface {
        content.push(AssistantContent::text(text));
    }
    content.push(AssistantContent::tool_call(ToolCall {
        id: call_id.to_owned(),
        name: "read".to_owned(),
        arguments: json!({}),
        thought_signature: None,
        namespace: None,
    }));
    Message::Assistant {
        content,
        stop_reason: StopReason::ToolUse,
        usage: None,
        metadata: AssistantMetadata::default(),
    }
}

fn tool_image_msg(call_id: &str, fill: &str, len: usize) -> Message {
    Message::Tool {
        result: ToolResult {
            call_id: call_id.to_owned(),
            name: "read".to_owned(),
            content: vec![ContentBlock::image(fill.repeat(len), "image/jpeg")],
            details: None,
            is_error: false,
            closing: None,
        },
    }
}

/// In a multi-step active operation with an earlier answered tool group and a
/// trailing unanswered tool group, optional compaction cuts at the earlier
/// answered tool group (preserving the trailing unanswered result), while
/// required compaction may compact through the trailing group.
#[test]
fn optional_compaction_cuts_at_earlier_answered_tool_group_while_required_compacts_trailing() {
    let active = OperationId::new();
    let entries = vec![
        (active, Message::user_text("inspect two images")),
        (active, tool_call_msg("c0", None)),
        (active, tool_image_msg("c0", "a", 5_000)),
        (active, tool_call_msg("c1", Some("now reading second"))),
        (active, tool_image_msg("c1", "b", 4_000)),
    ];

    let optional = image_byte_strategy()
        .prepare(context(active, entries.clone()))
        .expect("optional prepare");
    let ContextPreparation::Compact { plan, .. } = optional else {
        panic!("expected optional compaction at earlier answered tool group: {optional:?}");
    };
    assert_eq!(
        plan.covered_through_sequence(),
        2,
        "optional compaction must cut at answered group c0 (seq 2), leaving unanswered c1 (seq 4)"
    );

    let required_input = ContextInput::new(
        active,
        entries
            .into_iter()
            .enumerate()
            .map(|(sequence, (operation, message))| {
                (
                    ContextOrigin::new(
                        operation,
                        u64::try_from(sequence).expect("sequence fits u64"),
                    ),
                    message,
                )
            })
            .collect(),
        &HashMap::new(),
        None,
        "system",
        &[],
        true,
    );
    let required = image_byte_strategy()
        .prepare(required_input)
        .expect("required prepare");
    let ContextPreparation::Compact { plan, .. } = required else {
        panic!("expected required compaction: {required:?}");
    };
    assert_eq!(
        plan.covered_through_sequence(),
        4,
        "required compaction may compact through trailing tool group when tail exceeds budget"
    );
}
