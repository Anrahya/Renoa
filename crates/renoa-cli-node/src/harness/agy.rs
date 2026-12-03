//! Antigravity CLI (`agy --output-format stream-json`) harness adapter.

use serde_json::Value;

use crate::{
    config::TargetConfig,
    harness::{
        HarnessEvent, TurnOutput, TurnRequest, emit_activity, push_bounded, valid_session_id,
    },
};

/// Builds the argument vector for one headless Antigravity CLI turn using
/// `stream-json` over stdin so prompts never appear in process arguments or
/// hit `ARG_MAX`.
#[must_use]
pub fn build_args(target: &TargetConfig, request: &TurnRequest) -> Vec<String> {
    let mut args = vec![
        "--input-format".to_owned(),
        "stream-json".to_owned(),
        "--output-format".to_owned(),
        "stream-json".to_owned(),
    ];
    if target.turbo {
        args.push("--dangerously-skip-permissions".to_owned());
    }
    if let Some(model) = &target.model {
        args.push("--model".to_owned());
        args.push(model.clone());
    }
    if let Some(conversation_id) = &request.session_id {
        args.push("--conversation".to_owned());
        args.push(conversation_id.clone());
    }
    args.extend(target.extra_args.iter().cloned());
    args
}

/// Encodes one `user` NDJSON turn line for `agy --input-format stream-json`.
#[must_use]
pub fn encode_stdin(prompt: &str) -> Vec<u8> {
    let mut line = serde_json::json!({
        "event": "user",
        "message": { "content": prompt },
    })
    .to_string();
    line.push('\n');
    line.into_bytes()
}

#[derive(Default)]
pub(crate) struct AgyParser {
    conversation_id: Option<String>,
    active_response_step: Option<u64>,
    streamed: String,
    saw_result: bool,
    result_response: Option<String>,
    result_status: Option<String>,
    result_error: Option<String>,
}

impl AgyParser {
    pub(crate) fn parse_line(&mut self, line: &str, sink: &mut Vec<HarnessEvent>) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        self.record_conversation_id(&value, sink);

        match value.get("event").and_then(Value::as_str) {
            Some("step_update") => self.handle_step_update(&value, sink),
            Some("result") => self.handle_result(&value, sink),
            _ => {}
        }
    }

    pub(crate) fn finish(
        self,
        exit_ok: bool,
        exit_desc: &str,
        stderr: &str,
    ) -> Result<TurnOutput, String> {
        let Self {
            conversation_id,
            streamed,
            saw_result,
            result_response,
            result_status,
            result_error,
            ..
        } = self;
        let has_error = result_error
            .as_deref()
            .is_some_and(|e| !e.trim().is_empty());
        let failed_status = result_status
            .as_deref()
            .is_some_and(|status| !status.eq_ignore_ascii_case("SUCCESS"));
        if failed_status || has_error {
            let status = result_status.as_deref().unwrap_or("ERROR");
            let detail = result_error
                .filter(|text| !text.trim().is_empty())
                .or_else(|| (!stderr.is_empty()).then(|| stderr.to_owned()))
                .unwrap_or_else(|| format!("Antigravity CLI ended with status {status}"));
            return Err(detail);
        }
        if !exit_ok {
            let detail = if stderr.is_empty() {
                format!("Antigravity CLI failed ({exit_desc})")
            } else {
                format!("Antigravity CLI failed ({exit_desc}): {stderr}")
            };
            return Err(detail);
        }
        let text = result_response
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(streamed);
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() && !saw_result {
            let detail = if stderr.is_empty() {
                "Antigravity CLI exited without producing a reply".to_owned()
            } else {
                format!("Antigravity CLI exited without producing a reply: {stderr}")
            };
            return Err(detail);
        }
        Ok(TurnOutput {
            text: trimmed,
            session_id: conversation_id,
        })
    }
}

impl AgyParser {
    fn record_conversation_id(&mut self, value: &Value, sink: &mut Vec<HarnessEvent>) {
        let raw = value
            .get("conversation_id")
            .and_then(Value::as_str)
            .or_else(|| {
                value
                    .get("step_update")
                    .and_then(|step| step.get("conversation_id"))
                    .and_then(Value::as_str)
            })
            .or_else(|| {
                value
                    .get("result")
                    .and_then(|res| res.get("conversation_id"))
                    .and_then(Value::as_str)
            });
        if let Some(raw_cid) = raw
            && let Some(cid) = valid_session_id(raw_cid)
            && self.conversation_id.as_deref() != Some(cid.as_str())
        {
            self.conversation_id = Some(cid.clone());
            sink.push(HarnessEvent::SessionId(cid));
        }
    }

    fn handle_step_update(&mut self, envelope: &Value, sink: &mut Vec<HarnessEvent>) {
        let Some(step) = envelope.get("step_update") else {
            return;
        };
        let step_type = step.get("step_type").and_then(Value::as_str).unwrap_or("");
        if step_type == "agent_response" {
            let step_idx = step.get("step_index").and_then(Value::as_u64);
            if let Some(idx) = step_idx
                && self.active_response_step.is_some_and(|prev| prev != idx)
                && !self.streamed.is_empty()
            {
                self.streamed.clear();
                sink.push(HarnessEvent::TextReset);
            }
            if step_idx.is_some() {
                self.active_response_step = step_idx;
            }
            if let Some(delta) = step.get("text_delta").and_then(Value::as_str)
                && !delta.is_empty()
            {
                push_bounded(&mut self.streamed, delta);
                sink.push(HarnessEvent::TextDelta(delta.to_owned()));
            }
            return;
        }
        if step_type != "user_input" && step.get("state").and_then(Value::as_str) == Some("ACTIVE")
        {
            let label = step
                .get("tool_name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .unwrap_or(step_type);
            if !label.is_empty() {
                emit_activity(sink, &format!("Using {label}…"));
            }
        }
    }

    fn handle_result(&mut self, envelope: &Value, sink: &mut Vec<HarnessEvent>) {
        let Some(result) = envelope.get("result") else {
            return;
        };
        self.saw_result = true;
        self.record_conversation_id(envelope, sink);
        if let Some(status) = result.get("status").and_then(Value::as_str) {
            self.result_status = Some(status.to_owned());
        }
        if let Some(response) = result.get("response").and_then(Value::as_str) {
            self.result_response = Some(response.to_owned());
        }
        if let Some(error) = result.get("error").and_then(Value::as_str) {
            self.result_error = Some(error.to_owned());
        }
    }
}
