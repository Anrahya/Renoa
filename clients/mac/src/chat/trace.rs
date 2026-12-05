//! Tool-call / interim-note work traces, live streaming drafts, and
//! automation-run chip parsing for [`super::Transcript`].

use renoa_protocol::CommandId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Maximum work steps retained on a single turn so snapshots remain bounded.
pub(crate) const MAX_TRACE_STEPS: usize = 32;

const MAX_SUMMARY_CHARS: usize = 140;
const MAX_OUTPUT_CHARS: usize = 360;
const MAX_TITLE_CHARS: usize = 72;

/// The surface name a node uses for Host-scheduled automation and follow-up runs.
pub(crate) const AUTOMATIONS_SURFACE: &str = "automations";

/// What kind of step happened inside an agent turn's work trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkStepKind {
    Tool {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        #[serde(default)]
        failed: bool,
    },
    /// Intermediate assistant text emitted before subsequent tool calls in the same turn.
    Note,
}

/// One chronological step inside an agent turn's collapsible work trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkStep {
    pub label: String,
    pub kind: WorkStepKind,
    pub started_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<i64>,
}

impl WorkStep {
    pub fn duration_ms(&self) -> Option<i64> {
        self.finished_at_ms
            .map(|end| (end - self.started_at_ms).max(0))
    }

    pub const fn is_failed(&self) -> bool {
        matches!(self.kind, WorkStepKind::Tool { failed: true, .. })
    }

    pub const fn is_running(&self) -> bool {
        matches!(self.kind, WorkStepKind::Tool { .. }) && self.finished_at_ms.is_none()
    }
}

/// Ephemeral live text streaming into the open turn before its `AssistantMessage` commits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveDraft {
    pub(crate) command_id: CommandId,
    pub(crate) index: usize,
    pub(crate) text: String,
    pub(crate) next_sequence: u64,
}

/// Human-readable one-line summary for a collapsed work trace pill.
pub fn trace_summary_label(steps: &[WorkStep]) -> String {
    let tool_count = steps
        .iter()
        .filter(|step| matches!(step.kind, WorkStepKind::Tool { .. }))
        .count();
    let failed_count = steps.iter().filter(|step| step.is_failed()).count();
    let total_ms = total_duration_ms(steps);

    let head = if steps.len() == 1 && tool_count == 1 {
        steps[0].label.clone()
    } else if tool_count > 0 {
        let noun = if tool_count == 1 { "tool" } else { "tools" };
        format!("Used {tool_count} {noun}")
    } else {
        let noun = if steps.len() == 1 { "step" } else { "steps" };
        format!("{} {noun}", steps.len())
    };

    let mut out = head;
    if let Some(ms) = total_ms
        && ms > 0
    {
        out.push_str(" · ");
        out.push_str(&format_duration(ms));
    }
    if failed_count > 0 {
        out.push_str(&format!(" · {failed_count} failed"));
    }
    out
}

/// Formats an elapsed duration compactly (`420ms`, `2.4s`, `1m 12s`).
pub fn format_duration(ms: i64) -> String {
    let ms = ms.max(0);
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        let tenths = (ms + 50) / 100;
        let secs = tenths / 10;
        let rem = tenths % 10;
        if rem == 0 {
            format!("{secs}s")
        } else {
            format!("{secs}.{rem}s")
        }
    } else {
        let total_secs = ms / 1_000;
        let mins = total_secs / 60;
        let secs = total_secs % 60;
        if secs == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {secs}s")
        }
    }
}

/// Converts a raw tool identifier into a concise, readable action label.
pub fn humanize_tool_name(name: &str) -> String {
    match name {
        "bash" | "shell" | "run_command" => "Ran shell".to_owned(),
        "read_file" => "Read file".to_owned(),
        "edit_file" => "Edited file".to_owned(),
        "write_file" => "Wrote file".to_owned(),
        "grep" => "Searched files".to_owned(),
        "find" => "Listed files".to_owned(),
        "memory_recall" => "Checked memory".to_owned(),
        "memory_note" => "Saved memory".to_owned(),
        "memory_zoom" => "Reviewed memory".to_owned(),
        "memory_nudge" => "Updated memory".to_owned(),
        "plugin_search" => "Searched apps".to_owned(),
        "plugin_manage" => "Configured app".to_owned(),
        "tool_execute" => "Ran app tool".to_owned(),
        "code_mode" => "Ran script".to_owned(),
        "follow_up" => "Scheduled follow-up".to_owned(),
        "ask_owner" => "Asked you".to_owned(),
        "notify_owner" => "Sent notice".to_owned(),
        "set_today" => "Updated today".to_owned(),
        "share_file" => "Shared file".to_owned(),
        "stop_sharing" => "Stopped sharing".to_owned(),
        "agent_documents" => "Updated agent notes".to_owned(),
        other => {
            if let Some(rest) = other.strip_prefix("mcp__")
                && let Some((server, tool)) = rest.split_once("__")
            {
                return format!("{} · {}", title_words(server), plain_words(tool));
            }
            if let Some((ns, tool)) = other.split_once('.') {
                return format!("{} · {}", title_words(ns), plain_words(tool));
            }
            title_words(other)
        }
    }
}

