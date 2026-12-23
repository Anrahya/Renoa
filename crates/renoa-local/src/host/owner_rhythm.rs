//! Owner activity rhythm and quiet-hours inference for sleep-aware heartbeats
//! and push-wake gating.
//!
//! Records 1-minute-coalesced UTC activity buckets from direct human messages
//! to the main agent and owner feed interactions (`see` / `dismiss`). Once
//! [`MIN_ACTIVE_DAYS`] distinct local days and [`MIN_ACTIVITY_BUCKETS`]
//! buckets accumulate inside the rolling 14-day window, [`infer_quiet_window`]
//! selects the lowest-activity contiguous 8-hour window using per-day 24-bit
//! hour masks and doubled circular prefix sums.

use std::collections::BTreeMap;

use jiff::{Timestamp, civil::Date, tz::TimeZone};
use renoa_kernel::AgentId;
use rusqlite::{Connection, OptionalExtension as _};

use crate::{
    host::{catalog::HostCatalogError, definition::main_agent},
    plugins::{
        PluginError,
        host::{HostPluginId, memory, owner::heartbeat::OwnerSettings, settings, state},
    },
};

mod policy;
#[cfg(test)]
mod tests;

pub(crate) use policy::{
    AwakeReason, DEFAULT_HEARTBEAT_QUIET, HourWindow, QuietDecision, QuietPolicy, WindowSource,
};
use policy::{HOURS_PER_DAY, HOURS_PER_DAY_U8};

pub(crate) const QUIET_WINDOW_HOURS: u8 = 8;
const MIN_ACTIVE_DAYS: usize = 4;
const MIN_ACTIVITY_BUCKETS: usize = 16;
const BUCKET_MS: i64 = 60_000;
const DAY_MS: i64 = 86_400_000;
const INFERENCE_WINDOW_MS: i64 = 14 * DAY_MS;
const RETENTION_MS: i64 = 21 * DAY_MS;
pub(crate) const AWAKE_OVERRIDE_MS: i64 = 90 * 60_000;
/// Maximum forward wall-clock skew accepted when recording live owner activity.
pub(crate) const MAX_FUTURE_SKEW_MS: i64 = 5 * 60_000;

/// Creates `host_owner_activity` (schema 62). Idempotent so fresh init,
/// upgrades, and cutover share one owner.
pub(crate) fn initialize(transaction: &rusqlite::Transaction<'_>) -> Result<(), HostCatalogError> {
    transaction.execute_batch(
        "CREATE TABLE IF NOT EXISTS host_owner_activity (
            bucket_ms INTEGER PRIMARY KEY CHECK (bucket_ms >= 0)
        ) STRICT;",
    )?;
    Ok(())
}

/// Infers the owner's quietest contiguous [`QUIET_WINDOW_HOURS`] local window
/// from UTC activity buckets within the trailing 14-day window ending at
/// `now_ms`.
///
/// Uses one 24-bit hour mask per local calendar day so bursts on a single day
/// cannot outweigh recurring sleep hours, and doubled circular prefix sums to
/// scan all 24 wrap-around candidates in constant time.
pub(crate) fn infer_quiet_window(
    buckets_ms: &[i64],
    zone: &TimeZone,
    now_ms: i64,
) -> Option<HourWindow> {
    let cutoff = now_ms.saturating_sub(INFERENCE_WINDOW_MS);
    let mut by_day: BTreeMap<Date, u32> = BTreeMap::new();
    let mut raw_counts = [0_u32; HOURS_PER_DAY];
    let mut kept = 0_usize;

    for &bucket_ms in buckets_ms {
        if bucket_ms < cutoff || bucket_ms > now_ms {
            continue;
        }
        let Ok(ts) = Timestamp::from_millisecond(bucket_ms) else {
            continue;
        };
        let local = ts.to_zoned(zone.clone());
        let Ok(hour) = usize::try_from(local.hour()) else {
            continue;
        };
        if hour >= HOURS_PER_DAY {
            continue;
        }
        let mask = by_day.entry(local.date()).or_insert(0);
        *mask |= 1_u32 << hour;
        raw_counts[hour] = raw_counts[hour].saturating_add(1);
        kept += 1;
    }

    if kept < MIN_ACTIVITY_BUCKETS || by_day.len() < MIN_ACTIVE_DAYS {
        return None;
    }

    let mut day_counts = [0_u32; HOURS_PER_DAY];
    for mut mask in by_day.into_values() {
        while mask != 0 {
            let hour = usize::try_from(mask.trailing_zeros()).unwrap_or(0);
            if hour < HOURS_PER_DAY {
                day_counts[hour] = day_counts[hour].saturating_add(1);
            }
            mask &= mask - 1;
        }
    }

    let mut day_prefix = [0_u32; HOURS_PER_DAY * 2 + 1];
    let mut raw_prefix = [0_u32; HOURS_PER_DAY * 2 + 1];
    for idx in 0..(HOURS_PER_DAY * 2) {
        let h = idx % HOURS_PER_DAY;
        day_prefix[idx + 1] = day_prefix[idx].saturating_add(day_counts[h]);
        raw_prefix[idx + 1] = raw_prefix[idx].saturating_add(raw_counts[h]);
    }

    let width = usize::from(QUIET_WINDOW_HOURS);
    let mut best: Option<((u32, u32, usize), usize)> = None;
    for start in 0..HOURS_PER_DAY {
        let quiet_days = day_prefix[start + width] - day_prefix[start];
        let quiet_raw = raw_prefix[start + width] - raw_prefix[start];
        let dist_from_23 = (start + HOURS_PER_DAY - 23) % HOURS_PER_DAY;
        let night_tie_break = dist_from_23.min(HOURS_PER_DAY - dist_from_23);
        let key = (quiet_days, quiet_raw, night_tie_break);
        if best.is_none_or(|(best_key, _)| key < best_key) {
            best = Some((key, start));
        }
    }

    let ((best_quiet_days, _, _), start) = best?;
    let total_days = u64::from(day_prefix[HOURS_PER_DAY]);
    let quiet_days = u64::from(best_quiet_days);
    let waking_days = total_days.saturating_sub(quiet_days);
    let width_u64 = u64::from(QUIET_WINDOW_HOURS);
    let wake_width_u64 = u64::from(HOURS_PER_DAY_U8 - QUIET_WINDOW_HOURS);
    // Reject flat/24x7 profiles where the quietest block is not strictly quieter
    // per hour than waking hours.
    if quiet_days.saturating_mul(wake_width_u64) >= waking_days.saturating_mul(width_u64) {
        return None;
    }

    let start_hour = u8::try_from(start).ok()?;
    let end_hour = u8::try_from((start + width) % HOURS_PER_DAY).ok()?;
    HourWindow::try_new(start_hour, end_hour).ok()
}

