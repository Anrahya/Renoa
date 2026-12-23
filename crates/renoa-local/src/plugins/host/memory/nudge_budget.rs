//! Host-owned surfacing budget and staleness decay for Mnem `next_session`
//! (`notify`) nudges.
//!
//! Keeps nudges feeling timed rather than nagging without modifying `mnem`:
//! - caps surfacing at [`DAILY_BUDGET`] per local calendar day and
//!   [`RETURN_LIMIT`] per fresh human return,
//! - rotates across pending nudges by fewest surfaced days first,
//! - expires untimed nudges (those without an explicit `until`) after
//!   [`MAX_AGE_MS`] from first observation or [`MAX_SURFACED_DAYS`] separate
//!   surfaced days without action.

use std::collections::{HashMap, HashSet};

use mnem::mind::{Nudge, When};
use renoa_kernel::CommandId;
use rusqlite::{Connection, params};
use uuid::Uuid;

use crate::{host::catalog::HostCatalogError, plugins::PluginError};

#[cfg(test)]
mod tests;

/// Maximum `next_session` (`notify`) nudges surfaced per local calendar day.
pub(crate) const DAILY_BUDGET: u32 = 2;
/// Maximum `next_session` (`notify`) nudges surfaced per fresh human return.
pub(crate) const RETURN_LIMIT: usize = 1;
/// Age after first observation at which an untimed `next_session` nudge decays.
pub(crate) const MAX_AGE_MS: i64 = 14 * 86_400_000;
/// Separate local days an untimed `next_session` nudge may surface before decaying.
pub(crate) const MAX_SURFACED_DAYS: u32 = 4;

/// Creates `host_memory_nudge_state` (schema 62). Idempotent so fresh init,
/// upgrades, and cutover share one owner.
pub(crate) fn initialize(transaction: &rusqlite::Transaction<'_>) -> Result<(), HostCatalogError> {
    transaction.execute_batch(
        "CREATE TABLE IF NOT EXISTS host_memory_nudge_state (
            principal_id TEXT NOT NULL,
            nudge_id TEXT NOT NULL,
            first_seen_ms INTEGER NOT NULL,
            last_surfaced_day TEXT,
            surfaced_today_count INTEGER NOT NULL DEFAULT 0 CHECK (surfaced_today_count >= 0),
            surfaced_days INTEGER NOT NULL DEFAULT 0 CHECK (surfaced_days >= 0),
            last_command_id TEXT,
            PRIMARY KEY (principal_id, nudge_id)
        ) STRICT;",
    )?;
    Ok(())
}

/// Why an untimed `next_session` nudge decayed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExpiryReason {
    TooOld,
    IgnoredTooOften,
}

/// Read-only surfacing and expiry plan computed for a principal's live
/// `next_session` (`notify`) nudges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NudgePlan {
    pub(crate) selected: Vec<String>,
    pub(crate) expired: Vec<(String, ExpiryReason)>,
    pub(crate) observed: Vec<String>,
    pub(crate) budget_remaining: u32,
}

struct NudgeCandidate<'a> {
    sort_key: (u32, Option<&'a str>, usize),
    id: &'a str,
}

#[derive(Clone, Debug)]
struct StoredNudgeState {
    first_seen_ms: i64,
    last_surfaced_day: Option<String>,
    surfaced_today_count: u32,
    surfaced_days: u32,
}

/// Computes which live `next_session` (`notify`) nudges to surface now and
/// which have expired. Strictly read-only so callers may run it prior to
/// command admission without leaving residue on refusal.
pub(crate) fn plan(
    db: &Connection,
    principal: Uuid,
    nudges: &[Nudge],
    local_day: &str,
    now_ms: i64,
    limit: usize,
) -> Result<NudgePlan, PluginError> {
    let states = load_states(db, principal)?;
    let surfaces_today: u32 = states
        .values()
        .filter(|state| state.last_surfaced_day.as_deref() == Some(local_day))
        .fold(0_u32, |acc, state| {
            acc.saturating_add(state.surfaced_today_count)
        });
    let budget_remaining = DAILY_BUDGET.saturating_sub(surfaces_today);

    let mut expired = Vec::new();
    let mut observed = Vec::new();
    let mut candidates: Vec<NudgeCandidate<'_>> = Vec::new();

    for (index, nudge) in nudges.iter().enumerate() {
        if !nudge.notify || nudge.when != When::NextSession {
            continue;
        }
        let stored = states.get(&nudge.id);
        if nudge.until.is_none()
            && let Some(state) = stored
        {
            if now_ms >= state.first_seen_ms
                && now_ms.saturating_sub(state.first_seen_ms) >= MAX_AGE_MS
            {
                expired.push((nudge.id.clone(), ExpiryReason::TooOld));
                continue;
            }
            if state.surfaced_days >= MAX_SURFACED_DAYS
                && state.last_surfaced_day.as_deref() != Some(local_day)
            {
                expired.push((nudge.id.clone(), ExpiryReason::IgnoredTooOften));
                continue;
            }
        }
        observed.push(nudge.id.clone());
        let sort_key = stored.map_or((0, None, index), |state| {
            (
                state.surfaced_days,
                state.last_surfaced_day.as_deref(),
                index,
            )
        });
        candidates.push(NudgeCandidate {
            sort_key,
            id: nudge.id.as_str(),
        });
    }

    candidates.sort_by_key(|candidate| candidate.sort_key);
    let take = usize::try_from(budget_remaining)
        .unwrap_or(usize::MAX)
        .min(limit);
    let selected = candidates
        .into_iter()
        .take(take)
        .map(|candidate| candidate.id.to_owned())
        .collect();

    Ok(NudgePlan {
        selected,
        expired,
        observed,
        budget_remaining,
    })
}

