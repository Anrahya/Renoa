//! Persistence and atomic two-phase commit for `host_automation_checks`.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior, params};
use serde_json::Value;
use uuid::Uuid;

use super::{
    AutomationCheck, AutomationCheckStatus, CheckCommit, CheckEvaluation, CheckOutcome, DueCheck,
    MAX_CHECK_ERROR_BYTES, MAX_CONSECUTIVE_FAILURES, bound_utf8,
};
use crate::host::{
    automations::{
        AutomationError, AutomationRecord, AutomationSchedule, RunStatus, retention, runs, store,
    },
    catalog,
    feed::{self, RunEnded},
};

/// Whether `automation_id` has a check gate row in `host_automation_checks`.
pub(in crate::host::automations) fn is_checked(
    db: &Connection,
    automation_id: Uuid,
) -> Result<bool, AutomationError> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_automation_checks WHERE automation_id=?1)",
        [automation_id.to_string()],
        |row| row.get(0),
    )?)
}

/// Reads the live check status of `automation_id`, or `None` if it has no check.
pub(crate) fn status(
    db: &Connection,
    automation_id: Uuid,
) -> Result<Option<AutomationCheckStatus>, AutomationError> {
    Ok(db
        .query_row(
            "SELECT last_checked_ms, last_triggered_ms, consecutive_failures, last_error
             FROM host_automation_checks WHERE automation_id=?1",
            [automation_id.to_string()],
            |row| {
                let failures: i64 = row.get(2)?;
                Ok(AutomationCheckStatus {
                    last_checked_ms: row.get(0)?,
                    last_triggered_ms: row.get(1)?,
                    consecutive_failures: u32::try_from(failures.max(0)).unwrap_or(u32::MAX),
                    last_error: row.get(3)?,
                })
            },
        )
        .optional()?)
}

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
                automation_id, script, disarm_on_trigger, state_json,
                last_checked_ms, last_triggered_ms, consecutive_failures, last_error
             ) VALUES (?1, ?2, ?3, '{}', NULL, NULL, 0, NULL)
             ON CONFLICT(automation_id) DO UPDATE SET
                script = excluded.script,
                disarm_on_trigger = excluded.disarm_on_trigger,
                state_json = '{}',
                consecutive_failures = 0,
                last_error = NULL",
            params![id, check.script, check.disarm_on_trigger],
        )?;
        if old_enabled == Some(false) && record.spec.enabled {
            feed::resolve_automation_problem(tx, record.id, now_ms)?;
        }
    } else if old_enabled == Some(false) && record.spec.enabled {
        tx.execute(
            "UPDATE host_automation_checks
             SET disarm_on_trigger=?2, consecutive_failures=0, last_error=NULL
             WHERE automation_id=?1",
            params![id, check.disarm_on_trigger],
        )?;
        feed::resolve_automation_problem(tx, record.id, now_ms)?;
    } else {
        tx.execute(
            "UPDATE host_automation_checks SET disarm_on_trigger=?2 WHERE automation_id=?1",
            params![id, check.disarm_on_trigger],
        )?;
    }
    Ok(())
}

