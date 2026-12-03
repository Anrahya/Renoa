//! Claude Code CLI (`claude --print --output-format stream-json`) harness adapter.

use serde_json::Value;

use crate::{
    config::TargetConfig,
    harness::{
        HarnessEvent, TurnOutput, TurnRequest, emit_activity, push_bounded, valid_session_id,
    },
};

/// Builds the argument vector for one headless Claude Code turn. The prompt
/// itself travels on stdin so it never appears in process arguments or hits
/// `ARG_MAX`.
#[must_use]
pub fn build_args(target: &TargetConfig, request: &TurnRequest) -> Vec<String> {
    let mut args = vec![
        "--print".to_owned(),
        "--output-format".to_owned(),
        "stream-json".to_owned(),
        "--verbose".to_owned(),
        "--include-partial-messages".to_owned(),
    ];
    if target.turbo {
        args.push("--dangerously-skip-permissions".to_owned());
    }
    if let Some(model) = &target.model {
        args.push("--model".to_owned());
        args.push(model.clone());
    }
    if let Some(session_id) = &request.session_id {
        args.push("--resume".to_owned());
        args.push(session_id.clone());
    }
    args.extend(target.extra_args.iter().cloned());
    args
}

/// Encodes the prompt written to Claude Code's stdin.
#[must_use]
pub fn encode_stdin(prompt: &str) -> Vec<u8> {
    prompt.as_bytes().to_vec()
}

#[derive(Default)]
pub(crate) struct ClaudeParser {
    session_id: Option<String>,
    streamed: String,
    emitted_text: bool,
    last_assistant: Option<String>,
    saw_result: bool,
    result_text: Option<String>,
    result_is_error: bool,
    result_errors: Vec<String>,
}

impl ClaudeParser {
    pub(crate) fn parse_line(&mut self, line: &str, sink: &mut Vec<HarnessEvent>) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if let Some(raw_sid) = value.get("session_id").and_then(Value::as_str)
            && let Some(sid) = valid_session_id(raw_sid)
            && self.session_id.as_deref() != Some(sid.as_str())
        {
            self.session_id = Some(sid.clone());
            sink.push(HarnessEvent::SessionId(sid));
        }

        match value.get("type").and_then(Value::as_str) {
            Some("stream_event") => self.handle_stream_event(&value, sink),
            Some("assistant") => {
                if let Some(text) = extract_assistant_text(&value) {
                    self.last_assistant = Some(text);
                }
            }
            Some("result") => {
                self.saw_result = true;
                self.result_is_error = value
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(result) = value.get("result").and_then(Value::as_str) {
                    self.result_text = Some(result.to_owned());
                }
                if let Some(errors) = value.get("errors").and_then(Value::as_array) {
                    for err in errors {
                        if let Some(text) = err.as_str()
                            && !text.trim().is_empty()
                        {
                            self.result_errors.push(text.trim().to_owned());
                        }
                    }
                }
            }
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
            session_id,
            streamed,
            last_assistant,
            saw_result,
            result_text,
            result_is_error,
            result_errors,
            ..
        } = self;
        let error_summary = result_text
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| (!result_errors.is_empty()).then(|| result_errors.join("; ")));

        if result_is_error {
            let detail = error_summary
                .or_else(|| (!stderr.is_empty()).then(|| stderr.to_owned()))
                .unwrap_or_else(|| format!("Claude Code reported an error ({exit_desc})"));
            return Err(detail);
        }
        if !exit_ok {
            let detail = if !stderr.is_empty() {
                format!("Claude Code failed ({exit_desc}): {stderr}")
            } else if let Some(msg) = error_summary {
                format!("Claude Code failed ({exit_desc}): {msg}")
            } else {
                format!("Claude Code failed ({exit_desc})")
            };
            return Err(detail);
        }
        let text = result_text
            .filter(|t| !t.trim().is_empty())
            .or_else(|| last_assistant.filter(|t| !t.trim().is_empty()))
            .unwrap_or(streamed);
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() && !saw_result {
            let detail = if stderr.is_empty() {
                "Claude Code exited without producing a reply".to_owned()
            } else {
                format!("Claude Code exited without producing a reply: {stderr}")
            };
            return Err(detail);
        }
        Ok(TurnOutput {
            text: trimmed,
            session_id,
        })
    }
}

impl ClaudeParser {
    fn handle_stream_event(&mut self, envelope: &Value, sink: &mut Vec<HarnessEvent>) {
        let Some(event) = envelope.get("event") else {
            return;
        };
        match event.get("type").and_then(Value::as_str) {
            Some("message_start") if self.emitted_text => {
                self.streamed.clear();
                self.emitted_text = false;
                sink.push(HarnessEvent::TextReset);
            }
            Some("content_block_delta") => {
                let Some(delta) = event.get("delta") else {
                    return;
                };
                if delta.get("type").and_then(Value::as_str) == Some("text_delta")
                    && let Some(text) = delta.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    push_bounded(&mut self.streamed, text);
                    self.emitted_text = true;
                    sink.push(HarnessEvent::TextDelta(text.to_owned()));
                }
            }
            Some("content_block_start") => {
                let Some(block) = event.get("content_block") else {
                    return;
                };
                if block.get("type").and_then(Value::as_str) == Some("tool_use")
                    && let Some(name) = block.get("name").and_then(Value::as_str)
                {
                    emit_activity(sink, &format!("Using {name}…"));
                }
            }
            _ => {}
        }
    }
}

fn extract_assistant_text(envelope: &Value) -> Option<String> {
    let content = envelope.get("message")?.get("content")?.as_array()?;
    let mut joined = String::new();
    for block in content {
        if block.get("type").and_then(Value::as_str) == Some("text")
            && let Some(text) = block.get("text").and_then(Value::as_str)
        {
            joined.push_str(text);
        }
    }
    (!joined.is_empty()).then_some(joined)
}
