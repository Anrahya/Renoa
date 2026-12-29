use std::collections::HashSet;

use renoa_agent::{
    AgentEvent, AssistantContent, AssistantMetadata, Message, ModelResponse, StopReason, ToolCall,
};
use renoa_protocol::ExecutionEventKind;
use serde_json::json;

use renoa_protocol::{MAX_PROGRESS_NOTE_BYTES, normalize_progress_note};

use super::{project_history, project_tool_result, project_tool_start};
use crate::live::completion_events;

#[test]
fn a_tool_image_is_named_but_its_data_is_not_recorded() {
    let ExecutionEventKind::ToolFinished { output, .. } =
        project_tool_result(renoa_agent::ToolResult {
            call_id: "c1".to_owned(),
            name: "read_file".to_owned(),
            content: vec![
                renoa_agent::ContentBlock::text("frame.jpg is an image, shown here."),
                renoa_agent::ContentBlock::Image {
                    data: "QUJD".repeat(1000),
                    mime_type: "image/jpeg".to_owned(),
                },
            ],
            details: None,
            is_error: false,
            closing: None,
        })
        .expect("project tool result")
    else {
        panic!("a tool result projects as tool_finished");
    };
    assert!(!output.contains("QUJD"), "{output}");
    assert!(output.contains("frame.jpg is an image"));
    assert!(output.contains("an image (image/jpeg) is not recorded here"));
}

#[test]
fn project_history_only_extracts_and_strips_synthetic_activity() {
    let messages = [Message::Assistant {
        content: vec![
            AssistantContent::tool_call(ToolCall {
                id: "c1".to_owned(),
                name: "read_file".to_owned(),
                arguments: json!({ "path": "Cargo.toml", "activity": "Reading manifest" }),
                thought_signature: None,
                namespace: None,
            }),
            AssistantContent::tool_call(ToolCall {
                id: "c2".to_owned(),
                name: "log_workout".to_owned(),
                arguments: json!({ "activity": "Morning run" }),
                thought_signature: None,
                namespace: None,
            }),
        ],
        stop_reason: StopReason::ToolUse,
        usage: None,
        metadata: AssistantMetadata::default(),
    }];

    let synthetic = HashSet::from(["read_file".to_owned()]);
    let events = project_history(messages, &synthetic).expect("project history");
    assert_eq!(
        events,
        vec![
            ExecutionEventKind::ToolStarted {
                call_id: "c1".to_owned(),
                name: "read_file".to_owned(),
                activity: Some("Reading manifest".to_owned()),
                arguments: json!({ "path": "Cargo.toml" }),
            },
            ExecutionEventKind::ToolStarted {
                call_id: "c2".to_owned(),
                name: "log_workout".to_owned(),
                activity: None,
                arguments: json!({ "activity": "Morning run" }),
            },
        ]
    );
}

fn note_tool_turn(first_reply: &str, final_reply: &str) -> Vec<Message> {
    vec![
        Message::Assistant {
            content: vec![
                AssistantContent::text(first_reply),
                AssistantContent::tool_call(ToolCall {
                    id: "c-note".to_owned(),
                    name: "memory_note".to_owned(),
                    arguments: json!({ "text": "Cart parked" }),
                    thought_signature: None,
                    namespace: None,
                }),
            ],
            stop_reason: StopReason::ToolUse,
            usage: None,
            metadata: AssistantMetadata::default(),
        },
        Message::Tool {
            result: renoa_agent::ToolResult {
                call_id: "c-note".to_owned(),
                name: "memory_note".to_owned(),
                content: vec![renoa_agent::ContentBlock::text("{\"id\":165}")],
                details: None,
                is_error: false,
                closing: None,
            },
        },
        Message::Assistant {
            content: vec![AssistantContent::text(final_reply)],
            stop_reason: StopReason::Stop,
            usage: None,
            metadata: AssistantMetadata::default(),
        },
    ]
}

