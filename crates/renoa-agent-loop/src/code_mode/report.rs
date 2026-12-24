use renoa_agent::{ContentBlock, ToolCall, ToolResult};
use renoa_kernel::LoopError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{CodeRun, MAX_CODE_RESULT_BYTES, model_result};

pub(crate) const MAX_RECORDED_SUMMARY_CHARS: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RecordedCallStatus {
    Ok,
    Error,
    OutcomeUnknown,
}

/// Compact audit entry for one nested plugin call that already settled or
/// reached an unknown outcome inside a Code Mode run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordedCodeCall {
    pub(crate) wave: u32,
    pub(crate) call_id: u32,
    pub(crate) reference: String,
    pub(crate) status: RecordedCallStatus,
    pub(crate) summary: String,
    pub(crate) may_have_changed_state: bool,
}

pub(crate) fn summarize_tool_result(result: &ToolResult) -> String {
    let mut out = String::new();
    let mut char_count = 0_usize;
    let mut images = 0_usize;
    for block in &result.content {
        match block {
            ContentBlock::Text { text: part } => {
                if fold_summary_words(part, &mut out, &mut char_count) {
                    return out;
                }
            }
            ContentBlock::Image { .. } => {
                images = images.saturating_add(1);
            }
        }
    }
    if !out.is_empty() {
        return out;
    }
    if images > 0 {
        return format!("[{images} image(s)]");
    }
    "(empty)".to_owned()
}

pub(crate) fn truncate_summary(text: &str) -> String {
    let mut out = String::new();
    let mut char_count = 0_usize;
    if fold_summary_words(text, &mut out, &mut char_count) {
        return out;
    }
    if out.is_empty() {
        "(empty)".to_owned()
    } else {
        out
    }
}

/// Folds whitespace-separated words into `out` without copying more than
/// `MAX_RECORDED_SUMMARY_CHARS` characters. Returns `true` if truncated.
fn fold_summary_words(text: &str, out: &mut String, char_count: &mut usize) -> bool {
    for word in text.split_whitespace() {
        if !out.is_empty() {
            if *char_count >= MAX_RECORDED_SUMMARY_CHARS {
                out.pop();
                out.push('…');
                return true;
            }
            out.push(' ');
            *char_count += 1;
        }
        for ch in word.chars() {
            if *char_count >= MAX_RECORDED_SUMMARY_CHARS {
                out.pop();
                out.push('…');
                return true;
            }
            out.push(ch);
            *char_count += 1;
        }
    }
    false
}

pub(crate) fn unknown_call_error(reference: &str) -> String {
    format!(
        "Plugin call `{reference}` ended with an unknown outcome (it may or may not have run, so it was not replayed). Check the target system or list existing state before retrying or repeating it."
    )
}

pub(crate) fn unknown_call_summary() -> String {
    "outcome unknown: call may or may not have run (not replayed)".to_owned()
}

pub(crate) fn failure_model_result(
    call: &ToolCall,
    error: Value,
    run: &CodeRun,
) -> Result<ToolResult, LoopError> {
    let payload = failure_payload(error, &run.calls_log)?;
    model_result(call, &payload, true)
}

pub(crate) fn failure_text(message: &str, run: &CodeRun) -> Result<String, LoopError> {
    if run.calls_log.is_empty() {
        return Ok(message.to_owned());
    }
    let payload = failure_payload(Value::String(message.to_owned()), &run.calls_log)?;
    serde_json::to_string(&payload)
        .map_err(|error| LoopError::new(format!("Code Mode failure encoding failed: {error}")))
}

