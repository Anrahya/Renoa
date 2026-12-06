//! Serde DTOs for `/v1/host/library` responses/mutations and compact
//! `library` tool-completion events parsed from chat traces.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardKind {
    #[default]
    Living,
    Brief,
}

impl BoardKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Living => "Living",
            Self::Brief => "Brief",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatedBy {
    Owner,
    Agent,
}

impl UpdatedBy {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Owner => "Edited by you",
            Self::Agent => "Updated by Renoa",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    #[default]
    Neutral,
    Success,
    Warning,
    Danger,
    Info,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Checklist {
        #[serde(default)]
        id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        currency: Option<String>,
        #[serde(default)]
        items: Vec<ChecklistItem>,
    },
    Entries {
        #[serde(default)]
        id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        items: Vec<LedgerEntry>,
    },
    Metrics {
        #[serde(default)]
        id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        items: Vec<MetricCard>,
    },
    Table {
        #[serde(default)]
        id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        columns: Vec<String>,
        #[serde(default)]
        rows: Vec<Vec<String>>,
    },
    Chart {
        #[serde(default)]
        id: String,
        #[serde(default)]
        title: Option<String>,
        chart_type: ChartType,
        #[serde(default)]
        x: Vec<String>,
        #[serde(default)]
        series: Vec<ChartSeries>,
        #[serde(default)]
        items: Vec<LabeledValue>,
        #[serde(default)]
        candles: Vec<CandlePoint>,
    },
    Markdown {
        #[serde(default)]
        id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        body: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChecklistItem {
    #[serde(default)]
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    #[serde(default)]
    pub checked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LedgerEntry {
    #[serde(default)]
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub status: Tone,
    #[serde(default)]
    pub status_label: Option<String>,
    #[serde(default)]
    pub fields: Vec<FieldPair>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldPair {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricCard {
    pub label: String,
    pub value: String,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub status: Tone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartType {
    Area,
    Line,
    Bar,
    Candlestick,
    Pie,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartSeries {
    pub name: String,
    pub values: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabeledValue {
    pub label: String,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandlePoint {
    pub label: String,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibrarySummary {
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub kind: BoardKind,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    pub revision: String,
    #[serde(default)]
    pub agent_id: Option<String>,
    pub updated_by: UpdatedBy,
    #[serde(default)]
    pub block_count: usize,
    #[serde(default)]
    pub created_at_ms: i64,
    #[serde(default)]
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryPage {
    #[serde(default)]
    pub items: Vec<LibrarySummary>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryItem {
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub kind: BoardKind,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    pub revision: String,
    #[serde(default)]
    pub agent_id: Option<String>,
    pub updated_by: UpdatedBy,
    #[serde(default)]
    pub blocks: Vec<Block>,
    #[serde(default)]
    pub created_at_ms: i64,
    #[serde(default)]
    pub updated_at_ms: i64,
}

impl LibraryItem {
    pub fn to_summary(&self) -> LibrarySummary {
        LibrarySummary {
            slug: self.slug.clone(),
            title: self.title.clone(),
            subtitle: self.subtitle.clone(),
            kind: self.kind,
            pinned: self.pinned,
            archived: self.archived,
            revision: self.revision.clone(),
            agent_id: self.agent_id.clone(),
            updated_by: self.updated_by,
            block_count: self.blocks.len(),
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LibraryPatch {
    pub operation_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toggle_item: Option<ToggleChecklistItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub add_item: Option<AddChecklistItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remove_item: Option<BlockItemRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clear_checked: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToggleChecklistItem {
    pub block_id: String,
    pub item_id: String,
    pub checked: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AddChecklistItem {
    pub block_id: String,
    pub item: ChecklistItem,
}

#[derive(Debug, Clone, Serialize)]
pub struct BlockItemRef {
    pub block_id: String,
    pub item_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryDelete {
    pub operation_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<String>,
}

/// Structured summary parsed from a successful `library` tool call's JSON output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryToolEvent {
    pub action: String,
    pub slug: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub kind: Option<BoardKind>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub block_count: Option<usize>,
    #[serde(default)]
    pub item_label: Option<String>,
    #[serde(default)]
    pub deleted: Option<bool>,
}

impl LibraryToolEvent {
    /// Parses a mutating `library` tool output (`upsert`, `append`, `patch`, `delete`).
    /// Read-only `list` and `get` outputs return `None`.
    pub fn parse_tool_output(raw: &str) -> Option<Self> {
        let parsed: Self = serde_json::from_str(raw.trim()).ok()?;
        if !is_valid_slug(&parsed.slug) {
            return None;
        }
        match parsed.action.as_str() {
            "upsert" | "append" | "patch" => Some(parsed),
            "delete" if parsed.deleted == Some(true) => Some(parsed),
            _ => None,
        }
    }

    pub fn is_deleted(&self) -> bool {
        self.action == "delete"
    }

    pub fn display_title(&self) -> &str {
        self.title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(&self.slug)
    }

    pub fn headline(&self) -> String {
        let title = self.display_title();
        match self.action.as_str() {
            "upsert" => format!("Saved {title}"),
            "append" => format!("Updated {title}"),
            "patch" => format!("Updated {title}"),
            "delete" => format!("Removed {title}"),
            _ => title.to_owned(),
        }
    }

    pub fn detail(&self) -> Option<String> {
        if let Some(label) = self.item_label.as_deref().filter(|s| !s.trim().is_empty()) {
            return Some(format!("Added {label}"));
        }
        match (self.action.as_str(), self.block_count) {
            ("delete", _) => Some("Deleted from Library".to_owned()),
            (_, Some(1)) => Some("1 section".to_owned()),
            (_, Some(n)) if n > 1 => Some(format!("{n} sections")),
            _ => None,
        }
    }
}

/// Validates a canonical Library board slug (matching Host `validate_slug`):
/// 1..=63 chars of `[a-z0-9-]`, starting and ending with `[a-z0-9]`.
pub fn is_valid_slug(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    let valid_edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let valid_body = |b: u8| valid_edge(b) || b == b'-';
    valid_edge(bytes[0])
        && valid_edge(bytes[bytes.len() - 1])
        && bytes.iter().all(|&b| valid_body(b))
}

/// Formats an optional numeric amount with a currency symbol or code.
pub fn format_amount(amount: f64, currency: Option<&str>) -> String {
    let formatted = if (amount - amount.round()).abs() < 1e-6 {
        format!("{:.0}", amount.round())
    } else {
        format!("{amount:.2}")
    };
    match currency.map(str::trim).filter(|c| !c.is_empty()) {
        Some("INR" | "₹") => format!("₹{formatted}"),
        Some("USD" | "$") => format!("${formatted}"),
        Some("EUR" | "€") => format!("€{formatted}"),
        Some("GBP" | "£") => format!("£{formatted}"),
        Some(code) => format!("{code} {formatted}"),
        None => formatted,
    }
}