/// Whether `at_ms` is within [`MAX_FUTURE_SKEW_MS`] of `wall_now_ms`.
pub(crate) const fn within_future_skew(at_ms: i64, wall_now_ms: i64) -> bool {
    at_ms <= wall_now_ms.saturating_add(MAX_FUTURE_SKEW_MS)
}

/// Records one 1-minute-coalesced UTC owner activity bucket and prunes rows
/// older than [`RETENTION_MS`]. Negative timestamps are ignored.
pub(crate) fn record_activity(db: &Connection, at_ms: i64) -> Result<(), HostCatalogError> {
    if at_ms < 0 {
        return Ok(());
    }
    let bucket_ms = (at_ms / BUCKET_MS) * BUCKET_MS;
    db.execute(
        "INSERT OR IGNORE INTO host_owner_activity(bucket_ms) VALUES (?1)",
        [bucket_ms],
    )?;
    db.execute(
        "DELETE FROM host_owner_activity WHERE bucket_ms < ?1",
        [bucket_ms.saturating_sub(RETENTION_MS)],
    )?;
    Ok(())
}

/// Records owner activity for an admitted direct human message to the Host's
/// main agent (ignoring secondary agents and automation runs).
pub(crate) fn record_owner_message(
    db: &Connection,
    agent: AgentId,
    command: uuid::Uuid,
    at_ms: i64,
) -> Result<(), PluginError> {
    if main_agent(db)? != Some(agent)
        || crate::host::automations::is_run(db, renoa_kernel::CommandId::from_uuid(command))?
    {
        return Ok(());
    }
    record_activity(db, at_ms)?;
    Ok(())
}

/// Evaluates whether non-urgent (`soon`) push wakes should be held right now.
/// Disabled `renoa.owner` disables quiet-hours gating; under
/// [`QuietPolicy::Auto`], cold-start Hosts stay awake until enough activity
/// accumulates to learn a real quiet window.
pub(crate) fn evaluate_for_wakes(
    db: &Connection,
    now_ms: i64,
) -> Result<QuietDecision, PluginError> {
    let policy = match main_agent(db)? {
        Some(agent) => {
            if !state::enabled_in(db, agent, HostPluginId::Owner)? {
                return Ok(QuietDecision::Awake {
                    reason: AwakeReason::PolicyOff,
                    window: None,
                });
            }
            read_policy(db, agent)?
        }
        None => QuietPolicy::Auto,
    };
    let zone = memory::notebook_zone(db)?;
    let window = match policy {
        QuietPolicy::Off => {
            return Ok(QuietDecision::Awake {
                reason: AwakeReason::PolicyOff,
                window: None,
            });
        }
        QuietPolicy::Fixed(window) => Some((window, WindowSource::Configured)),
        QuietPolicy::Auto => {
            let buckets = load_recent_buckets(db, now_ms)?;
            infer_quiet_window(&buckets, &zone, now_ms).map(|w| (w, WindowSource::Learned))
        }
    };
    evaluate_window(db, window, &zone, now_ms, true)
}

