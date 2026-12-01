//! How a finished receipted heartbeat turn renders in later model requests and
//! summarizes itself for the automation run output.
//!
//! A pure no-op heartbeat (finished cleanly with no owner-facing or state
//! updates) produces [`QUIET_RECEIPT`], which [`ReceiptProjector::project`]
//! drops so quiet ticks never bloat the main conversation's context window.

use renoa_agent::{AssistantContent, ContentBlock, Message};

use super::super::{ASK_DETAIL_KIND, NOTIFY_DETAIL_KIND, TODAY_DETAIL_KIND};
use super::prompt::HEADER;
use crate::plugins::host::memory::{NUDGE_DETAIL_KIND, note_pass::NOTE_DETAIL_KIND};

/// Sentinel receipt for a pure no-op heartbeat; stripped from projected
/// history by `ReceiptProjector::project`.
pub(crate) const QUIET_RECEIPT: &str =
    "<heartbeat>\nBackground heartbeat: nothing needed attention.\n</heartbeat>";

/// Whether `messages` belong to a receipted heartbeat turn.
pub(crate) fn is_heartbeat(messages: &[Message]) -> bool {
    matches!(
        messages.first(),
        Some(Message::User { content })
            if content.iter().any(|block| matches!(block, ContentBlock::Text { text } if text.starts_with(HEADER)))
    )
}

/// Whether `message` is a pure no-op heartbeat receipt safe to drop from
/// projected context.
pub(crate) fn is_quiet_receipt(message: &Message) -> bool {
    matches!(
        message,
        Message::User { content }
            if content.len() == 1
                && matches!(&content[0], ContentBlock::Text { text } if text == QUIET_RECEIPT)
    )
}

/// One-line summary of what the heartbeat turn actually did (or `None` for a
/// clean no-op).
pub(crate) fn actions(messages: &[Message]) -> (bool, Vec<String>) {
    let finished = matches!(
        messages.last(),
        Some(Message::Assistant { content, .. })
            if !content.iter().any(|block| matches!(block, AssistantContent::ToolCall { .. }))
    );
    let mut done = Vec::new();
    for message in messages {
        let Message::Tool { result } = message else {
            continue;
        };
        if result.is_error {
            continue;
        }
        let Some(details) = result.details.as_ref() else {
            if result.name == super::super::site::MANAGE {
                done.push("updated site".to_owned());
            } else if result.name == super::super::app::MANAGE {
                done.push("updated live app".to_owned());
            }
            continue;
        };
        match details.get("kind").and_then(serde_json::Value::as_str) {
            Some(TODAY_DETAIL_KIND) => {
                if let Some(sentence) = details.get("sentence").and_then(serde_json::Value::as_str)
                {
                    done.push(format!("set today to \"{sentence}\""));
                }
            }
            Some(NOTIFY_DETAIL_KIND) => {
                if let Some(text) = details.get("text").and_then(serde_json::Value::as_str) {
                    done.push(format!("notified owner: \"{text}\""));
                }
            }
            Some(ASK_DETAIL_KIND) => {
                if let Some(text) = details.get("text").and_then(serde_json::Value::as_str) {
                    done.push(format!("asked owner: \"{text}\""));
                }
            }
            Some(NOTE_DETAIL_KIND) => {
                if let Some(id) = details.get("id").and_then(serde_json::Value::as_u64) {
                    done.push(format!("noted #{id}"));
                }
            }
            Some(NUDGE_DETAIL_KIND) => {
                if let Some(id) = details.get("id").and_then(serde_json::Value::as_str) {
                    done.push(format!("handled nudge {id}"));
                }
            }
            None => {
                if let Some(path) = details.get("path").and_then(serde_json::Value::as_str)
                    && details.get("share_id").is_some()
                {
                    done.push(format!("shared {path}"));
                }
            }
            Some(_) => {}
        }
    }
    (finished, done)
}

