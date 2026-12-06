//! Typed generic schema for Renoa Library living boards.

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::host::catalog::HostCatalogError;

pub const MAX_BLOCKS: usize = 64;
pub const MAX_BLOCKS_BYTES: usize = 256 * 1024;
pub const MAX_ITEMS_PER_BLOCK: usize = 256;
pub const MAX_LIST_ITEMS: usize = 200;
pub const MAX_TABLE_COLS: usize = 12;
pub const MAX_TABLE_ROWS: usize = 200;
pub const MAX_CHART_POINTS: usize = 128;
pub const MAX_CHART_SERIES: usize = 6;
pub const MAX_TITLE_CHARS: usize = 120;
pub const MAX_SUBTITLE_CHARS: usize = 200;

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum LibraryError {
    #[error("No library board exists with that slug.")]
    NotFound,
    #[error("This library board belongs to another person.")]
    PermissionDenied,
    #[error(
        "Library board already exists or was updated elsewhere (current revision is {}). Pass expected_revision from the latest board, or use append/patch.",
        current.as_deref().unwrap_or("none")
    )]
    RevisionConflict { current: Option<String> },
    #[error("operation {0} was already used for another library change")]
    OperationReused(Uuid),
    #[error("Invalid library board: {0}")]
    Invalid(String),
    #[error(transparent)]
    Catalog(#[from] HostCatalogError),
    #[error("library storage task failed: {0}")]
    Background(#[from] tokio::task::JoinError),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardKind {
    /// Living board updated over time across chats, routines, and direct owner edits
    /// (e.g. Recipes, Food Safety, Shopping Cart).
    #[default]
    Living,
    /// Standalone research memo or snapshot (e.g. IPO brief, comparison, audit).
    Brief,
}

impl BoardKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Living => "living",
            Self::Brief => "brief",
        }
    }

    /// Parses a persisted board kind string.
    ///
    /// # Errors
    /// Returns [`LibraryError::Invalid`] if `raw` is not `"living"` or `"brief"`.
    pub fn parse(raw: &str) -> Result<Self, LibraryError> {
        match raw {
            "living" => Ok(Self::Living),
            "brief" => Ok(Self::Brief),
            other => Err(LibraryError::Invalid(format!(
                "unknown board kind `{other}`"
            ))),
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
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Agent => "agent",
        }
    }

    /// Parses a persisted editor kind string.
    ///
    /// # Errors
    /// Returns [`LibraryError::Invalid`] if `raw` is not `"owner"` or `"agent"`.
    pub fn parse(raw: &str) -> Result<Self, LibraryError> {
        match raw {
            "owner" => Ok(Self::Owner),
            "agent" => Ok(Self::Agent),
            other => Err(LibraryError::Invalid(format!(
                "unknown board editor `{other}`"
            ))),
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
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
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
        items: Vec<MetricCard>,
    },
    Table {
        #[serde(default)]
        id: String,
        #[serde(default)]
        title: Option<String>,
        columns: Vec<String>,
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
        body: String,
    },
}

impl Block {
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Checklist { id, .. }
            | Self::Entries { id, .. }
            | Self::Metrics { id, .. }
            | Self::Table { id, .. }
            | Self::Chart { id, .. }
            | Self::Markdown { id, .. } => id,
        }
    }

    pub(super) fn set_id(&mut self, new_id: String) {
        match self {
            Self::Checklist { id, .. }
            | Self::Entries { id, .. }
            | Self::Metrics { id, .. }
            | Self::Table { id, .. }
            | Self::Chart { id, .. }
            | Self::Markdown { id, .. } => *id = new_id,
        }
    }

    pub(super) fn title_hint(&self) -> Option<&str> {
        match self {
            Self::Checklist { title, .. }
            | Self::Entries { title, .. }
            | Self::Metrics { title, .. }
            | Self::Table { title, .. }
            | Self::Chart { title, .. }
            | Self::Markdown { title, .. } => title.as_deref(),
        }
    }

    pub(super) fn kind_name(&self) -> &'static str {
        match self {
            Self::Checklist { .. } => "checklist",
            Self::Entries { .. } => "entries",
            Self::Metrics { .. } => "metrics",
            Self::Table { .. } => "table",
            Self::Chart { .. } => "chart",
            Self::Markdown { .. } => "markdown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChecklistItem {
    #[serde(default)]
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub meta: Option<String>,
    #[serde(default)]
    pub amount: Option<f64>,
    #[serde(default)]
    pub checked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
pub struct FieldPair {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
pub struct ChartSeries {
    pub name: String,
    pub values: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LabeledValue {
    pub label: String,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
    pub subtitle: String,
    pub kind: BoardKind,
    pub pinned: bool,
    pub archived: bool,
    pub revision: String,
    pub agent_id: Option<String>,
    pub updated_by: UpdatedBy,
    pub block_count: usize,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryPage {
    pub items: Vec<LibrarySummary>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryItem {
    pub slug: String,
    pub title: String,
    pub subtitle: String,
    pub kind: BoardKind,
    pub pinned: bool,
    pub archived: bool,
    pub revision: String,
    pub agent_id: Option<String>,
    pub updated_by: UpdatedBy,
    pub blocks: Vec<Block>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryUpsert {
    #[serde(default)]
    pub operation_id: Option<Uuid>,
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub kind: Option<BoardKind>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default)]
    pub archived: Option<bool>,
    #[serde(default)]
    pub expected_revision: Option<String>,
    #[serde(default)]
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryPatch {
    #[serde(default)]
    pub operation_id: Option<Uuid>,
    #[serde(default)]
    pub expected_revision: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub kind: Option<BoardKind>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default)]
    pub archived: Option<bool>,
    #[serde(default)]
    pub toggle_item: Option<ToggleChecklistItem>,
    #[serde(default)]
    pub add_item: Option<AddChecklistItem>,
    #[serde(default)]
    pub remove_item: Option<BlockItemRef>,
    #[serde(default)]
    pub clear_checked: Option<String>,
    #[serde(default)]
    pub upsert_entry: Option<UpsertLedgerEntry>,
    #[serde(default)]
    pub remove_entry: Option<BlockItemRef>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryDelete {
    #[serde(default)]
    pub operation_id: Option<Uuid>,
    #[serde(default)]
    pub expected_revision: Option<String>,
}

impl LibraryPatch {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.subtitle.is_none()
            && self.kind.is_none()
            && self.pinned.is_none()
            && self.archived.is_none()
            && self.toggle_item.is_none()
            && self.add_item.is_none()
            && self.remove_item.is_none()
            && self.clear_checked.is_none()
            && self.upsert_entry.is_none()
            && self.remove_entry.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToggleChecklistItem {
    pub block_id: String,
    pub item_id: String,
    pub checked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddChecklistItem {
    pub block_id: String,
    #[serde(default)]
    pub block_title: Option<String>,
    pub item: ChecklistItem,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsertLedgerEntry {
    pub block_id: String,
    #[serde(default)]
    pub block_title: Option<String>,
    pub entry: LedgerEntry,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockItemRef {
    pub block_id: String,
    pub item_id: String,
}