/// Resolves the quiet window used to schedule `agent`'s steady heartbeat.
/// Returns `None` when `quiet_hours` is `"off"` (24-hour schedule).
pub(crate) fn resolve_heartbeat_window(
    db: &Connection,
    agent: AgentId,
    now_ms: i64,
) -> Result<Option<(HourWindow, WindowSource)>, PluginError> {
    match read_policy(db, agent)? {
        QuietPolicy::Off => Ok(None),
        QuietPolicy::Fixed(window) => Ok(Some((window, WindowSource::Configured))),
        QuietPolicy::Auto => {
            if main_agent(db)? == Some(agent) {
                let zone = memory::notebook_zone(db)?;
                let buckets = load_recent_buckets(db, now_ms)?;
                if let Some(learned) = infer_quiet_window(&buckets, &zone, now_ms) {
                    return Ok(Some((learned, WindowSource::Learned)));
                }
            }
            Ok(Some((
                DEFAULT_HEARTBEAT_QUIET,
                WindowSource::DefaultFallback,
            )))
        }
    }
}

/// Evaluates whether `agent`'s steady heartbeat should skip at `now_ms`.
/// Uses the live-awake override for the Host's main agent so chatting during
/// quiet hours lets background check-ins run naturally.
pub(crate) fn is_quiet_for_heartbeat(
    db: &Connection,
    agent: AgentId,
    now_ms: i64,
) -> Result<QuietDecision, PluginError> {
    let Some(window) = resolve_heartbeat_window(db, agent, now_ms)? else {
        return Ok(QuietDecision::Awake {
            reason: AwakeReason::PolicyOff,
            window: None,
        });
    };
    let is_main = main_agent(db)? == Some(agent);
    let zone = if is_main {
        memory::notebook_zone(db)?
    } else {
        crate::plugins::host::time::TimeSettings::zone_of(db, Some(agent))?
    };
    evaluate_window(db, Some(window), &zone, now_ms, is_main)
}

/// Human-readable one-line summary for the heartbeat prompt.
pub(crate) fn describe_for_prompt(db: &Connection, agent: AgentId, now_ms: i64) -> String {
    match resolve_heartbeat_window(db, agent, now_ms) {
        Ok(None) => "off".to_owned(),
        Ok(Some((window, source))) => format!("{} ({})", window.format_range(), source.label()),
        Err(error) => {
            renoa_telemetry::event(
                "renoa.host",
                "warn",
                "owner_rhythm_describe_failed",
                &serde_json::json!({ "agent_id": agent, "error": error.to_string() }),
            );
            "unavailable".to_owned()
        }
    }
}

fn evaluate_window(
    db: &Connection,
    window: Option<(HourWindow, WindowSource)>,
    zone: &TimeZone,
    now_ms: i64,
    allow_live_awake_override: bool,
) -> Result<QuietDecision, PluginError> {
    let Some((window, source)) = window else {
        return Ok(QuietDecision::Awake {
            reason: AwakeReason::InsufficientHistory,
            window: None,
        });
    };
    if allow_live_awake_override
        && let Some(last) = last_activity_ms(db, now_ms)?
        && now_ms >= last
        && now_ms.saturating_sub(last) < AWAKE_OVERRIDE_MS
    {
        return Ok(QuietDecision::Awake {
            reason: AwakeReason::RecentActivity,
            window: Some((window, source)),
        });
    }
    let at = Timestamp::from_millisecond(now_ms)
        .map_err(|error| PluginError::Invalid(format!("quiet hours timestamp: {error}")))?;
    let local_hour = u8::try_from(at.to_zoned(zone.clone()).hour())
        .map_err(|error| PluginError::Invalid(format!("quiet hours local hour: {error}")))?;
    if window.contains(local_hour) {
        Ok(QuietDecision::Quiet { window, source })
    } else {
        Ok(QuietDecision::Awake {
            reason: AwakeReason::OutsideQuietWindow,
            window: Some((window, source)),
        })
    }
}

fn read_policy(db: &Connection, agent: AgentId) -> Result<QuietPolicy, PluginError> {
    let stored = OwnerSettings::validate(settings::read_in(db, agent, HostPluginId::Owner)?)?;
    Ok(stored.quiet_hours())
}

fn load_recent_buckets(db: &Connection, now_ms: i64) -> Result<Vec<i64>, HostCatalogError> {
    let cutoff = now_ms.saturating_sub(INFERENCE_WINDOW_MS);
    let mut stmt = db.prepare_cached(
        "SELECT bucket_ms FROM host_owner_activity WHERE bucket_ms >= ?1 AND bucket_ms <= ?2",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![cutoff, now_ms], |row| {
            row.get::<_, i64>(0)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn last_activity_ms(db: &Connection, now_ms: i64) -> Result<Option<i64>, HostCatalogError> {
    Ok(db
        .query_row(
            "SELECT max(bucket_ms) FROM host_owner_activity WHERE bucket_ms <= ?1",
            [now_ms],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten())
}
