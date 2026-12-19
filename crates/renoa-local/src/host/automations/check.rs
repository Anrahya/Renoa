//! Optional Code Mode check gates for Host automations.
//!
//! A checked automation runs a sandboxed, read-only Python check on the Host
//! before admitting an agent turn. Returning false sleeps with zero LLM tokens
//! and no `host_automation_runs` row; returning true atomically persists state,
//! optionally disarms one-shot watches, and admits one normal RCP run.

pub(super) mod eval;
pub(super) mod outcome;
pub(super) mod query;
pub(super) mod store;

use std::time::Duration;

use renoa_kernel::AgentId;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Maximum UTF-8 byte length of an automation check script.
pub(super) const MAX_CHECK_SCRIPT_BYTES: usize = 8 * 1024;
/// Maximum UTF-8 byte length of persisted check `state_json`.
pub(super) const MAX_CHECK_STATE_BYTES: usize = 8 * 1024;
/// Maximum UTF-8 byte length of `context` passed from a check into a wake prompt.
pub(super) const MAX_CHECK_CONTEXT_BYTES: usize = 16 * 1024;
/// Maximum UTF-8 byte length of stored `last_error`.
pub(super) const MAX_CHECK_ERROR_BYTES: usize = 512;
/// Consecutive check failures before the Host pauses the automation and records
/// a visible failed run.
pub(super) const MAX_CONSECUTIVE_FAILURES: u32 = 3;
/// Maximum Monty suspension waves per check tick.
pub(super) const MAX_CHECK_WAVES: u32 = 4;
/// Maximum total read-only plugin tool calls per check tick.
pub(super) const MAX_CHECK_CALLS: u32 = 8;
/// Wall-clock deadline for one check tick (Monty + MCP I/O).
pub(super) const CHECK_WALL_DEADLINE: Duration = Duration::from_secs(15);

/// Maximum wake cooldown (24 hours) for a checked automation.
pub(super) const MAX_COOLDOWN_SECONDS: u32 = 86_400;

// `serde(skip_serializing_if)` requires a `&T` signature; omitting zero keeps
// pre-schema-61 `AutomationCheck` mutation receipts byte-identical on replay.
#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// Optional Code Mode pre-check attached to an [`super::AutomationSpec`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationCheck {
    /// Monty Python source evaluated before waking the agent.
    pub script: String,
    /// When true, atomically disables the automation after a check triggers a wake.
    #[serde(default)]
    pub disarm_on_trigger: bool,
    /// Minimum seconds between wakes (`0..=86_400`). Checks continue to run
    /// and persist `state` during cooldown while duplicate wakes are suppressed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cooldown_seconds: u32,
}

/// Live Host-recorded status of a checked automation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationCheckStatus {
    pub last_checked_ms: Option<i64>,
    pub last_triggered_ms: Option<i64>,
    pub consecutive_failures: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// One due checked automation selected for out-of-transaction Host evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DueCheck {
    pub automation_id: Uuid,
    pub agent_id: AgentId,
    pub revision: i64,
    pub due_ms: i64,
    pub script: String,
    pub disarm_on_trigger: bool,
    pub state: Value,
    pub last_checked_ms: Option<i64>,
    pub last_triggered_ms: Option<i64>,
}

/// Result of running one [`DueCheck`] on the Host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckEvaluation {
    pub due: DueCheck,
    /// The `now_ms` timestamp supplied to the check script as its upper cutoff.
    pub evaluated_at_ms: i64,
    pub outcome: CheckOutcome,
    pub duration_ms: u64,
    pub plugin_calls: u32,
}

/// Decision returned by a check evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    Sleep {
        state: Option<Value>,
    },
    Wake {
        context: Option<Value>,
        state: Option<Value>,
    },
    Failed {
        error: String,
    },
}

/// Outcome of atomically committing a [`CheckEvaluation`] to `host.sqlite3`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckCommit {
    Slept {
        disarmed: bool,
    },
    Woke {
        run_id: Uuid,
        disarmed: bool,
    },
    /// The check returned `wake=true`, but `cooldown_seconds` had not elapsed
    /// since `last_triggered_ms`; `state` was persisted without admitting a run.
    CooldownSuppressed {
        disarmed: bool,
    },
    Failed {
        consecutive_failures: u32,
        paused: bool,
    },
    /// The automation was edited, disabled, deleted, or gained a pending run
    /// while the check was in flight; its result was safely discarded.
    Stale,
}

pub(super) fn bound_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}