/// Renders the receipt stored in place of a finished heartbeat turn.
pub(crate) fn render(messages: &[Message]) -> String {
    let (finished, done) = actions(messages);
    if finished && done.is_empty() {
        return QUIET_RECEIPT.to_owned();
    }
    let summary = match (finished, done.is_empty()) {
        (true, false) => done.join("; "),
        (false, true) => "stopped early".to_owned(),
        (false, false) => format!("stopped early; {}", done.join("; ")),
        (true, true) => unreachable!(),
    };
    format!(
        "<heartbeat>\nBackground heartbeat (not a message from the person): {summary}. Do not reply to it.\n</heartbeat>"
    )
}

/// Human-readable run output recorded in `host_automation_runs`.
pub(super) fn run_summary(messages: &[Message]) -> String {
    let (_, done) = actions(messages);
    if done.is_empty() {
        "All quiet; nothing needed attention.".to_owned()
    } else {
        done.join("; ")
    }
}

#[cfg(test)]
mod tests {
    use renoa_agent::{AssistantContent, Message, StopReason, ToolResult};
    use renoa_agent_loop::ContextProjector as _;
    use serde_json::json;

    use super::{
        ASK_DETAIL_KIND, HEADER, NOTIFY_DETAIL_KIND, NUDGE_DETAIL_KIND, QUIET_RECEIPT,
        TODAY_DETAIL_KIND, is_heartbeat, is_quiet_receipt, render,
    };
    use crate::plugins::host::memory::note_pass::ReceiptProjector;

    fn assistant_stop(text: &str) -> Message {
        Message::Assistant {
            content: vec![AssistantContent::text(text)],
            stop_reason: StopReason::Stop,
            usage: None,
            metadata: renoa_agent::AssistantMetadata::default(),
        }
    }

    fn tool_ok(name: &str, details: serde_json::Value) -> Message {
        Message::Tool {
            result: ToolResult {
                call_id: "c1".to_owned(),
                name: name.to_owned(),
                content: vec![],
                details: Some(details),
                is_error: false,
                closing: None,
            },
        }
    }

    #[test]
    fn quiet_heartbeat_receipt_is_stripped_while_active_receipt_is_kept() {
        let quiet_turn = vec![
            Message::user_text(format!("{HEADER}: check in.")),
            assistant_stop(""),
        ];
        assert!(is_heartbeat(&quiet_turn));
        let quiet_text = render(&quiet_turn);
        assert_eq!(quiet_text, QUIET_RECEIPT);
        let quiet_msg = Message::user_text(quiet_text);
        assert!(is_quiet_receipt(&quiet_msg));

        let active_turn = vec![
            Message::user_text(format!("{HEADER}: check in.")),
            tool_ok(
                "set_today",
                json!({"kind": TODAY_DETAIL_KIND, "sentence": "Demo day."}),
            ),
            tool_ok(
                "notify_owner",
                json!({"kind": NOTIFY_DETAIL_KIND, "text": "Gmail MCP verified."}),
            ),
            tool_ok(
                "ask_owner",
                json!({"kind": ASK_DETAIL_KIND, "text": "Ship now?"}),
            ),
            tool_ok(
                "memory_nudge",
                json!({"kind": NUDGE_DETAIL_KIND, "id": "illume-demo"}),
            ),
            tool_ok("share_file", json!({"path": "report.md", "share_id": "s1"})),
            assistant_stop(""),
        ];
        let active_text = render(&active_turn);
        assert!(active_text.contains("set today to \"Demo day.\""));
        assert!(active_text.contains("notified owner: \"Gmail MCP verified.\""));
        assert!(active_text.contains("asked owner: \"Ship now?\""));
        assert!(active_text.contains("handled nudge illume-demo"));
        assert!(active_text.contains("shared report.md"));

        let active_msg = Message::user_text(active_text);
        let projector = ReceiptProjector::new(None);
        let projected = projector
            .project(vec![
                Message::user_text("hi"),
                assistant_stop("hey"),
                quiet_msg,
                active_msg.clone(),
            ])
            .expect("project");
        assert_eq!(projected.len(), 3, "no-op quiet heartbeat is stripped");
        assert_eq!(projected[2], active_msg);
    }
}
