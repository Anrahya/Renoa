use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ExecutionEventId, ExecutionId};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionEvent {
    pub event_id: ExecutionEventId,
    pub execution_id: ExecutionId,
    pub sequence: u64,
    pub recorded_at_ms: i64,
    pub kind: ExecutionEventKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExecutionEventKind {
    ExecutionStarted,
    TurnStarted,
    AssistantMessage {
        text: String,
        /// Whether this text is a short progress note written alongside tool
        /// calls rather than the turn's final reply. Absent on the wire when
        /// `false`, so replies stay wire-identical to the original protocol.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        note: bool,
    },
    ToolStarted {
        call_id: String,
        name: String,
        arguments: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        activity: Option<String>,
    },
    ToolFinished {
        call_id: String,
        output: String,
        is_error: bool,
    },
    ExecutionTerminated {
        terminal: ExecutionTerminal,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ExecutionTerminal {
    Completed,
    Failed { error: String },
    Cancelled { reason: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_omit_note_while_notes_carry_it_and_legacy_json_decodes_as_reply() {
        let reply = ExecutionEventKind::AssistantMessage {
            text: "Done.".to_owned(),
            note: false,
        };
        let json = serde_json::to_value(&reply).expect("serialize reply");
        assert_eq!(
            json,
            serde_json::json!({ "type": "assistant_message", "text": "Done." }),
            "a reply stays wire-identical to the original protocol"
        );

        let note = ExecutionEventKind::AssistantMessage {
            text: "Checking the config.".to_owned(),
            note: true,
        };
        let json = serde_json::to_value(&note).expect("serialize note");
        assert_eq!(
            json,
            serde_json::json!({
                "type": "assistant_message",
                "text": "Checking the config.",
                "note": true
            }),
            "a progress note carries the note flag"
        );

        let legacy: ExecutionEventKind = serde_json::from_value(serde_json::json!({
            "type": "assistant_message",
            "text": "Done."
        }))
        .expect("decode legacy reply");
        assert_eq!(legacy, reply);

        let decoded: ExecutionEventKind = serde_json::from_value(json).expect("decode note");
        assert_eq!(decoded, note);
    }
}
