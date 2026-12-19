//! Read-only selection and status queries for `host_automation_checks`.

use rusqlite::{Connection, OptionalExtension as _};
use serde_json::Value;
use uuid::Uuid;

use super::{AutomationCheckStatus, DueCheck};
use crate::host::automations::{AutomationError, AutomationSchedule, runs};

/// One due `Interval` check whose `until` cutoff has already passed and must
/// be disarmed without evaluating its script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::host::automations) struct ExpiredCheck {
    pub(in crate::host::automations) automation_id: Uuid,
    pub(in crate::host::automations) revision: i64,
    pub(in crate::host::automations) due_ms: i64,
}

/// Outcome of scanning `host_automation_checks` for the next due check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::host::automations) enum NextCheck {
    None,
    Due(DueCheck),
    Expired(ExpiredCheck),
}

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

/// Selects the oldest due checked automation not already in flight and with no
/// pending run in `host_automation_runs`, surfacing expired `Interval` watches
/// so the scheduler disarms them without running stale checks.
pub(in crate::host::automations) fn next_due_check_on(
    db: &Connection,
    now_ms: i64,
    in_flight: &[Uuid],
) -> Result<NextCheck, AutomationError> {
    let mut statement = db.prepare_cached(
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
        let revision: i64 = row.get(2)?;
        let due_ms: i64 = row.get(3)?;
        let schedule_raw: String = row.get(9)?;
        let Ok(schedule) = serde_json::from_str::<AutomationSchedule>(&schedule_raw) else {
            runs::report_unschedulable(
                "automation_id",
                &id_str,
                "stored schedule_json cannot be scheduled",
            );
            continue;
        };
        let schedule_ok = match &schedule {
            AutomationSchedule::Once { .. } => schedule.due_label(due_ms).is_ok(),
            AutomationSchedule::Cron { .. } => schedule
                .next_after_with_min_gap(now_ms.max(due_ms), 1)
                .is_ok(),
            AutomationSchedule::Interval { .. } => {
                schedule
                    .next_after_with_min_gap(now_ms.max(due_ms), 1)
                    .is_ok()
                    && schedule.until_ms().is_ok()
            }
        };
        if !schedule_ok {
            runs::report_unschedulable(
                "automation_id",
                &id_str,
                "stored schedule_json cannot be scheduled",
            );
            continue;
        }
        if let Ok(Some(cutoff_ms)) = schedule.until_ms()
            && now_ms >= cutoff_ms
        {
            return Ok(NextCheck::Expired(ExpiredCheck {
                automation_id,
                revision,
                due_ms,
            }));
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
        return Ok(NextCheck::Due(DueCheck {
            automation_id,
            agent_id: renoa_kernel::AgentId::from_uuid(agent_uuid),
            revision,
            due_ms,
            script: row.get(4)?,
            disarm_on_trigger: row.get(5)?,
            state,
            last_checked_ms: row.get(7)?,
            last_triggered_ms: row.get(8)?,
        }));
    }
    Ok(NextCheck::None)
}

/// Returns the earliest `next_due_ms` across armed checked automations not in
/// `in_flight` and without a pending run, so the check poll loop can wake on
/// sub-second boundaries without busy-polling.
pub(in crate::host::automations) fn next_check_due_ms_on(
    db: &Connection,
    in_flight: &[Uuid],
) -> Result<Option<i64>, AutomationError> {
    let mut statement = db.prepare_cached(
        "SELECT a.id, a.next_due_ms
         FROM host_automations a
         JOIN host_automation_checks c ON c.automation_id = a.id
         WHERE a.enabled = 1
           AND NOT EXISTS (SELECT 1 FROM host_automation_deletions d WHERE d.automation_id = a.id)
           AND NOT EXISTS (SELECT 1 FROM host_automation_runs r WHERE r.automation_id = a.id AND r.output IS NULL)
         ORDER BY a.next_due_ms, a.id",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id_str: String = row.get(0)?;
        let Ok(automation_id) = Uuid::parse_str(&id_str) else {
            continue;
        };
        if in_flight.contains(&automation_id) {
            continue;
        }
        return Ok(Some(row.get(1)?));
    }
    Ok(None)
}