/// Selects the oldest due checked automation that is not already in flight and
/// has no pending run in `host_automation_runs`.
pub(in crate::host::automations) fn next_due_check(
    path: &Path,
    now_ms: i64,
    in_flight: &[Uuid],
) -> Result<Option<DueCheck>, AutomationError> {
    let db = catalog::open_verified(path)?;
    let mut statement = db.prepare(
        "SELECT a.id, a.agent_id, a.revision, a.next_due_ms,
                c.script, c.disarm_on_trigger, c.state_json,
                c.last_checked_ms, c.last_triggered_ms, a.schedule_json
         FROM host_automations a
         JOIN host_automation_checks c ON c.automation_id = a.id
         WHERE a.enabled = 1
           AND a.next_due_ms <= ?1
           AND NOT EXISTS (SELECT 1 FROM host_automation_deletions d WHERE d.automation_id = a.id)
           AND NOT EXISTS (SELECT 1 FROM host_automation_runs r WHERE r.automation_id = a.id AND r.output IS NULL)
         ORDER BY a.next_due_ms, a.id",
    )?;
    let mut rows = statement.query([now_ms])?;
    while let Some(row) = rows.next()? {
        let id_str: String = row.get(0)?;
        let Ok(automation_id) = Uuid::parse_str(&id_str) else {
            runs::report_unschedulable("automation_id", &id_str, "invalid automation UUID");
            continue;
        };
        if in_flight.contains(&automation_id) {
            continue;
        }
        let agent_str: String = row.get(1)?;
        let Ok(agent_uuid) = Uuid::parse_str(&agent_str) else {
            runs::report_unschedulable("automation_id", &id_str, "invalid agent UUID");
            continue;
        };
        let due_ms: i64 = row.get(3)?;
        let schedule_raw: String = row.get(9)?;
        let schedule_ok = match serde_json::from_str::<AutomationSchedule>(&schedule_raw) {
            Ok(schedule @ AutomationSchedule::Once { .. }) => schedule.due_label(due_ms).is_ok(),
            Ok(schedule @ AutomationSchedule::Cron { .. }) => schedule
                .next_after_with_min_gap(now_ms.max(due_ms), 1)
                .is_ok(),
            Err(_) => false,
        };
        if !schedule_ok {
            runs::report_unschedulable(
                "automation_id",
                &id_str,
                "stored schedule_json cannot be scheduled",
            );
            continue;
        }
        let state_raw: String = row.get(6)?;
        let Ok(state @ Value::Object(_)) = serde_json::from_str::<Value>(&state_raw) else {
            runs::report_unschedulable(
                "automation_id",
                &id_str,
                "stored check state_json is not a JSON object",
            );
            continue;
        };
        return Ok(Some(DueCheck {
            automation_id,
            agent_id: renoa_kernel::AgentId::from_uuid(agent_uuid),
            revision: row.get(2)?,
            due_ms,
            script: row.get(4)?,
            disarm_on_trigger: row.get(5)?,
            state,
            last_checked_ms: row.get(7)?,
            last_triggered_ms: row.get(8)?,
        }));
    }
    Ok(None)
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
    let id_str = record.id.to_string();

    let (commit, pruned) = match &eval.outcome {
        CheckOutcome::Sleep { state } => {
            // Publish the evaluation's own `now_ms` cutoff (not the later commit
            // timestamp) so time-window polling scripts never leave a gap.
            update_check_success(&tx, &id_str, state.as_ref(), eval.evaluated_at_ms, false)?;
            feed::resolve_automation_problem(&tx, record.id, now_ms)?;
            if is_once {
                disarm_record(&mut record)?;
            } else {
                record.next_due_ms = next_due_ms;
            }
            store::update_row_only(&tx, &record)?;
            (CheckCommit::Slept, None)
        }
        CheckOutcome::Wake { context, state } => {
            let run_id = crate::stable_id::stable_id(&format!(
                "renoa.automation.occurrence.v1:{}:{}:{}",
                record.id, record.revision, eval.due.due_ms
            ));
            let header = runs::submission_header(&record, Some(eval.due.due_ms), now_ms)?;
            let full = match context.as_ref() {
                Some(ctx) => {
                    let framed = super::eval::format_untrusted_context(ctx);
                    format!("{header}\n\n{framed}\n\n{}", record.spec.prompt)
                }
                None => format!("{header}\n\n{}", record.spec.prompt),
            };
            runs::insert_with_submission(
                &tx,
                &record,
                run_id,
                Some(eval.due.due_ms),
                now_ms,
                &full,
            )?;
            let pruned = retention::keep_newest(&tx, record.id)?;
            update_check_success(&tx, &id_str, state.as_ref(), eval.evaluated_at_ms, true)?;
            feed::resolve_automation_problem(&tx, record.id, now_ms)?;
            let disarmed = is_once || eval.due.disarm_on_trigger;
            if disarmed {
                disarm_record(&mut record)?;
            } else {
                record.next_due_ms = next_due_ms;
            }
            store::update_row_only(&tx, &record)?;
            (CheckCommit::Woke { run_id, disarmed }, pruned)
        }
        CheckOutcome::Failed { error } => commit_failure(
            &tx,
            &mut record,
            &id_str,
            eval.due.due_ms,
            now_ms,
            is_once,
            next_due_ms,
            error,
        )?,
    };

    tx.commit()?;
    retention::report(pruned);
    Ok(commit)
}

#[allow(clippy::too_many_arguments)]
fn commit_failure(
    tx: &Connection,
    record: &mut AutomationRecord,
    id_str: &str,
    due_ms: i64,
    now_ms: i64,
    is_once: bool,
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