/// Records that `nudge_id` was surfaced to `principal` under `command_id` on
/// `local_day`. Strictly idempotent per `command_id`.
pub(crate) fn record_surfaced(
    db: &Connection,
    principal: Uuid,
    nudge_id: &str,
    local_day: &str,
    command_id: CommandId,
    now_ms: i64,
) -> Result<(), PluginError> {
    let command = command_id.to_string();
    db.execute(
        "INSERT INTO host_memory_nudge_state (
            principal_id, nudge_id, first_seen_ms, last_surfaced_day,
            surfaced_today_count, surfaced_days, last_command_id
         ) VALUES (?1, ?2, ?3, ?4, 1, 1, ?5)
         ON CONFLICT(principal_id, nudge_id) DO UPDATE SET
            surfaced_today_count = CASE
                WHEN last_surfaced_day = excluded.last_surfaced_day
                    THEN surfaced_today_count + 1
                ELSE 1
            END,
            surfaced_days = CASE
                WHEN last_surfaced_day = excluded.last_surfaced_day
                    THEN surfaced_days
                ELSE surfaced_days + 1
            END,
            last_surfaced_day = excluded.last_surfaced_day,
            last_command_id = excluded.last_command_id
         WHERE last_command_id IS NOT excluded.last_command_id",
        params![principal.to_string(), nudge_id, now_ms, local_day, command],
    )?;
    Ok(())
}

/// Starts the `first_seen_ms` clock for newly observed nudges and prunes rows
/// that are no longer live, preserving today's rows so dismissing a nudge
/// mid-day never refunds today's surfacing budget.
pub(crate) fn observe_and_prune(
    db: &Connection,
    principal: Uuid,
    observed_ids: &[String],
    live_ids: &[String],
    local_day: &str,
    now_ms: i64,
) -> Result<(), PluginError> {
    let principal_str = principal.to_string();
    for id in observed_ids {
        db.execute(
            "INSERT OR IGNORE INTO host_memory_nudge_state (
                principal_id, nudge_id, first_seen_ms, last_surfaced_day,
                surfaced_today_count, surfaced_days, last_command_id
             ) VALUES (?1, ?2, ?3, NULL, 0, 0, NULL)",
            params![principal_str, id, now_ms],
        )?;
    }
    let live: HashSet<&str> = live_ids.iter().map(String::as_str).collect();
    let existing = load_states_with_ids(db, &principal_str)?;
    for (id, last_day) in existing {
        if !live.contains(id.as_str()) && last_day.as_deref().is_none_or(|day| day < local_day) {
            db.execute(
                "DELETE FROM host_memory_nudge_state WHERE principal_id = ?1 AND nudge_id = ?2",
                params![principal_str, id],
            )?;
        }
    }
    Ok(())
}

fn load_states(
    db: &Connection,
    principal: Uuid,
) -> Result<HashMap<String, StoredNudgeState>, PluginError> {
    let mut stmt = db.prepare_cached(
        "SELECT nudge_id, first_seen_ms, last_surfaced_day, surfaced_today_count, surfaced_days
         FROM host_memory_nudge_state
         WHERE principal_id = ?1",
    )?;
    let rows = stmt.query_map([principal.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;
    let mut map = HashMap::new();
    for row in rows {
        let (id, first_seen_ms, last_surfaced_day, today_count, surfaced_days) = row?;
        map.insert(
            id,
            StoredNudgeState {
                first_seen_ms,
                last_surfaced_day,
                surfaced_today_count: u32::try_from(today_count.max(0)).unwrap_or(u32::MAX),
                surfaced_days: u32::try_from(surfaced_days.max(0)).unwrap_or(u32::MAX),
            },
        );
    }
    Ok(map)
}

fn load_states_with_ids(
    db: &Connection,
    principal_str: &str,
) -> Result<Vec<(String, Option<String>)>, PluginError> {
    let mut stmt = db.prepare_cached(
        "SELECT nudge_id, last_surfaced_day FROM host_memory_nudge_state WHERE principal_id = ?1",
    )?;
    let rows = stmt
        .query_map([principal_str], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}
