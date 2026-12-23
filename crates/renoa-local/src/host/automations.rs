use renoa_kernel::AgentId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{LocalHost, LocalHostError};

mod check;
mod control;
mod cron;
pub(crate) mod digest;
pub(crate) mod follow_up;
mod owned;
mod receipts;
mod result_tool;
mod results;
mod retention;
mod runs;
pub use check::{
    AutomationCheck, AutomationCheckStatus, CheckCommit, CheckEvaluation, CheckOutcome, DueCheck,
};
pub use control::{AutomationEnablement, AutomationRunRequest, HostAutomationControl};
pub use results::AutomationResultSummary;
mod schedule;
mod scheduler;
pub use scheduler::{AutomationScheduler, PluginRun, ScheduledRun};
pub(super) mod store;
#[cfg(test)]
mod tests;
mod tool;

/// Whether `command` identifies a recorded automation run (including plugin triggers).
pub(crate) fn is_run(
    db: &rusqlite::Connection,
    command: renoa_kernel::CommandId,
) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_automation_runs WHERE id = ?1)",
        [command.to_string()],
        |row| row.get(0),
    )
}

/// Host-owned timing: one absolute time, a cron expression read in a named
/// timezone, or a sub-minute checked interval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AutomationSchedule {
    Once {
        /// Absolute timestamp with an explicit UTC offset or Z.
        at: String,
    },
    Cron {
        /// Five fields, "minute hour day-of-month month weekday"; runs at
        /// least 5 minutes apart (or 1 minute apart when gated by `check`).
        expression: String,
        /// The IANA timezone the expression's times are read in.
        timezone: String,
    },
    Interval {
        /// Seconds between Host check evaluations (`5..=3600`); requires `check`.
        every_seconds: u32,
        /// Optional RFC-3339 cutoff timestamp (with UTC offset or Z) after
        /// which the watch automatically disarms.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<String>,
    },
}

/// A standing task for a persistent agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationSpec {
    pub agent_id: AgentId,
    pub name: String,
    pub prompt: String,
    pub schedule: AutomationSchedule,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<AutomationCheck>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRecord {
    pub id: Uuid,
    pub revision: i64,
    pub spec: AutomationSpec,
    pub next_due_ms: i64,
}

/// Revision-checked management shared by tools and other Host clients.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum AutomationMutation {
    Create {
        spec: AutomationSpec,
    },
    Update {
        id: Uuid,
        expected_revision: i64,
        spec: AutomationSpec,
    },
    SetEnabled {
        id: Uuid,
        expected_revision: i64,
        enabled: bool,
    },
    RunNow {
        id: Uuid,
    },
    Delete {
        id: Uuid,
        expected_revision: i64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRun {
    pub sequence: i64,
    pub id: Uuid,
    pub automation_id: Uuid,
    pub agent_id: AgentId,
    pub due_ms: i64,
    pub admitted_at_ms: i64,
    /// The message sent to the agent: a context line, then the standing task.
    /// It is fixed at admission, so a resubmission is the same command.
    pub submission: String,
    /// How the run ended; `None` while it is unfinished.
    pub result: Option<RunResult>,
}

/// A finished run's recorded result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunResult {
    pub status: RunStatus,
    /// The answer of a succeeded run, or why a run failed or was skipped.
    pub output: String,
    /// Tool calls that returned an error. `None` for a skipped run, which never
    /// executed, and for runs recorded before schema 37.
    pub failed_tool_calls: Option<u32>,
    /// When the Host recorded the result; `None` before schema 37.
    pub finished_at_ms: Option<i64>,
}

/// How a finished run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// The agent finished the task. Some of its tool calls may have failed.
    Succeeded,
    /// The run could not be sent, or its execution failed or was stopped.
    Failed,
    /// The run never executed: it was too late to be worth running, or its
    /// plugin said it was no longer due.
    Skipped,
}

impl RunStatus {
    const ALL: [Self; 3] = [Self::Succeeded, Self::Failed, Self::Skipped];

    /// The stored name, the same as the serialized one.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

impl rusqlite::types::FromSql for RunStatus {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        let stored = value.as_str()?;
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == stored)
            .ok_or_else(|| {
                rusqlite::types::FromSqlError::Other(
                    format!("unknown automation run status `{stored}`").into(),
                )
            })
    }
}

