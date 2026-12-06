//! Fenced-block splitter for agent replies.
//!
//! Splits Markdown replies around ```` ```renoa-visual ````, ```` ```diagram ````,
//! and ```` ```mermaid ```` fences so prose and native GPU visuals flow together
//! inside one chat row, falling back cleanly to ordinary Markdown on invalid input.

pub(crate) use super::spec::{
    BarChartSpec, CandlestickChartSpec, ControlsSpec, DiagramSpec, MetricItem, MetricsSpec,
    PieChartSpec, RadarChartSpec, SankeyChartSpec, SeriesChartSpec, Tone, VisualSpec,
};

/// A piece of an agent reply: normal Markdown prose, a parsed native visual,
/// or an in-progress fenced visual still streaming in.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Segment {
    Markdown(String),
    Visual(VisualBlock),
    Streaming { label: &'static str },
}

/// One validated visual spec paired with its original source for copy/fallback.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VisualBlock {
    pub(crate) spec: VisualSpec,
    pub(crate) source: String,
}

/// Fast check before scanning a reply line-by-line.
pub(crate) fn may_contain_visual(text: &str) -> bool {
    text.contains("```") || text.contains("~~~")
}

/// Splits an agent reply into alternating Markdown and validated native visual segments.
pub(crate) fn split_reply(text: &str, streaming: bool) -> Vec<Segment> {
    if !may_contain_visual(text) {
        return vec![Segment::Markdown(text.to_owned())];
    }

    let mut segments: Vec<Segment> = Vec::new();
    let mut md_buf = String::new();
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut idx = 0;

    while idx < lines.len() {
        let line = lines[idx];
        if let Some((fence_ch, fence_len, kind)) = parse_visual_fence_open(line) {
            let start = idx;
            idx += 1;
            let mut body = String::new();
            let mut closed = false;
            while idx < lines.len() {
                if is_fence_close(lines[idx], fence_ch, fence_len, false) {
                    closed = true;
                    idx += 1;
                    break;
                }
                body.push_str(lines[idx]);
                idx += 1;
            }

            if !closed {
                if streaming {
                    flush_markdown(&mut segments, &mut md_buf);
                    segments.push(Segment::Streaming {
                        label: kind.streaming_label(),
                    });
                } else {
                    for raw in &lines[start..idx] {
                        md_buf.push_str(raw);
                    }
                }
                continue;
            }

            match parse_visual_body(kind, &body) {
                Some(block) => {
                    flush_markdown(&mut segments, &mut md_buf);
                    segments.push(Segment::Visual(block));
                }
                None => {
                    for raw in &lines[start..idx] {
                        md_buf.push_str(raw);
                    }
                }
            }
            continue;
        }

        // Skip over non-visual fenced code blocks verbatim (including inside list items)
        // so inner triple backticks inside a ```markdown example are never misparsed.
        if let Some((fence_ch, fence_len, list_indent)) = parse_any_fence_open(line) {
            md_buf.push_str(line);
            idx += 1;
            while idx < lines.len() {
                let next = lines[idx];
                let closing = is_fence_close(next, fence_ch, fence_len, list_indent.is_some());
                if !closing
                    && let Some(min_indent) = list_indent
                    && !next.trim().is_empty()
                    && leading_indent(next) < min_indent
                {
                    break;
                }
                md_buf.push_str(next);
                idx += 1;
                if closing {
                    break;
                }
            }
            continue;
        }

        md_buf.push_str(line);
        idx += 1;
    }

    flush_markdown(&mut segments, &mut md_buf);
    if segments.is_empty() {
        segments.push(Segment::Markdown(String::new()));
    }
    segments
}

#[derive(Clone, Copy)]
enum FenceKind {
    Json,
    Diagram,
}

impl FenceKind {
    const fn streaming_label(self) -> &'static str {
        match self {
            Self::Json => "Rendering visual…",
            Self::Diagram => "Drawing diagram…",
        }
    }
}

fn parse_visual_body(kind: FenceKind, body: &str) -> Option<VisualBlock> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    let spec = match kind {
        FenceKind::Json => serde_json::from_str::<VisualSpec>(trimmed).ok()?,
        FenceKind::Diagram => VisualSpec::Diagram(DiagramSpec {
            title: None,
            source: trimmed.to_owned(),
        }),
    };
    spec.is_valid().then(|| VisualBlock {
        spec,
        source: trimmed.to_owned(),
    })
}

fn parse_visual_fence_open(line: &str) -> Option<(char, usize, FenceKind)> {
    let (ch, len, info) = split_fence_open(line)?;
    let lang = info.split_whitespace().next()?.to_ascii_lowercase();
    let kind = match lang.as_str() {
        "renoa-visual" | "visual" => FenceKind::Json,
        "diagram" | "mermaid" | "pele" => FenceKind::Diagram,
        _ => return None,
    };
    Some((ch, len, kind))
}

fn parse_any_fence_open(line: &str) -> Option<(char, usize, Option<usize>)> {
    if let Some((ch, len, _)) = split_fence_open(line) {
        return Some((ch, len, None));
    }
    let (content_indent, stripped) = strip_list_marker(line)?;
    let (ch, len, _) = split_fence_open(stripped)?;
    Some((ch, len, Some(content_indent)))
}

fn leading_indent(line: &str) -> usize {
    let mut cols = 0;
    for b in line.bytes() {
        match b {
            b' ' => cols += 1,
            b'\t' => cols += 4 - (cols % 4),
            _ => break,
        }
    }
    cols
}

fn strip_list_marker(line: &str) -> Option<(usize, &str)> {
    let lead_bytes = line.bytes().take_while(|&b| b == b' ').count();
    let trimmed = &line[lead_bytes..];
    for prefix in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return Some((lead_bytes + prefix.len(), rest));
        }
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        let rest = trimmed[digits..]
            .strip_prefix(". ")
            .or_else(|| trimmed[digits..].strip_prefix(") "))?;
        return Some((lead_bytes + digits + 2, rest));
    }
    None
}

fn split_fence_open(line: &str) -> Option<(char, usize, &str)> {
    let trimmed_end = line.trim_end_matches(['\r', '\n']);
    let leading_spaces = trimmed_end.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let rest = &trimmed_end[leading_spaces..];
    let ch = rest.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let len = rest.chars().take_while(|&c| c == ch).count();
    if len < 3 {
        return None;
    }
    let info = rest[len..].trim();
    if ch == '`' && info.contains('`') {
        return None;
    }
    Some((ch, len, info))
}

fn is_fence_close(line: &str, ch: char, min_len: usize, allow_indent: bool) -> bool {
    let trimmed_end = line.trim_end_matches(['\r', '\n']);
    let leading_spaces = trimmed_end.bytes().take_while(|&b| b == b' ').count();
    if !allow_indent && leading_spaces > 3 {
        return false;
    }
    let rest = &trimmed_end[leading_spaces..];
    let len = rest.chars().take_while(|&c| c == ch).count();
    len >= min_len && rest[len..].trim().is_empty()
}

fn flush_markdown(segments: &mut Vec<Segment>, buf: &mut String) {
    let trimmed = buf.trim_matches(['\r', '\n']);
    if !trimmed.trim().is_empty() {
        segments.push(Segment::Markdown(trimmed.to_owned()));
    }
    buf.clear();
}
