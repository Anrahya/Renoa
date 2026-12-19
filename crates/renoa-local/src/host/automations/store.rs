use super::{
    AutomationError, AutomationMutation, AutomationRecord, AutomationSchedule, AutomationSpec,
    receipts::AutomationActor,
};
use crate::{host::catalog, plugins::host::triggers::PLUGIN_OWNED};
use renoa_kernel::AgentId;
use rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior, params};
use std::path::Path;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(in crate::host) fn initialize(tx: &Transaction<'_>) -> Result<(), catalog::HostCatalogError> {
    tx.execute_batch("CREATE TABLE IF NOT EXISTS host_automations (
        id TEXT PRIMARY KEY, agent_id TEXT NOT NULL REFERENCES host_agents(agent_id),
        name TEXT NOT NULL, prompt TEXT NOT NULL, schedule_json TEXT NOT NULL CHECK(json_valid(schedule_json)),
        enabled INTEGER NOT NULL CHECK(enabled IN(0,1)), revision INTEGER NOT NULL CHECK(revision>0), next_due_ms INTEGER NOT NULL,
        origin_session_id TEXT
    ) STRICT;
    CREATE TABLE IF NOT EXISTS host_automation_deletions (automation_id TEXT PRIMARY KEY REFERENCES host_automations(id)) STRICT;
    CREATE TABLE IF NOT EXISTS host_automation_mutations (
        operation_id TEXT PRIMARY KEY, actor_id TEXT NOT NULL REFERENCES host_agents(agent_id),
        request_json TEXT NOT NULL, result_json TEXT NOT NULL
    ) STRICT;
    CREATE TABLE IF NOT EXISTS host_automation_runs (
        sequence INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
        automation_id TEXT NOT NULL REFERENCES host_automations(id), agent_id TEXT NOT NULL REFERENCES host_agents(agent_id),
        due_ms INTEGER NOT NULL, admitted_at_ms INTEGER NOT NULL, submission TEXT NOT NULL, output TEXT,
        status TEXT CHECK(status IN ('succeeded','failed','skipped')),
        failed_tool_calls INTEGER CHECK(failed_tool_calls >= 0), finished_at_ms INTEGER
    ) STRICT;
    CREATE INDEX IF NOT EXISTS host_automation_pending ON host_automation_runs(sequence) WHERE output IS NULL;
    UPDATE host_metadata SET schema_version=16 WHERE singleton=1;")?;
    tx.execute_batch(super::runs::SCHEDULER_TABLE)?;
    tx.execute_batch(super::retention::RUN_INDEXES)?;
    tx.execute_batch(super::retention::CONVERSATION_DELETIONS)?;
    super::follow_up::initialize(tx)?;
    tx.execute_batch(catalog::automation_checks::CHECKS_TABLE)?;
    super::receipts::initialize(tx)
}

pub(super) fn active(cancellation: &CancellationToken) -> Result<(), AutomationError> {
    if cancellation.is_cancelled() {
        Err(AutomationError::Cancelled)
    } else {
        Ok(())
    }
}

