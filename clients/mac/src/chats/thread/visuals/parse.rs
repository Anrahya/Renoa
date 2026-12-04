//! Typed inline visual schema and fenced-block splitter for agent replies.
//!
//! Splits Markdown replies around ```` ```renoa-visual ````, ```` ```diagram ````,
//! and ```` ```mermaid ```` fences so prose and native GPU visuals flow together
//! inside one chat row, falling back cleanly to ordinary Markdown on invalid input.

use std::collections::{HashMap, VecDeque};

use serde::Deserialize;

const MAX_METRICS: usize = 8;
const MAX_SERIES: usize = 6;
const MAX_POINTS: usize = 128;
const MAX_FLOWS: usize = 48;
const MAX_ACTIONS: usize = 8;
const MAX_SPARK_POINTS: usize = 64;
const MAX_DIAGRAM_BYTES: usize = 32 * 1024;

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

/// Curated Renoa pigment accents — models pick semantic tones, never raw CSS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Tone {
    Clay,
    Cobalt,
    Ochre,
    Sage,
}

/// Closed catalog of native inline visuals rendered inside chat rows.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum VisualSpec {
    Metrics(MetricsSpec),
    Area(SeriesChartSpec),
    Line(SeriesChartSpec),
    Bar(BarChartSpec),
    Pie(PieChartSpec),
    Radar(RadarChartSpec),
    Sankey(SankeyChartSpec),
    Diagram(DiagramSpec),
    Controls(ControlsSpec),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct MetricsSpec {
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) subtitle: Option<String>,
    pub(crate) items: Vec<MetricItem>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct MetricItem {
    pub(crate) label: String,
    pub(crate) value: String,
    #[serde(default)]
    pub(crate) delta: Option<String>,
    #[serde(default)]
    pub(crate) note: Option<String>,
    #[serde(default)]
    pub(crate) tone: Option<Tone>,
    #[serde(default)]
    pub(crate) spark: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct SeriesChartSpec {
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) subtitle: Option<String>,
    pub(crate) x: Vec<String>,
    pub(crate) series: Vec<SeriesSpec>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct SeriesSpec {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) color: Option<Tone>,
    pub(crate) values: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct BarChartSpec {
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) subtitle: Option<String>,
    #[serde(default)]
    pub(crate) items: Vec<LabeledDatum>,
    #[serde(default)]
    pub(crate) x: Vec<String>,
    #[serde(default)]
    pub(crate) series: Vec<SeriesSpec>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct PieChartSpec {
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) subtitle: Option<String>,
    pub(crate) items: Vec<LabeledDatum>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct LabeledDatum {
    pub(crate) label: String,
    pub(crate) value: f64,
    #[serde(default)]
    pub(crate) color: Option<Tone>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct RadarChartSpec {
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) subtitle: Option<String>,
    pub(crate) axes: Vec<String>,
    pub(crate) series: Vec<SeriesSpec>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct SankeyChartSpec {
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) subtitle: Option<String>,
    pub(crate) flows: Vec<FlowDatum>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct FlowDatum {
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) value: f64,
    #[serde(default)]
    pub(crate) color: Option<Tone>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct DiagramSpec {
    #[serde(default)]
    pub(crate) title: Option<String>,
    pub(crate) source: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct ControlsSpec {
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) subtitle: Option<String>,
    pub(crate) actions: Vec<ActionItem>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct ActionItem {
    pub(crate) label: String,
    pub(crate) send: String,
    #[serde(default)]
    pub(crate) primary: bool,
}

impl VisualSpec {
    fn is_valid(&self) -> bool {
        match self {
            Self::Metrics(spec) => {
                !spec.items.is_empty()
                    && spec.items.len() <= MAX_METRICS
                    && spec.items.iter().all(|item| {
                        !item.label.trim().is_empty()
                            && !item.value.trim().is_empty()
                            && item.spark.len() <= MAX_SPARK_POINTS
                            && item.spark.iter().all(|v| v.is_finite())
                    })
            }
            Self::Area(spec) | Self::Line(spec) => valid_series(&spec.x, &spec.series, 2),
            Self::Bar(spec) => {
                if !spec.items.is_empty() {
                    spec.items.len() <= MAX_POINTS
                        && spec
                            .items
                            .iter()
                            .all(|item| !item.label.trim().is_empty() && item.value.is_finite())
                } else {
                    valid_series(&spec.x, &spec.series, 1)
                }
            }
            Self::Pie(spec) => {
                !spec.items.is_empty()
                    && spec.items.len() <= MAX_POINTS
                    && spec.items.iter().all(|item| {
                        !item.label.trim().is_empty() && item.value.is_finite() && item.value > 0.0
                    })
            }
            Self::Radar(spec) => {
                valid_series(&spec.axes, &spec.series, 3)
                    && spec
                        .series
                        .iter()
                        .all(|s| s.values.iter().all(|&v| v >= 0.0))
                    && spec
                        .series
                        .iter()
                        .any(|s| s.values.iter().any(|&v| v > 0.0))
            }
            Self::Sankey(spec) => {
                !spec.flows.is_empty()
                    && spec.flows.len() <= MAX_FLOWS
                    && spec.flows.iter().all(|flow| {
                        !flow.from.trim().is_empty()
                            && !flow.to.trim().is_empty()
                            && flow.from.trim() != flow.to.trim()
                            && flow.value.is_finite()
                            && flow.value > 0.0
                    })
                    && sankey_is_acyclic(&spec.flows)
            }
            Self::Diagram(spec) => {
                let trimmed = spec.source.trim();
                !trimmed.is_empty() && trimmed.len() <= MAX_DIAGRAM_BYTES
            }
            Self::Controls(spec) => {
                !spec.actions.is_empty()
                    && spec.actions.len() <= MAX_ACTIONS
                    && spec
                        .actions
                        .iter()
                        .all(|a| !a.label.trim().is_empty() && !a.send.trim().is_empty())
            }
        }
    }
}

fn valid_series(axis: &[String], series: &[SeriesSpec], min_points: usize) -> bool {
    axis.len() >= min_points
        && axis.len() <= MAX_POINTS
        && !series.is_empty()
        && series.len() <= MAX_SERIES
        && series.iter().all(|s| {
            !s.name.trim().is_empty()
                && s.values.len() == axis.len()
                && s.values.iter().all(|v| v.is_finite())
        })
}

fn sankey_is_acyclic(flows: &[FlowDatum]) -> bool {
    let mut ids: HashMap<&str, usize> = HashMap::new();
    let mut edges: Vec<(usize, usize)> = Vec::with_capacity(flows.len());
    for flow in flows {
        let from = flow.from.trim();
        let to = flow.to.trim();
        let next_src = ids.len();
        let src = *ids.entry(from).or_insert(next_src);
        let next_dst = ids.len();
        let dst = *ids.entry(to).or_insert(next_dst);
        edges.push((src, dst));
    }
    let count = ids.len();
    let mut indegree = vec![0usize; count];
    let mut adj = vec![Vec::new(); count];
    for (src, dst) in edges {
        adj[src].push(dst);
        indegree[dst] += 1;
    }
    let mut queue: VecDeque<usize> = indegree
        .iter()
        .enumerate()
        .filter_map(|(node, &deg)| (deg == 0).then_some(node))
        .collect();
    let mut visited = 0usize;
    while let Some(node) = queue.pop_front() {
        visited += 1;
        for &next in &adj[node] {
            indegree[next] -= 1;
            if indegree[next] == 0 {
                queue.push_back(next);
            }
        }
    }
    visited == count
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
                if is_fence_close(lines[idx], fence_ch, fence_len) {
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

        // Skip over non-visual fenced code blocks verbatim so inner triple backticks
        // inside a ```markdown or ```text example are never misparsed as visuals.
        if let Some((fence_ch, fence_len)) = parse_any_fence_open(line) {
            md_buf.push_str(line);
            idx += 1;
            while idx < lines.len() {
                md_buf.push_str(lines[idx]);
                let closing = is_fence_close(lines[idx], fence_ch, fence_len);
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

fn parse_any_fence_open(line: &str) -> Option<(char, usize)> {
    let (ch, len, _) = split_fence_open(line)?;
    Some((ch, len))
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

fn is_fence_close(line: &str, ch: char, min_len: usize) -> bool {
    let trimmed_end = line.trim_end_matches(['\r', '\n']);
    let leading_spaces = trimmed_end.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return false;
    }
    let rest = &trimmed_end[leading_spaces..];
    let len = rest.chars().take_while(|&c| c == ch).count();
    len >= min_len && rest[len..].trim().is_empty()
}

fn flush_markdown(segments: &mut Vec<Segment>, buf: &mut String) {
    let trimmed = buf.trim();
    if !trimmed.is_empty() {
        segments.push(Segment::Markdown(trimmed.to_owned()));
    }
    buf.clear();
}
