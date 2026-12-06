//! Closed typed schema and validation rules for native inline visual cards.

use std::collections::{HashMap, HashSet, VecDeque};

use serde::Deserialize;

const MAX_METRICS: usize = 8;
const MAX_SERIES: usize = 6;
const MAX_POINTS: usize = 128;
const MAX_FLOWS: usize = 48;
const MAX_ACTIONS: usize = 8;
const MAX_SPARK_POINTS: usize = 64;
const MAX_DIAGRAM_BYTES: usize = 32 * 1024;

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
    Candlestick(CandlestickChartSpec),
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
pub(crate) struct CandlestickChartSpec {
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) subtitle: Option<String>,
    pub(crate) candles: Vec<CandleDatum>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct CandleDatum {
    pub(crate) label: String,
    pub(crate) open: f64,
    pub(crate) high: f64,
    pub(crate) low: f64,
    pub(crate) close: f64,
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
    pub(super) fn is_valid(&self) -> bool {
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
                        && unique_labels(spec.items.iter().map(|i| i.label.trim()))
                } else {
                    spec.series.len() == 1
                        && valid_series(&spec.x, &spec.series, 1)
                        && unique_labels(spec.x.iter().map(|x| x.trim()))
                }
            }
            Self::Candlestick(spec) => {
                !spec.candles.is_empty()
                    && spec.candles.len() <= MAX_POINTS
                    && spec.candles.iter().all(|c| {
                        !c.label.trim().is_empty()
                            && c.open.is_finite()
                            && c.high.is_finite()
                            && c.low.is_finite()
                            && c.close.is_finite()
                            && c.low <= c.open.min(c.close)
                            && c.high >= c.open.max(c.close)
                    })
                    && unique_labels(spec.candles.iter().map(|c| c.label.trim()))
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

fn unique_labels<'a>(labels: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = HashSet::new();
    labels.into_iter().all(|l| !l.is_empty() && seen.insert(l))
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
