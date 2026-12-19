//! Persistence and atomic two-phase commit for `host_automation_checks`.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior, params};
use serde_json::Value;
use uuid::Uuid;

use super::{
    AutomationCheck, CheckCommit, CheckEvaluation, CheckOutcome, MAX_CHECK_ERROR_BYTES,
    MAX_CONSECUTIVE_FAILURES, bound_utf8, query::ExpiredCheck,
};
use crate::host::{
    automations::{
        AutomationError, AutomationRecord, AutomationSchedule, RunStatus, retention, runs, store,
    },
    catalog,
    feed::{self, RunEnded},
};

/// Synchronizes `host_automation_checks` when an automation is created or edited.
///
/// Editing `check.script` (or adding a new check) resets persisted `state_json`
/// and failure counters. Keeping the same script preserves `state_json`;
/// re-enabling a disabled automation clears prior failure counters so it starts
/// with a fresh strike budget.
pub(in crate::host::automations) fn sync_on_save(
    tx: &Connection,
    old_check: Option<&AutomationCheck>,
    old_enabled: Option<bool>,
    record: &AutomationRecord,
    now_ms: i64,
) -> Result<(), AutomationError> {
    let id = record.id.to_string();
    let Some(check) = &record.spec.check else {
        tx.execute(
            "DELETE FROM host_automation_checks WHERE automation_id=?1",
            [&id],
        )?;
        return Ok(());
    };
    let script_changed = old_check.is_none_or(|old| old.script != check.script);
    if script_changed {
        tx.execute(
            "INSERT INTO host_automation_checks(
                automation_id, script, disarm_on_trigger, cooldown_seconds, state_json,
                last_checked_ms, last_triggered_ms, consecutive_failures, last_error
             ) VALUES (?1, ?2, ?3, ?4, '{}', NULL, NULL, 0, NULL)
             ON CONFLICT(automation_id) DO UPDATE SET
                script = excluded.script,
                disarm_on_trigger = excluded.disarm_on_trigger,
                cooldown_seconds = excluded.cooldown_seconds,
                state_json = '{}',
                consecutive_failures = 0,
                last_error = NULL",
            params![
                id,
                check.script,
                check.disarm_on_trigger,
                i64::from(check.cooldown_seconds)
            ],
        )?;
        if old_enabled == Some(false) && record.spec.enabled {
            feed::resolve_automation_problem(tx, record.id, now_ms)?;
        }
    } else if old_enabled == Some(false) && record.spec.enabled {
        tx.execute(
            "UPDATE host_automation_checks
             SET disarm_on_trigger=?2, cooldown_seconds=?3, consecutive_failures=0, last_error=NULL
             WHERE automation_id=?1",
            params![
                id,
                check.disarm_on_trigger,
                i64::from(check.cooldown_seconds)
            ],
        )?;
        feed::resolve_automation_problem(tx, record.id, now_ms)?;
    } else {
        tx.execute(
            "UPDATE host_automation_checks
             SET disarm_on_trigger=?2, cooldown_seconds=?3
             WHERE automation_id=?1",
            params![
                id,
                check.disarm_on_trigger,
                i64::from(check.cooldown_seconds)
            ],
        )?;
    }
    Ok(())
}