/// Extracts a concise single-line preview from a tool call's JSON arguments.
pub fn summarize_tool_args(name: &str, args: &Value) -> Option<String> {
    let obj = args.as_object()?;
    let preferred: &[&str] = match name {
        "bash" | "shell" | "run_command" => &["command", "cmd", "script"],
        "read_file" | "edit_file" | "write_file" | "share_file" => &["path", "file", "filename"],
        "grep" | "find" => &["pattern", "query", "path"],
        "follow_up" => &["note", "prompt"],
        "ask_owner" | "notify_owner" => &["question", "body", "message"],
        "tool_execute" => &["tool", "name", "connection"],
        "code_mode" => &["code", "script"],
        _ => &[
            "query", "q", "url", "path", "command", "tool", "name", "title", "note", "message",
            "text", "symbol", "id",
        ],
    };
    for key in preferred {
        if let Some(val) = obj.get(*key).and_then(Value::as_str)
            && let Some(clean) = compact_line(val, MAX_SUMMARY_CHARS)
        {
            return Some(clean);
        }
    }
    obj.iter().find_map(|(_, val)| {
        val.as_str()
            .and_then(|s| compact_line(s, MAX_SUMMARY_CHARS))
    })
}

/// Cleans and truncates a tool output string for bounded preview storage.
pub fn truncate_output(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut chars = 0usize;
    let mut truncated = false;
    for line in trimmed.lines() {
        let line = line.trim_end();
        if !out.is_empty() {
            if chars + 1 > MAX_OUTPUT_CHARS {
                truncated = true;
                break;
            }
            out.push('\n');
            chars += 1;
        }
        for ch in line.chars() {
            if ch.is_control() && ch != '\t' {
                continue;
            }
            if chars >= MAX_OUTPUT_CHARS {
                truncated = true;
                break;
            }
            out.push(ch);
            chars += 1;
        }
        if truncated {
            break;
        }
    }
    if truncated {
        out.push('…');
    }
    (!out.trim().is_empty()).then_some(out)
}

/// Splits an automation/follow-up submission (`(Scheduled run "Name", …)\n\n…`)
/// into a compact chip label and its expandable detail body.
pub fn parse_automation_submission(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    let (header, body) = match trimmed.split_once("\n\n") {
        Some((head, rest)) if head.starts_with('(') && head.ends_with(')') => {
            (Some(&head[1..head.len() - 1]), rest.trim())
        }
        _ => (None, trimmed),
    };
    let title = header
        .and_then(extract_quoted_run_name)
        .and_then(|name| compact_line(name, MAX_TITLE_CHARS))
        .map(|name| format!("Scheduled · {name}"))
        .unwrap_or_else(|| {
            compact_line(body, MAX_TITLE_CHARS)
                .map(|line| format!("Scheduled · {line}"))
                .unwrap_or_else(|| "Scheduled run".to_owned())
        });
    (title, body.to_owned())
}

fn extract_quoted_run_name(header: &str) -> Option<&str> {
    let rest = header
        .strip_prefix("Scheduled run \"")
        .or_else(|| header.strip_prefix("Requested run of \""))?;
    let (name, _) = rest.split_once('"')?;
    let name = name.trim();
    (!name.is_empty()).then_some(name)
}

fn total_duration_ms(steps: &[WorkStep]) -> Option<i64> {
    let start = steps.iter().map(|s| s.started_at_ms).min()?;
    let end = steps.iter().filter_map(|s| s.finished_at_ms).max()?;
    Some((end - start).max(0))
}

fn compact_line(raw: &str, max_chars: usize) -> Option<String> {
    let first = raw.lines().find(|line| !line.trim().is_empty())?.trim();
    let mut out = String::new();
    let mut count = 0usize;
    let mut prev_space = false;
    for ch in first.chars() {
        if ch.is_control() {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                if count + 1 > max_chars {
                    out.push('…');
                    return Some(out);
                }
                out.push(' ');
                count += 1;
            }
            prev_space = true;
            continue;
        }
        prev_space = false;
        if count >= max_chars {
            out.push('…');
            return Some(out);
        }
        out.push(ch);
        count += 1;
    }
    (!out.is_empty()).then_some(out)
}

fn title_words(raw: &str) -> String {
    let words: Vec<String> = raw
        .split(['_', '-', '.'])
        .filter(|w| !w.is_empty() && !w.eq_ignore_ascii_case("mcp"))
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        })
        .collect();
    if words.is_empty() {
        raw.to_owned()
    } else {
        words.join(" ")
    }
}

fn plain_words(raw: &str) -> String {
    raw.split(['_', '-'])
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