pub(super) fn mutate(
    path: &Path,
    actor: AutomationActor,
    operation: Uuid,
    mutation: AutomationMutation,
    now_ms: i64,
    cancellation: &CancellationToken,
) -> Result<AutomationRecord, AutomationError> {
    active(cancellation)?;
    let mut db = catalog::open_verified(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    active(cancellation)?;
    let request = serde_json::to_string(&mutation)?;
    if let Some(record) = actor.replay(&tx, operation, &request)? {
        return Ok(record);
    }
    let deleting = matches!(mutation, AutomationMutation::Delete { .. });
    let record = match mutation {
        AutomationMutation::Create { spec } => create(&tx, actor, operation, spec, now_ms)?,
        AutomationMutation::Update {
            id,
            expected_revision,
            spec,
        } => {
            let old = get(&tx, id)?;
            actor.authorize(&tx, old.spec.agent_id)?;
            let record = updated_record(&old, expected_revision, spec, now_ms)?;
            save_with_check(&tx, Some(&old), &record, false, now_ms)?;
            record
        }
        AutomationMutation::SetEnabled {
            id,
            expected_revision,
            enabled,
        } => {
            let old = get(&tx, id)?;
            actor.authorize(&tx, old.spec.agent_id)?;
            let mut spec = old.spec.clone();
            spec.enabled = enabled;
            let record = updated_record(&old, expected_revision, spec, now_ms)?;
            save_with_check(&tx, Some(&old), &record, false, now_ms)?;
            record
        }
        AutomationMutation::Delete {
            id,
            expected_revision,
        } => {
            let mut record = get(&tx, id)?;
            actor.authorize(&tx, record.spec.agent_id)?;
            if record.revision != expected_revision {
                return Err(AutomationError::Conflict);
            }
            record.spec.enabled = false;
            record.revision = record
                .revision
                .checked_add(1)
                .ok_or(AutomationError::Conflict)?;
            save(&tx, &record, false)?;
            tx.execute(
                "INSERT INTO host_automation_deletions(automation_id) VALUES(?1)",
                [id.to_string()],
            )?;
            record
        }
        AutomationMutation::RunNow { id } => {
            let mut record = get(&tx, id)?;
            actor.authorize(&tx, record.spec.agent_id)?;
            if now_ms < 0 {
                return Err(AutomationError::Invalid(
                    "invalid occurrence time".to_owned(),
                ));
            }
            if pending_for(&tx, id)? {
                return Err(AutomationError::Busy);
            }
            super::runs::insert_run(&tx, &record, operation, None, now_ms)?;
            disarm_once(&mut record)?;
            save(&tx, &record, false)?;
            record
        }
    };
    active(cancellation)?;
    actor.save(&tx, operation, &request, &record)?;
    // A deletion with no run in flight removes the automation's data now,
    // its own receipt included; otherwise its last run's finish does.
    let purged = deleting.then(|| super::retention::purge_deleted(&tx, record.id));
    let purged = purged.transpose()?.flatten();
    tx.commit()?;
    super::retention::report(purged);
    Ok(record)
}

/// Creates `spec` as automation `operation`, returning to the conversation
/// `actor` created it from when it is the actor's own.
pub(super) fn create(
    tx: &Transaction<'_>,
    actor: AutomationActor,
    operation: Uuid,
    spec: AutomationSpec,
    now_ms: i64,
) -> Result<AutomationRecord, AutomationError> {
    spec.validate(now_ms)?;
    actor.authorize(tx, spec.agent_id)?;
    let origin = actor.origin_for(spec.agent_id);
    let record = AutomationRecord {
        id: operation,
        revision: 1,
        next_due_ms: spec.schedule.first_due_with_min_gap(
            now_ms,
            spec.enabled,
            spec.min_cron_gap_minutes(),
        )?,
        spec,
    };
    save_with_check(tx, None, &record, true, now_ms)?;
    if let Some(session) = origin {
        tx.execute(
            "UPDATE host_automations SET origin_session_id=?2 WHERE id=?1",
            params![record.id.to_string(), session.to_string()],
        )?;
    }
    Ok(record)
}

pub(super) fn updated_record(
    old: &AutomationRecord,
    expected_revision: i64,
    spec: AutomationSpec,
    now_ms: i64,
) -> Result<AutomationRecord, AutomationError> {
    revised(old, expected_revision, spec, now_ms, |spec| {
        spec.schedule
            .first_due_with_min_gap(now_ms, spec.enabled, spec.min_cron_gap_minutes())
    })
}

/// [`updated_record`] for a plugin's trigger, whose one-time schedule may be
/// due already: its plugin set the time, and its run runs however late.
pub(super) fn updated_trigger(
    old: &AutomationRecord,
    spec: AutomationSpec,
    now_ms: i64,
) -> Result<AutomationRecord, AutomationError> {
    revised(old, old.revision, spec, now_ms, |spec| {
        spec.schedule
            .next_after_with_min_gap(now_ms, spec.min_cron_gap_minutes())
    })
}

fn revised(
    old: &AutomationRecord,
    expected_revision: i64,
    spec: AutomationSpec,
    now_ms: i64,
    first_due: impl FnOnce(&AutomationSpec) -> Result<i64, AutomationError>,
) -> Result<AutomationRecord, AutomationError> {
    if old.revision != expected_revision || old.spec.agent_id != spec.agent_id {
        return Err(AutomationError::Conflict);
    }
    spec.validate(now_ms)?;
    let next_due_ms = if old.spec.schedule == spec.schedule && old.spec.enabled == spec.enabled {
        old.next_due_ms
    } else {
        first_due(&spec)?
    };
    Ok(AutomationRecord {
        id: old.id,
        revision: old
            .revision
            .checked_add(1)
            .ok_or(AutomationError::Conflict)?,
        spec,
        next_due_ms,
    })
}

// Disarming and admitting share a transaction. Bump the revision so an edit
// based on the armed state cannot accidentally re-arm a consumed occurrence.
pub(super) fn disarm_once(record: &mut AutomationRecord) -> Result<bool, AutomationError> {
    if !matches!(record.spec.schedule, AutomationSchedule::Once { .. }) {
        return Ok(false);
    }
    if record.spec.enabled {
        record.spec.enabled = false;
        record.revision = record
            .revision
            .checked_add(1)
            .ok_or(AutomationError::Conflict)?;
    }
    Ok(true)
}

pub(super) fn authorize(
    db: &Connection,
    actor: AgentId,
    target: AgentId,
) -> Result<(), AutomationError> {
    if actor == target {
        return Ok(());
    }
    let manages_agents = crate::plugins::host::state::enabled_in(
        db,
        actor,
        crate::plugins::host::HostPluginId::Agents,
    )?;
    if manages_agents {
        Ok(())
    } else {
        Err(AutomationError::Invalid(format!(
            "an agent needs the enabled `{}` plugin to manage another agent's automations",
            "renoa.agents"
        )))
    }
}

/// Inserts an automation inside a caller's existing transaction.
///
/// Agent creation uses this so the agent, its capability rows, its receipt, and
/// its first automation commit together or not at all. Authorization is inherent:
/// the caller is creating the agent the automation belongs to.
pub(in crate::host) fn insert_first_automation(
    transaction: &Transaction<'_>,
    id: Uuid,
    spec: AutomationSpec,
    now_ms: i64,
) -> Result<AutomationRecord, AutomationError> {
    spec.validate(now_ms)?;
    let record = AutomationRecord {
        id,
        revision: 1,
        next_due_ms: spec.schedule.first_due_with_min_gap(
            now_ms,
            spec.enabled,
            spec.min_cron_gap_minutes(),
        )?,
        spec,
    };
    save_with_check(transaction, None, &record, true, now_ms)?;
    Ok(record)
}

pub(super) const RECORD_SELECT: &str = "SELECT a.id,a.agent_id,a.name,a.prompt,a.schedule_json,a.enabled,a.revision,a.next_due_ms,c.script,c.disarm_on_trigger,c.cooldown_seconds FROM host_automations a LEFT JOIN host_automation_checks c ON c.automation_id=a.id";

fn save_with_check(
    tx: &rusqlite::Connection,
    old: Option<&AutomationRecord>,
    r: &AutomationRecord,
    create: bool,
    now_ms: i64,
) -> Result<(), AutomationError> {
    save(tx, r, create)?;
    super::check::store::sync_on_save(
        tx,
        old.and_then(|o| o.spec.check.as_ref()),
        old.map(|o| o.spec.enabled),
        r,
        now_ms,
    )
}

pub(super) fn update_row_only(
    tx: &rusqlite::Connection,
    r: &AutomationRecord,
) -> Result<(), AutomationError> {
    save(tx, r, false)
}

pub(super) fn save(
    tx: &rusqlite::Connection,
    r: &AutomationRecord,
    create: bool,
) -> Result<(), AutomationError> {
    let sql = if create {
        "INSERT INTO host_automations(id,agent_id,name,prompt,schedule_json,enabled,revision,next_due_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)"
    } else {
        "UPDATE host_automations SET agent_id=?2,name=?3,prompt=?4,schedule_json=?5,enabled=?6,revision=?7,next_due_ms=?8 WHERE id=?1"
    };
    tx.execute(
        sql,
        params![
            r.id.to_string(),
            r.spec.agent_id.to_string(),
            r.spec.name,
            r.spec.prompt,
            serde_json::to_string(&r.spec.schedule)?,
            r.spec.enabled,
            r.revision,
            r.next_due_ms
        ],
    )?;
    Ok(())
}

pub(super) fn record(row: &rusqlite::Row<'_>) -> rusqlite::Result<AutomationRecord> {
    let check = match (
        row.get::<_, Option<String>>(8)?,
        row.get::<_, Option<bool>>(9)?,
        row.get::<_, Option<i64>>(10)?,
    ) {
        (Some(script), Some(disarm_on_trigger), Some(cooldown_raw)) => {
            let cooldown_seconds = u32::try_from(cooldown_raw).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    10,
                    rusqlite::types::Type::Integer,
                    Box::new(error),
                )
            })?;
            Some(super::AutomationCheck {
                script,
                disarm_on_trigger,
                cooldown_seconds,
            })
        }
        (None, None, None) => None,
        _ => {
            return Err(rusqlite::Error::FromSqlConversionFailure(
                8,
                rusqlite::types::Type::Text,
                "host_automation_checks row has incomplete check columns".into(),
            ));
        }
    };
    Ok(AutomationRecord {
        id: parse(row, 0)?,
        spec: AutomationSpec {
            agent_id: AgentId::from_uuid(parse(row, 1)?),
            name: row.get(2)?,
            prompt: row.get(3)?,
            schedule: json_column(row, 4)?,
            enabled: row.get(5)?,
            check,
        },
        revision: row.get(6)?,
        next_due_ms: row.get(7)?,
    })
}
pub(super) fn parse(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Uuid> {
    let value: String = row.get(index)?;
    Uuid::parse_str(&value).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}
fn json_column<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<T> {
    let value: String = row.get(index)?;
    serde_json::from_str(&value).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}
/// One automation an agent or the owner may read and change: not deleted,
/// and not a plugin's.
pub(super) fn get(db: &Connection, id: Uuid) -> Result<AutomationRecord, AutomationError> {
    db.query_row(
        &format!(
            "{RECORD_SELECT} WHERE a.id=?1 AND NOT EXISTS(SELECT 1 FROM host_automation_deletions WHERE automation_id=a.id) AND a.id NOT IN ({PLUGIN_OWNED})"
        ),
        [id.to_string()],
        record,
    )
    .optional()?
    .ok_or(AutomationError::NotFound)
}
/// Any stored automation, a plugin's included.
pub(super) fn stored(
    db: &Connection,
    id: Uuid,
) -> Result<Option<AutomationRecord>, AutomationError> {
    Ok(db
        .query_row(
            &format!("{RECORD_SELECT} WHERE a.id=?1"),
            [id.to_string()],
            record,
        )
        .optional()?)
}
pub(super) fn list(
    db: &Connection,
    agent: AgentId,
    after: Option<Uuid>,
) -> Result<Vec<AutomationRecord>, AutomationError> {
    let mut query = db.prepare(&format!(
        "{RECORD_SELECT} WHERE a.agent_id=?1 AND a.id>?2 AND NOT EXISTS(SELECT 1 FROM host_automation_deletions WHERE automation_id=a.id) AND a.id NOT IN ({PLUGIN_OWNED}) ORDER BY a.id LIMIT 20"
    ))?;
    Ok(query
        .query_map(
            params![
                agent.to_string(),
                after.map_or_else(String::new, |id| id.to_string())
            ],
            record,
        )?
        .collect::<Result<Vec<_>, _>>()?)
}
fn pending_for(db: &Connection, id: Uuid) -> Result<bool, AutomationError> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_automation_runs WHERE automation_id=?1 AND output IS NULL)",
        [id.to_string()],
        |row| row.get(0),
    )?)
}
/// Sets the conversation `automation`'s admitted run goes to: `origin`, or
/// else one of the automation's own.
pub(super) fn set_origin(
    tx: &Connection,
    automation: Uuid,
    origin: Option<Uuid>,
) -> Result<(), AutomationError> {
    tx.execute(
        "UPDATE host_automations SET origin_session_id=?2 WHERE id=?1",
        params![
            automation.to_string(),
            origin.map(|session| session.to_string())
        ],
    )?;
    Ok(())
}
/// The Host session an automation's runs go to: the one it was created in,
/// when its own agent created it from one, or the one a reminder's admitted
/// run was set to. Deleted automations keep theirs, so an admitted run still
/// returns to its conversation.
pub(super) fn origin(db: &Connection, automation: Uuid) -> Result<Option<Uuid>, AutomationError> {
    let value: Option<String> = db.query_row(
        "SELECT origin_session_id FROM host_automations WHERE id=?1",
        [automation.to_string()],
        |row| row.get(0),
    )?;
    value
        .map(|value| {
            Uuid::parse_str(&value).map_err(|error| {
                AutomationError::Invalid(format!("stored origin session: {error}"))
            })
        })
        .transpose()
}