/// Atomically disarms an `Interval` watch whose `until` cutoff passed before
/// evaluation (e.g. across node downtime), using the same revision/due CAS as
/// [`commit_check`].
pub(in crate::host::automations) fn disarm_expired(
    path: &Path,
    expired: ExpiredCheck,
    now_ms: i64,
) -> Result<bool, AutomationError> {
    let mut db = catalog::open_verified(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(mut record) =
        load_matching_armed(&tx, expired.automation_id, expired.revision, expired.due_ms)?
    else {
        return Ok(false);
    };
    if record
        .spec
        .schedule
        .until_ms()?
        .is_none_or(|cutoff| now_ms < cutoff)
    {
        return Ok(false);
    }
    disarm_record(&mut record)?;
    store::update_row_only(&tx, &record)?;
    tx.commit()?;
    Ok(true)
}

/// Atomically commits a completed [`CheckEvaluation`] under one `IMMEDIATE`
/// transaction, rejecting stale results if the automation changed while the
/// check was in flight.
pub(in crate::host::automations) fn commit_check(
    path: &Path,
    eval: &CheckEvaluation,
    now_ms: i64,
) -> Result<CheckCommit, AutomationError> {
    let mut db = catalog::open_verified(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(mut record) = load_matching_armed(
        &tx,
        eval.due.automation_id,
        eval.due.revision,
        eval.due.due_ms,
    )?
    else {
        return Ok(CheckCommit::Stale);
    };
    let is_once = matches!(record.spec.schedule, AutomationSchedule::Once { .. });
    // Advance from at least `eval.due.due_ms` so backward NTP clock skew while
    // a check is in flight can never re-schedule the same occurrence due_ms.
    let advance_from = now_ms.max(eval.due.due_ms);
    let next_due_ms = if is_once {
        record.next_due_ms
    } else {
        record
            .spec
            .schedule
            .next_after_with_min_gap(advance_from, record.spec.min_cron_gap_minutes())?
    };
    let expired = record
        .spec
        .schedule
        .until_ms()?
        .is_some_and(|cutoff| now_ms >= cutoff || next_due_ms >= cutoff);
    let id_str = record.id.to_string();

    let (commit, pruned) = match &eval.outcome {
        CheckOutcome::Sleep { state } => {
            // Publish the evaluation's own `now_ms` cutoff (not the later commit
            // timestamp) so time-window polling scripts never leave a gap.
            update_check_success(&tx, &id_str, state.as_ref(), eval.evaluated_at_ms, false)?;
            feed::resolve_automation_problem(&tx, record.id, now_ms)?;
            let disarmed = is_once || expired;
            if disarmed {
                disarm_record(&mut record)?;
            } else {
                record.next_due_ms = next_due_ms;
            }
            store::update_row_only(&tx, &record)?;
            (CheckCommit::Slept { disarmed }, None)
        }
        CheckOutcome::Wake { context, state } => commit_wake(
            &tx,
            &mut record,
            &id_str,
            eval,
            now_ms,
            is_once,
            expired,
            next_due_ms,
            context.as_ref(),
            state.as_ref(),
        )?,
        CheckOutcome::Failed { error } => commit_failure(
            &tx,
            &mut record,
            &id_str,
            eval.due.due_ms,
            now_ms,
            is_once,
            expired,
            next_due_ms,
            error,
        )?,
    };

    tx.commit()?;
    retention::report(pruned);
    Ok(commit)
}

#[allow(clippy::too_many_arguments)]
fn commit_wake(
    tx: &Connection,
    record: &mut AutomationRecord,
    id_str: &str,
    eval: &CheckEvaluation,
    now_ms: i64,
    is_once: bool,
    expired: bool,
    next_due_ms: i64,
    context: Option<&Value>,
    state: Option<&Value>,
) -> Result<(CheckCommit, Option<retention::Removed>), AutomationError> {
    if is_in_cooldown(tx, id_str, record, eval.evaluated_at_ms)? {
        update_check_success(tx, id_str, state, eval.evaluated_at_ms, false)?;
        feed::resolve_automation_problem(tx, record.id, now_ms)?;
        let disarmed = is_once || expired;
        if disarmed {
            disarm_record(record)?;
        } else {
            record.next_due_ms = next_due_ms;
        }
        store::update_row_only(tx, record)?;
        return Ok((CheckCommit::CooldownSuppressed { disarmed }, None));
    }
    let run_id = crate::stable_id::stable_id(&format!(
        "renoa.automation.occurrence.v1:{}:{}:{}",
        record.id, record.revision, eval.due.due_ms
    ));
    let header = runs::submission_header(record, Some(eval.due.due_ms), now_ms)?;
    let full = match context {
        Some(ctx) => {
            let framed = super::outcome::format_untrusted_context(ctx);
            format!("{header}\n\n{framed}\n\n{}", record.spec.prompt)
        }
        None => format!("{header}\n\n{}", record.spec.prompt),
    };
    runs::insert_with_submission(tx, record, run_id, Some(eval.due.due_ms), now_ms, &full)?;
    let pruned = retention::keep_newest(tx, record.id)?;
    update_check_success(tx, id_str, state, eval.evaluated_at_ms, true)?;
    feed::resolve_automation_problem(tx, record.id, now_ms)?;
    let disarmed = is_once || eval.due.disarm_on_trigger || expired;
    if disarmed {
        disarm_record(record)?;
    } else {
        record.next_due_ms = next_due_ms;
    }
    store::update_row_only(tx, record)?;
    Ok((CheckCommit::Woke { run_id, disarmed }, pruned))
}

fn is_in_cooldown(
    tx: &Connection,
    id_str: &str,
    record: &AutomationRecord,
    evaluated_at_ms: i64,
) -> Result<bool, AutomationError> {
    let cooldown_secs = record.spec.check.as_ref().map_or(0, |c| c.cooldown_seconds);
    if cooldown_secs == 0 {
        return Ok(false);
    }
    let last_triggered_ms: Option<i64> = tx.query_row(
        "SELECT last_triggered_ms FROM host_automation_checks WHERE automation_id=?1",
        [id_str],
        |row| row.get(0),
    )?;
    let cooldown_ms = i64::from(cooldown_secs) * 1_000;
    Ok(last_triggered_ms.is_some_and(|prev| evaluated_at_ms.saturating_sub(prev) < cooldown_ms))
}

#[allow(clippy::too_many_arguments)]
fn commit_failure(
    tx: &Connection,
    record: &mut AutomationRecord,
    id_str: &str,
    due_ms: i64,
    now_ms: i64,
    is_once: bool,
    expired: bool,
    next_due_ms: i64,
    error: &str,
) -> Result<(CheckCommit, Option<retention::Removed>), AutomationError> {
    let previous: i64 = tx.query_row(
        "SELECT consecutive_failures FROM host_automation_checks WHERE automation_id=?1",
        [id_str],
        |row| row.get(0),
    )?;
    let next_failures = u32::try_from(previous.max(0))
        .unwrap_or(u32::MAX)
        .saturating_add(1);
    let bounded = bound_utf8(error, MAX_CHECK_ERROR_BYTES);
    let paused = is_once || next_failures >= MAX_CONSECUTIVE_FAILURES;
    // Do not advance `last_checked_ms` on failure so the failed polling window
    // is re-examined once the watch recovers.
    tx.execute(
        "UPDATE host_automation_checks
         SET consecutive_failures=?2, last_error=?3
         WHERE automation_id=?1",
        params![id_str, i64::from(next_failures), bounded],
    )?;
    let pruned = if paused {
        let run_id = crate::stable_id::stable_id(&format!(
            "renoa.automation.occurrence.v1:{}:{}:{}",
            record.id, record.revision, due_ms
        ));
        let message = if is_once {
            format!("One-time automation check failed: {bounded}")
        } else {
            format!("Automation paused after {next_failures} consecutive check failures: {bounded}")
        };
        runs::insert_run(tx, record, run_id, Some(due_ms), now_ms)?;
        runs::record(tx, run_id, RunStatus::Failed, &message, Some(0), now_ms)?;
        feed::run_ended(tx, run_id, record.id, RunEnded::CheckPaused, now_ms)?;
        let pruned = retention::keep_newest(tx, record.id)?;
        disarm_record(record)?;
        pruned
    } else if expired {
        disarm_record(record)?;
        None
    } else {
        record.next_due_ms = next_due_ms;
        None
    };
    store::update_row_only(tx, record)?;
    Ok((
        CheckCommit::Failed {
            consecutive_failures: next_failures,
            paused,
        },
        pruned,
    ))
}

fn load_matching_armed(
    tx: &Connection,
    automation_id: Uuid,
    expected_revision: i64,
    expected_due_ms: i64,
) -> Result<Option<AutomationRecord>, AutomationError> {
    let id = automation_id.to_string();
    let Some(record) = tx
        .query_row(
            &format!(
                "{} WHERE a.id=?1
                   AND a.enabled = 1
                   AND a.revision = ?2
                   AND a.next_due_ms = ?3
                   AND c.automation_id IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM host_automation_deletions d WHERE d.automation_id = a.id)
                   AND NOT EXISTS (SELECT 1 FROM host_automation_runs r WHERE r.automation_id = a.id AND r.output IS NULL)",
                store::RECORD_SELECT
            ),
            params![id, expected_revision, expected_due_ms],
            store::record,
        )
        .optional()?
    else {
        return Ok(None);
    };
    Ok(Some(record))
}

fn update_check_success(
    tx: &Connection,
    id: &str,
    state: Option<&Value>,
    now_ms: i64,
    triggered: bool,
) -> Result<(), AutomationError> {
    let encoded_state = state.map(serde_json::to_string).transpose()?;
    match (encoded_state, triggered) {
        (Some(state_json), true) => {
            tx.execute(
                "UPDATE host_automation_checks
                 SET state_json=?2, last_checked_ms=?3, last_triggered_ms=?3,
                     consecutive_failures=0, last_error=NULL
                 WHERE automation_id=?1",
                params![id, state_json, now_ms],
            )?;
        }
        (Some(state_json), false) => {
            tx.execute(
                "UPDATE host_automation_checks
                 SET state_json=?2, last_checked_ms=?3,
                     consecutive_failures=0, last_error=NULL
                 WHERE automation_id=?1",
                params![id, state_json, now_ms],
            )?;
        }
        (None, true) => {
            tx.execute(
                "UPDATE host_automation_checks
                 SET last_checked_ms=?2, last_triggered_ms=?2,
                     consecutive_failures=0, last_error=NULL
                 WHERE automation_id=?1",
                params![id, now_ms],
            )?;
        }
        (None, false) => {
            tx.execute(
                "UPDATE host_automation_checks
                 SET last_checked_ms=?2, consecutive_failures=0, last_error=NULL
                 WHERE automation_id=?1",
                params![id, now_ms],
            )?;
        }
    }
    Ok(())
}

fn disarm_record(record: &mut AutomationRecord) -> Result<(), AutomationError> {
    if record.spec.enabled {
        record.spec.enabled = false;
        record.revision = record
            .revision
            .checked_add(1)
            .ok_or(AutomationError::Conflict)?;
    }
    Ok(())
}
