//! Tool-call work traces, live streaming drafts, and automation-run chip parsing
//! for [`super::Transcript`].

use renoa_protocol::{CommandId, normalize_activity};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Maximum work steps retained on a single turn so snapshots remain bounded.
pub(crate) const MAX_TRACE_STEPS: usize = 32;

const MAX_TITLE_CHARS: usize = 72;

/// The surface name a node uses for Host-scheduled automation and follow-up runs.
pub(crate) const AUTOMATIONS_SURFACE: &str = "automations";

/// What kind of step happened inside an agent turn's work trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkStepKind {
    Tool {
        name: String,
        #[serde(default)]
        failed: bool,
    },
    /// Legacy intermediate assistant text emitted before subsequent tool calls in the same turn.
    /// Kept in-flight so a reply-before-last-tool is restored if no later reply arrives,
    /// and omitted from the visible trace drawer once the final answer lands.
    Note,
    /// Explicit model progress note (`note: true`), always rendered plain text and never
    /// promoted into a Markdown reply bubble.
    ProgressNote,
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
    pub const fn is_failed(&self) -> bool {
        matches!(self.kind, WorkStepKind::Tool { failed: true, .. })
    }

    pub const fn is_running(&self) -> bool {
        matches!(self.kind, WorkStepKind::Tool { .. }) && self.finished_at_ms.is_none()
    }

    pub const fn is_tool(&self) -> bool {
        matches!(self.kind, WorkStepKind::Tool { .. })
    }

    pub const fn is_note(&self) -> bool {
        matches!(self.kind, WorkStepKind::Note | WorkStepKind::ProgressNote)
    }

    /// Key used to resolve the step's Lucide icon and tint (prefers the readable
    /// label so unwrapped `tool_execute` calls like `"Browse · exa search"` get
    /// their exact service icon).
    pub fn icon_key(&self) -> &str {
        match &self.kind {
            WorkStepKind::Tool { name, .. } if name == "tool_execute" => &self.label,
            WorkStepKind::Tool { name, .. } => name,
            WorkStepKind::Note | WorkStepKind::ProgressNote => "sparkle",
        }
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

/// Deduplicated `(icon_key, failed)` entries (up to 4) for the overlapping
/// Liquid Glass medallions in the visual provenance strip.
pub fn unique_tool_medallions(steps: &[WorkStep]) -> Vec<(String, bool)> {
    let mut seen: Vec<(String, String, bool)> = Vec::new();
    for step in steps.iter().filter(|s| s.is_tool()) {
        let group = step
            .label
            .split(" · ")
            .next()
            .unwrap_or(&step.label)
            .to_ascii_lowercase();
        if let Some(existing) = seen.iter_mut().find(|(g, _, _)| *g == group) {
            existing.2 |= step.is_failed();
        } else if seen.len() < 4 {
            seen.push((group, step.icon_key().to_owned(), step.is_failed()));
        }
    }
    seen.into_iter()
        .map(|(_, key, failed)| (key, failed))
        .collect()
}

/// Human-readable one-line summary for the non-expanding visual provenance strip.
pub fn trace_summary_label(steps: &[WorkStep]) -> String {
    let tools: Vec<&WorkStep> = steps.iter().filter(|s| s.is_tool()).collect();
    if tools.is_empty() {
        return String::new();
    }
    let failed_count = tools.iter().filter(|s| s.is_failed()).count();
    let total_ms = total_duration_ms(&tools);

    let head = if tools.len() == 1 {
        tools[0].label.clone()
    } else {
        let mut names: Vec<String> = Vec::new();
        for step in &tools {
            let group = step
                .label
                .split(" · ")
                .next()
                .unwrap_or(&step.label)
                .trim()
                .to_owned();
            if !names.iter().any(|n| n.eq_ignore_ascii_case(&group)) {
                names.push(group);
            }
        }
        match names.as_slice() {
            [only] => format!("{only} · {} steps", tools.len()),
            [a, b] => format!("{a} · {b}"),
            [a, b, rest @ ..] => format!("{a} · {b} +{}", rest.len()),
            [] => format!("{} steps", tools.len()),
        }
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

/// Produces a concise human label for a tool call, unwrapping `tool_execute`
/// references (`mcp:<conn>:<hash>:<tool>`, `host:<plugin>:<ver>:<tool>`) so
/// internal hashes and raw arguments never appear in the personal-assistant UI.
pub fn label_for_tool(name: &str, args: &Value, activity: Option<&str>) -> String {
    if let Some(clean) = activity.and_then(normalize_activity) {
        return clean;
    }
    if name == "tool_execute"
        && let Some(reference) = args.get("reference").and_then(Value::as_str)
        && let Some(parsed) = humanize_plugin_reference(reference)
    {
        return parsed;
    }
    humanize_tool_name(name)
}

fn humanize_plugin_reference(reference: &str) -> Option<String> {
    let parts: Vec<&str> = reference.split(':').collect();
    match parts.as_slice() {
        ["mcp", conn, _hash, tool, ..] if !conn.is_empty() && !tool.is_empty() => {
            Some(format!("{} · {}", title_words(conn), plain_words(tool)))
        }
        ["mcp", conn, tool] if !conn.is_empty() && !tool.is_empty() => {
            Some(format!("{} · {}", title_words(conn), plain_words(tool)))
        }
        ["host", plugin, _ver, tool, ..] if !tool.is_empty() => {
            let known = humanize_tool_name(tool);
            if known != title_words(tool) {
                Some(known)
            } else {
                let short_plugin = plugin.strip_prefix("renoa.").unwrap_or(plugin);
                Some(format!(
                    "{} · {}",
                    title_words(short_plugin),
                    plain_words(tool)
                ))
            }
        }
        _ => None,
    }
}

/// Converts a raw tool identifier into a concise, readable action label.
pub fn humanize_tool_name(name: &str) -> String {
    match name {
        "bash" | "shell" | "run_command" => "Ran command".to_owned(),
        "read_file" => "Read file".to_owned(),
        "edit_file" => "Edited file".to_owned(),
        "write_file" => "Wrote file".to_owned(),
        "grep" => "Searched files".to_owned(),
        "find" => "Listed files".to_owned(),
        "memory_recall" => "Checked memory".to_owned(),
        "memory_note" => "Saved memory".to_owned(),
        "memory_zoom" => "Reviewed memory".to_owned(),
        "memory_nudge" => "Updated memory".to_owned(),
        "plugin_search" => "Checked apps".to_owned(),
        "plugin_manage" => "Configured app".to_owned(),
        "tool_execute" => "Used app".to_owned(),
        "code_mode" => "Ran script".to_owned(),
        "follow_up" => "Scheduled follow-up".to_owned(),
        "ask_owner" => "Asked you".to_owned(),
        "notify_owner" => "Sent notice".to_owned(),
        "set_today" => "Updated today".to_owned(),
        "share_file" => "Shared file".to_owned(),
        "stop_sharing" => "Stopped sharing".to_owned(),
        "agent_documents" => "Updated notes".to_owned(),
        "library" => "Updated library".to_owned(),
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

fn total_duration_ms(steps: &[&WorkStep]) -> Option<i64> {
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