/// Builds the outer `code_mode` payload when a closing nested call stops the
/// run. Keeps full wave results when they fit within [`MAX_CODE_RESULT_BYTES`],
/// falling back to bounded `completed_calls` so unknown-outcome warnings and
/// prior waves are never silently dropped.
pub(crate) fn stopped_payload(
    results: &Value,
    calls_log: &[RecordedCodeCall],
) -> Result<Value, LoopError> {
    let stopped_reason = "a call ended the turn";
    let with_results = json!({"stopped": stopped_reason, "results": results});
    if encoded_len(&with_results)? <= MAX_CODE_RESULT_BYTES {
        return Ok(with_results);
    }
    if calls_log.is_empty() {
        return Ok(json!({"stopped": stopped_reason}));
    }
    let with_summaries = json!({
        "stopped": stopped_reason,
        "completed_calls": completed_calls_views(calls_log, SummaryDetail::WithSummaries),
    });
    if encoded_len(&with_summaries)? <= MAX_CODE_RESULT_BYTES {
        return Ok(with_summaries);
    }
    let compact = json!({
        "stopped": stopped_reason,
        "completed_calls": completed_calls_views(calls_log, SummaryDetail::Compact),
    });
    if encoded_len(&compact)? <= MAX_CODE_RESULT_BYTES {
        return Ok(compact);
    }
    Ok(json!({
        "stopped": stopped_reason,
        "completed_calls_count": calls_log.len(),
        "may_have_changed_state": calls_log.iter().any(|entry| entry.may_have_changed_state),
    }))
}

fn failure_payload(error: Value, calls_log: &[RecordedCodeCall]) -> Result<Value, LoopError> {
    if calls_log.is_empty() {
        if encoded_len(&error)? <= MAX_CODE_RESULT_BYTES {
            return Ok(error);
        }
        let error_text = error
            .as_str()
            .map_or_else(|| error.to_string(), str::to_owned);
        return Ok(json!({"error": truncate_chars(&error_text, 1024)}));
    }
    let error_value = match error {
        Value::Object(mut map) if map.len() == 1 => match map.remove("error") {
            Some(inner) => inner,
            None => Value::Object(map),
        },
        other => other,
    };
    let full = build_failure_object(&error_value, calls_log, SummaryDetail::WithSummaries);
    if encoded_len(&full)? <= MAX_CODE_RESULT_BYTES {
        return Ok(full);
    }
    let compact = build_failure_object(&error_value, calls_log, SummaryDetail::Compact);
    if encoded_len(&compact)? <= MAX_CODE_RESULT_BYTES {
        return Ok(compact);
    }
    let error_text = error_value
        .as_str()
        .map_or_else(|| error_value.to_string(), str::to_owned);
    let short_error = Value::String(truncate_chars(&error_text, 1024));
    let minimal = build_failure_object(&short_error, calls_log, SummaryDetail::Compact);
    if encoded_len(&minimal)? <= MAX_CODE_RESULT_BYTES {
        return Ok(minimal);
    }
    Ok(json!({
        "error": short_error,
        "completed_calls_count": calls_log.len(),
        "may_have_changed_state": calls_log.iter().any(|entry| entry.may_have_changed_state),
    }))
}

#[derive(Clone, Copy)]
enum SummaryDetail {
    WithSummaries,
    Compact,
}

#[derive(Serialize)]
struct RecordedCallView<'a> {
    wave: u32,
    call_id: u32,
    tool: &'a str,
    status: RecordedCallStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<&'a str>,
    may_have_changed_state: bool,
}

fn build_failure_object(
    error_value: &Value,
    calls_log: &[RecordedCodeCall],
    detail: SummaryDetail,
) -> Value {
    json!({
        "error": error_value,
        "completed_calls": completed_calls_views(calls_log, detail),
    })
}

fn completed_calls_views(
    calls_log: &[RecordedCodeCall],
    detail: SummaryDetail,
) -> Vec<RecordedCallView<'_>> {
    calls_log
        .iter()
        .map(|entry| RecordedCallView {
            wave: entry.wave,
            call_id: entry.call_id,
            tool: &entry.reference,
            status: entry.status,
            summary: match detail {
                SummaryDetail::WithSummaries => Some(entry.summary.as_str()),
                SummaryDetail::Compact => None,
            },
            may_have_changed_state: entry.may_have_changed_state,
        })
        .collect()
}

fn encoded_len(value: &Value) -> Result<usize, LoopError> {
    serde_json::to_vec(value)
        .map(|bytes| bytes.len())
        .map_err(|error| LoopError::new(format!("Code Mode failure encoding failed: {error}")))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::new();
    let limit = max_chars - 1;
    let mut chars = text.chars();
    for _ in 0..limit {
        let Some(ch) = chars.next() else {
            return out;
        };
        out.push(ch);
    }
    match chars.next() {
        None => out,
        Some(last) if chars.next().is_none() => {
            out.push(last);
            out
        }
        Some(_) => {
            out.push('…');
            out
        }
    }
}