fn replies(events: &[ExecutionEventKind]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            ExecutionEventKind::AssistantMessage { text, note: false } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn progress_notes(events: &[ExecutionEventKind]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            ExecutionEventKind::AssistantMessage { text, note: true } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn final_reply_repeating_a_progress_note_is_recorded_untruncated() {
    let first = "Done for tonight. Cart's parked at **5 items, ₹3,336**, nothing bought, it'll all be there tomorrow. Remaining list: light soy, dark soy, sesame oil, black vinegar, cornstarch, white pepper.\n\nGood haul for 3 AM. Go sleep, the noodles aren't going anywhere.";
    let formatting_dup = "Done for tonight. Cart's parked at 5 items, ₹3,336, nothing bought, it'll all be there tomorrow. Remaining list: light soy, dark soy, sesame oil, black vinegar, cornstarch, white pepper. Good haul for 3 AM. Go sleep, the noodles aren't going anywhere.";
    let expected_note = normalize_progress_note(first).expect("note");
    assert!(expected_note.len() <= MAX_PROGRESS_NOTE_BYTES);
    assert!(
        expected_note.len() < first.len(),
        "the long note is bounded"
    );

    for repeated in [first, formatting_dup] {
        let events =
            project_history(note_tool_turn(first, repeated), &HashSet::new()).expect("project");
        assert_eq!(progress_notes(&events), vec![expected_note.as_str()]);
        assert_eq!(
            replies(&events),
            vec![repeated],
            "a final reply is never dropped just because it repeats a progress note"
        );
        assert_eq!(
            replies(&events)[0].len(),
            repeated.len(),
            "kept untruncated"
        );
    }
}

#[test]
fn negation_correction_and_error_recovery_replies_are_never_suppressed() {
    let initial = "I have saved your preference for the dark roast coffee in memory.";
    let negated = "I have not saved your preference for the dark roast coffee in memory.";
    let events =
        project_history(note_tool_turn(initial, negated), &HashSet::new()).expect("project");
    assert_eq!(progress_notes(&events), vec![initial]);
    assert_eq!(replies(&events), vec![negated]);

    let mut errored = note_tool_turn(initial, initial);
    if let Message::Tool { result } = &mut errored[1] {
        result.is_error = true;
    }
    let errored_events = project_history(errored, &HashSet::new()).expect("project");
    assert_eq!(progress_notes(&errored_events), vec![initial]);
    assert_eq!(replies(&errored_events), vec![initial]);
}

#[test]
fn multi_block_tool_reply_repeated_in_final_answer_is_kept_in_order() {
    let messages = vec![
        Message::Assistant {
            content: vec![
                AssistantContent::text("The cart is ready."),
                AssistantContent::text("Nothing was purchased."),
                AssistantContent::tool_call(ToolCall {
                    id: "c-note".to_owned(),
                    name: "memory_note".to_owned(),
                    arguments: json!({ "text": "Cart parked" }),
                    thought_signature: None,
                    namespace: None,
                }),
            ],
            stop_reason: StopReason::ToolUse,
            usage: None,
            metadata: AssistantMetadata::default(),
        },
        Message::Tool {
            result: renoa_agent::ToolResult {
                call_id: "c-note".to_owned(),
                name: "memory_note".to_owned(),
                content: vec![renoa_agent::ContentBlock::text("{\"id\":165}")],
                details: None,
                is_error: false,
                closing: None,
            },
        },
        Message::Assistant {
            content: vec![
                AssistantContent::text("The cart is ready."),
                AssistantContent::text("Nothing was purchased."),
            ],
            stop_reason: StopReason::Stop,
            usage: None,
            metadata: AssistantMetadata::default(),
        },
    ];
    let events = project_history(messages, &HashSet::new()).expect("project");
    assert_eq!(
        progress_notes(&events),
        vec!["The cart is ready.", "Nothing was purchased."]
    );
    assert_eq!(
        replies(&events),
        vec!["The cart is ready.", "Nothing was purchased."]
    );
}

#[test]
fn distinct_intermediate_and_final_replies_both_survive() {
    let events = project_history(
        note_tool_turn(
            "Fair, let me widen it and check a few other seasoning options first.",
            "Three genuinely different styles, all clear your bar: Maggi, Knorr, and Lee Kum Kee.",
        ),
        &HashSet::new(),
    )
    .expect("project");
    assert_eq!(
        progress_notes(&events),
        vec!["Fair, let me widen it and check a few other seasoning options first."]
    );
    assert_eq!(
        replies(&events),
        vec![
            "Three genuinely different styles, all clear your bar: Maggi, Knorr, and Lee Kum Kee."
        ]
    );
}

#[test]
fn identical_reply_after_intervening_user_steer_is_kept() {
    let mut messages = note_tool_turn("Done.", "Done.");
    messages.insert(
        2,
        Message::User {
            content: vec![renoa_agent::ContentBlock::text("Confirm?")],
        },
    );
    let events = project_history(messages, &HashSet::new()).expect("project");
    assert_eq!(progress_notes(&events), vec!["Done."]);
    assert_eq!(replies(&events), vec!["Done."]);
}

#[test]
fn short_or_few_word_distinct_replies_and_same_message_blocks_are_not_suppressed() {
    let short = project_history(
        note_tool_turn("Item A added to cart.", "Item B added to cart."),
        &HashSet::new(),
    )
    .expect("project");
    assert_eq!(progress_notes(&short), vec!["Item A added to cart."]);
    assert_eq!(replies(&short), vec!["Item B added to cart."]);

    let same_msg = project_history(
        [Message::Assistant {
            content: vec![
                AssistantContent::text("Repeated block"),
                AssistantContent::text("Repeated block"),
            ],
            stop_reason: StopReason::Stop,
            usage: None,
            metadata: AssistantMetadata::default(),
        }],
        &HashSet::new(),
    )
    .expect("project");
    assert_eq!(replies(&same_msg), vec!["Repeated block", "Repeated block"]);
}

#[test]
fn progress_notes_are_bounded_and_normalized_before_tools_while_replies_stay_unchanged() {
    let raw = format!(
        "  Checking\n\n{}\u{200B}  ",
        "é".repeat(MAX_PROGRESS_NOTE_BYTES)
    );
    let final_reply = "  Final\n\nreply with **markdown**  ";
    let messages = [
        Message::Assistant {
            content: vec![
                AssistantContent::text(&raw),
                AssistantContent::text("  \n\t "),
                AssistantContent::tool_call(ToolCall {
                    id: "c1".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: json!({ "path": "Cargo.toml" }),
                    thought_signature: None,
                    namespace: None,
                }),
            ],
            stop_reason: StopReason::ToolUse,
            usage: None,
            metadata: AssistantMetadata::default(),
        },
        Message::Assistant {
            content: vec![AssistantContent::text(final_reply)],
            stop_reason: StopReason::Stop,
            usage: None,
            metadata: AssistantMetadata::default(),
        },
    ];
    let events = project_history(messages, &HashSet::new()).expect("project");
    let note = normalize_progress_note(&raw).expect("note");
    assert!(note.len() <= MAX_PROGRESS_NOTE_BYTES);
    assert_eq!(
        events,
        vec![
            ExecutionEventKind::AssistantMessage {
                text: note,
                note: true,
            },
            ExecutionEventKind::ToolStarted {
                call_id: "c1".to_owned(),
                name: "read_file".to_owned(),
                arguments: json!({ "path": "Cargo.toml" }),
                activity: None,
            },
            ExecutionEventKind::AssistantMessage {
                text: final_reply.to_owned(),
                note: false,
            },
        ]
    );
}
#[test]
fn projected_progress_note_and_final_reply_match_the_live_completion_rule() {
    let raw = "  Checking\n\nthe \u{200B}config  ";
    let content = vec![
        AssistantContent::text(raw),
        AssistantContent::tool_call(ToolCall {
            id: "c1".to_owned(),
            name: "read_file".to_owned(),
            arguments: json!({ "path": "Cargo.toml" }),
            thought_signature: None,
            namespace: None,
        }),
    ];
    let live = completion_events(&AgentEvent::ModelRequestEnd {
        invocation_id: "invocation".to_owned(),
        response: ModelResponse {
            content: content.clone(),
            stop_reason: StopReason::ToolUse,
            usage: None,
            metadata: AssistantMetadata::default(),
        },
    });
    let projected = project_history(
        [Message::Assistant {
            content,
            stop_reason: StopReason::ToolUse,
            usage: None,
            metadata: AssistantMetadata::default(),
        }],
        &HashSet::new(),
    )
    .expect("project");
    assert_eq!(live, projected[..live.len()]);
    assert_eq!(
        live,
        vec![ExecutionEventKind::AssistantMessage {
            text: normalize_progress_note(raw).expect("note"),
            note: true,
        }]
    );

    let final_text = "  Final\n\nreply  ";
    let final_content = vec![AssistantContent::text(final_text)];
    assert!(
        completion_events(&AgentEvent::ModelRequestEnd {
            invocation_id: "invocation".to_owned(),
            response: ModelResponse {
                content: final_content.clone(),
                stop_reason: StopReason::Stop,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
        })
        .is_empty()
    );
    assert_eq!(
        project_history(
            [Message::Assistant {
                content: final_content,
                stop_reason: StopReason::Stop,
                usage: None,
                metadata: AssistantMetadata::default(),
            }],
            &HashSet::new(),
        )
        .expect("project"),
        vec![ExecutionEventKind::AssistantMessage {
            text: final_text.to_owned(),
            note: false,
        }]
    );
}
fn live_turn_events(content: &[AssistantContent]) -> Vec<ExecutionEventKind> {
    let mut events = completion_events(&AgentEvent::ModelRequestEnd {
        invocation_id: "invocation".to_owned(),
        response: ModelResponse {
            content: content.to_vec(),
            stop_reason: StopReason::ToolUse,
            usage: None,
            metadata: AssistantMetadata::default(),
        },
    });
    for block in content {
        if let AssistantContent::ToolCall { call } = block {
            events.push(project_tool_start(call, false));
        }
    }
    events
}

#[test]
fn projection_matches_live_order_for_tool_first_and_interleaved_text() {
    let call = |id: &str| -> AssistantContent {
        AssistantContent::tool_call(ToolCall {
            id: id.to_owned(),
            name: "read_file".to_owned(),
            arguments: json!({ "path": "Cargo.toml" }),
            thought_signature: None,
            namespace: None,
        })
    };
    let cases = [
        vec![call("c1"), AssistantContent::text("Trailing note.")],
        vec![
            AssistantContent::text("First note."),
            call("c1"),
            AssistantContent::text("Second note."),
        ],
    ];
    for content in cases {
        let projected = project_history(
            [Message::Assistant {
                content: content.clone(),
                stop_reason: StopReason::ToolUse,
                usage: None,
                metadata: AssistantMetadata::default(),
            }],
            &HashSet::new(),
        )
        .expect("project");
        assert_eq!(projected, live_turn_events(&content));
        assert!(matches!(
            projected.first(),
            Some(ExecutionEventKind::AssistantMessage { note: true, .. })
        ));
        assert!(matches!(
            projected.last(),
            Some(ExecutionEventKind::ToolStarted { .. })
        ));
    }
}