/// Where an executed run's result landed. Only the executor knows: a run goes
/// to the conversation its automation was created in while that conversation
/// has a task, and otherwise to the automation's own task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunLanding {
    /// The automation's own task, which nobody is in.
    OwnTask,
    /// A conversation, where the result already shows.
    Conversation,
}

/// How an executed run ended, as its executor reports it. Only the Host skips
/// a run, so an executor reports success or failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    /// The execution completed with `answer`, its last assistant message, in
    /// the task `landing` names.
    Succeeded {
        answer: String,
        failed_tool_calls: u32,
        landing: RunLanding,
    },
    /// The run could not be sent, or its execution failed or was stopped.
    Failed {
        reason: String,
        failed_tool_calls: u32,
    },
}

impl RunOutcome {
    #[must_use]
    pub const fn status(&self) -> RunStatus {
        match self {
            Self::Succeeded { .. } => RunStatus::Succeeded,
            Self::Failed { .. } => RunStatus::Failed,
        }
    }

    #[must_use]
    pub const fn failed_tool_calls(&self) -> u32 {
        match self {
            Self::Succeeded {
                failed_tool_calls, ..
            }
            | Self::Failed {
                failed_tool_calls, ..
            } => *failed_tool_calls,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AutomationError {
    #[error("invalid automation: {0}")]
    Invalid(String),
    #[error("automation was changed; read its current revision before updating")]
    Conflict,
    #[error("automation not found")]
    NotFound,
    #[error("this automation already has an admitted run")]
    Busy,
    #[error("automation operation was cancelled before commit")]
    Cancelled,
    #[error("this caller does not own the configured Host")]
    Forbidden,
    #[error(transparent)]
    Database(#[from] rusqlite::Error),
    #[error(transparent)]
    Catalog(#[from] super::catalog::HostCatalogError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Time(#[from] jiff::Error),
}

impl LocalHost {
    /// Applies a management operation once, retaining its exact result for replay.
    /// An agent manages its own automations; another agent's automations need the
    /// actor's stored selection to contain `agent_manage`.
    /// # Errors
    /// Rejects invalid targets, stale revisions, conflicting replay, or storage failures.
    pub async fn manage_automation(
        &self,
        actor: AgentId,
        operation: Uuid,
        mutation: AutomationMutation,
        now_ms: i64,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<AutomationRecord, LocalHostError> {
        self.manage_automation_from(actor, None, operation, mutation, now_ms, cancellation)
            .await
    }

    /// Applies a management operation an agent sent from one Host session. An
    /// automation the agent creates for itself runs in that session's
    /// conversation.
    pub(super) async fn manage_automation_from(
        &self,
        actor: AgentId,
        session: Option<renoa_kernel::SessionId>,
        operation: Uuid,
        mutation: AutomationMutation,
        now_ms: i64,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<AutomationRecord, LocalHostError> {
        let requests_check = matches!(
            &mutation,
            AutomationMutation::Create { spec } | AutomationMutation::Update { spec, .. }
                if spec.check.is_some()
        );
        if requests_check && self.config.code_mode.is_none() {
            return Err(AutomationError::Invalid(
                "checked automations require Code Mode (Monty worker) to be configured on this Host"
                    .to_owned(),
            )
            .into());
        }
        let database = self.config.database.clone();
        Ok(tokio::task::spawn_blocking(move || {
            store::mutate(
                &database,
                receipts::AutomationActor::Agent { id: actor, session },
                operation,
                mutation,
                now_ms,
                &cancellation,
            )
        })
        .await??)
    }

    /// Lists a bounded page of an agent's automations in stable ID order. Another
    /// agent's automations need the actor's stored selection to contain
    /// `agent_manage`.
    /// # Errors
    /// Rejects unauthorized targets and returns catalog and stored-data failures.
    pub async fn list_automations(
        &self,
        actor: AgentId,
        agent: AgentId,
        after: Option<Uuid>,
    ) -> Result<Vec<AutomationRecord>, LocalHostError> {
        let database = self.config.database.clone();
        Ok(tokio::task::spawn_blocking(move || {
            let db = super::catalog::open_verified(&database)?;
            store::authorize(&db, actor, agent)?;
            store::list(&db, agent, after)
        })
        .await??)
    }

    /// Reads one complete standing task for inspection or revision-checked
    /// editing. Another agent's automations need the actor's stored selection to
    /// contain `agent_manage`.
    /// # Errors
    /// Rejects unauthorized targets and returns an unknown automation or catalog
    /// failures.
    pub async fn automation(
        &self,
        actor: AgentId,
        id: Uuid,
    ) -> Result<AutomationRecord, LocalHostError> {
        let database = self.config.database.clone();
        Ok(tokio::task::spawn_blocking(move || {
            let db = super::catalog::open_verified(&database)?;
            let record = store::get(&db, id)?;
            store::authorize(&db, actor, record.spec.agent_id)?;
            Ok::<_, AutomationError>(record)
        })
        .await??)
    }

    /// Reads one automation together with its live check status (if checked).
    pub(super) async fn automation_with_check_status(
        &self,
        actor: AgentId,
        id: Uuid,
    ) -> Result<(AutomationRecord, Option<AutomationCheckStatus>), LocalHostError> {
        let database = self.config.database.clone();
        Ok(tokio::task::spawn_blocking(move || {
            let mut db = super::catalog::open_verified(&database)?;
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let record = store::get(&tx, id)?;
            store::authorize(&tx, actor, record.spec.agent_id)?;
            let status = check::query::status(&tx, id)?;
            Ok::<_, AutomationError>((record, status))
        })
        .await??)
    }

    /// Lists a bounded page of an agent's automations with live check status.
    pub(super) async fn list_automations_with_check_status(
        &self,
        actor: AgentId,
        agent: AgentId,
        after: Option<Uuid>,
    ) -> Result<Vec<(AutomationRecord, Option<AutomationCheckStatus>)>, LocalHostError> {
        let database = self.config.database.clone();
        Ok(tokio::task::spawn_blocking(move || {
            let mut db = super::catalog::open_verified(&database)?;
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            store::authorize(&tx, actor, agent)?;
            let records = store::list(&tx, agent, after)?;
            records
                .into_iter()
                .map(|record| {
                    let status = check::query::status(&tx, record.id)?;
                    Ok::<_, AutomationError>((record, status))
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .await??)
    }

    /// Reads completed results after a surface's durable delivery cursor.
    /// # Errors
    /// Returns catalog and stored-data failures.
    pub async fn completed_automation_runs(
        &self,
        after: i64,
    ) -> Result<Vec<AutomationRun>, LocalHostError> {
        let database = self.config.database.clone();
        Ok(tokio::task::spawn_blocking(move || runs::completed(&database, after)).await??)
    }
}

/// Schema 51: the mark that makes a one-time automation a follow-up.
pub(super) use follow_up::initialize as add_follow_ups;
pub(crate) use follow_up::note_now;
pub(super) use retention::{
    CONVERSATION_DELETIONS, RUN_INDEXES, Removed, purge_all_deleted, report as report_removed,
};
pub(super) use runs::SCHEDULER_TABLE;
pub(crate) use runs::{Throttle, delivering};
pub(super) use store::initialize;

/// `renoa.automations`' tools for one turn of `agent` in `session`.
pub(super) fn bindings(
    host: &std::sync::Arc<super::HostConfig>,
    agent: AgentId,
    session: renoa_kernel::SessionId,
    command: Option<renoa_kernel::CommandId>,
) -> [renoa_agent_loop::AgentToolBinding; 3] {
    [
        result_tool_binding(std::sync::Arc::clone(host), agent),
        tool::binding(std::sync::Arc::clone(host), agent, session, command),
        follow_up::binding(std::sync::Arc::clone(host), agent, session, command),
    ]
}

/// Pure read-only `automation_results` tool binding, shared by regular turns
/// and Host-evaluated automation checks so both compute the exact same tool
/// revision hash.
pub(crate) fn result_tool_binding(
    host: std::sync::Arc<super::HostConfig>,
    agent: AgentId,
) -> renoa_agent_loop::AgentToolBinding {
    result_tool::binding(host, agent)
}
