use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::{
    AgentId, Checkpoint, Command, EffectBatchId, Kernel, KernelError, OperationId,
    OperationOutcome, RuntimeManifest, SessionId,
    admission::{parse_agent_id, parse_command_id, parse_operation_id},
    effect_store::parse_effect_batch_id,
    operation_phase::OperationPhase,
    runtime::require_compatible_checkpoint,
    schema::{json_error, sqlite_error},
};

pub(crate) struct ActiveOperation {
    pub(crate) agent_id: AgentId,
    pub(crate) operation_id: OperationId,
    pub(crate) command: Command,
    pub(crate) manifest: RuntimeManifest,
    pub(crate) checkpoint: Option<Checkpoint>,
    pub(crate) transition_version: i64,
    pub(crate) phase: OperationPhase,
    pub(crate) current_effect_batch_id: Option<EffectBatchId>,
    pub(crate) input_effect_batch_id: Option<EffectBatchId>,
    pub(crate) newly_activated: bool,
}

pub(crate) struct StoredOperation {
    pub(crate) command: Command,
    pub(crate) phase: OperationPhase,
    pub(crate) transition_version: i64,
    pub(crate) manifest: Option<RuntimeManifest>,
    pub(crate) checkpoint: Option<Checkpoint>,
    pub(crate) current_effect_batch_id: Option<EffectBatchId>,
    pub(crate) input_effect_batch_id: Option<EffectBatchId>,
    pub(crate) outcome: Option<OperationOutcome>,
}

pub(crate) struct StoredOperationRow {
    command_id: String,
    command_json: String,
    phase: String,
    state_version: i64,
    transition_version: i64,
    manifest_json: Option<String>,
    checkpoint_json: Option<String>,
    current_effect_batch_id: Option<String>,
    input_effect_batch_id: Option<String>,
    outcome_json: Option<String>,
}

impl StoredOperationRow {
    pub(crate) fn read(row: &rusqlite::Row<'_>, offset: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            command_id: row.get(offset)?,
            command_json: row.get(offset + 1)?,
            phase: row.get(offset + 2)?,
            state_version: row.get(offset + 3)?,
            transition_version: row.get(offset + 4)?,
            manifest_json: row.get(offset + 5)?,
            checkpoint_json: row.get(offset + 6)?,
            current_effect_batch_id: row.get(offset + 7)?,
            input_effect_batch_id: row.get(offset + 8)?,
            outcome_json: row.get(offset + 9)?,
        })
    }

    pub(crate) fn decode(self) -> Result<StoredOperation, KernelError> {
        require_state_version(self.state_version)?;
        let command: Command = serde_json::from_str(&self.command_json).map_err(json_error)?;
        if command.command_id() != parse_command_id(&self.command_id)? {
            return Err(KernelError::Corrupt(
                "operation command identity differs from stored content".to_owned(),
            ));
        }
        let manifest = self
            .manifest_json
            .map(|value| serde_json::from_str(&value).map_err(json_error))
            .transpose()?;
        let checkpoint = self
            .checkpoint_json
            .map(|value| serde_json::from_str(&value).map_err(json_error))
            .transpose()?;
        if let Some(manifest) = manifest.as_ref() {
            require_compatible_checkpoint(manifest, checkpoint.as_ref())?;
        } else if checkpoint.is_some() {
            return Err(KernelError::Corrupt(
                "operation checkpoint has no runtime manifest".to_owned(),
            ));
        }
        Ok(StoredOperation {
            command,
            phase: OperationPhase::from_database(&self.phase)?,
            transition_version: self.transition_version,
            manifest,
            checkpoint,
            current_effect_batch_id: self
                .current_effect_batch_id
                .map(|value| parse_effect_batch_id(&value))
                .transpose()?,
            input_effect_batch_id: self
                .input_effect_batch_id
                .map(|value| parse_effect_batch_id(&value))
                .transpose()?,
            outcome: self
                .outcome_json
                .map(|value| serde_json::from_str(&value).map_err(json_error))
                .transpose()?,
        })
    }
}

pub(crate) fn load_operation(
    connection: &rusqlite::Connection,
    session_id: SessionId,
    operation_id: OperationId,
) -> Result<Option<StoredOperation>, KernelError> {
    connection
        .query_row(
            "SELECT o.command_id, c.content_json, o.phase, o.state_version,
                    o.transition_version, o.manifest_json, o.checkpoint_json,
                    o.current_effect_batch_id, o.input_effect_batch_id, o.outcome_json
             FROM operations AS o
             JOIN commands AS c
               ON c.session_id = o.session_id AND c.command_id = o.command_id
             WHERE o.session_id = ?1 AND o.operation_id = ?2",
            params![session_id.to_string(), operation_id.to_string()],
            |row| StoredOperationRow::read(row, 0),
        )
        .optional()
        .map_err(sqlite_error)?
        .map(StoredOperationRow::decode)
        .transpose()
}

pub(crate) fn require_state_version(version: i64) -> Result<(), KernelError> {
    let supported = crate::schema::OPERATION_STATE_VERSION;
    match version.cmp(&i64::from(supported)) {
        std::cmp::Ordering::Equal => Ok(()),
        std::cmp::Ordering::Greater => Err(KernelError::UnsupportedStateVersion {
            found: u32::try_from(version).unwrap_or(u32::MAX),
            supported,
        }),
        std::cmp::Ordering::Less => Err(KernelError::Corrupt(format!(
            "invalid operation state version {version}"
        ))),
    }
}

impl Kernel {
    pub(crate) fn activate(
        &self,
        session_id: SessionId,
        manifest: &RuntimeManifest,
    ) -> Result<Option<ActiveOperation>, KernelError> {
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
            let (agent_id, active_id) = transaction
                .query_row(
                    "SELECT agent_id, active_operation_id FROM sessions WHERE session_id = ?1",
                    [session_id.to_string()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                )
                .optional()
                .map_err(sqlite_error)?
                .ok_or(KernelError::SessionNotFound(session_id))?;
            let agent_id = parse_agent_id(&agent_id)?;
            let (operation_id, newly_activated) = if let Some(active_id) = active_id {
                (parse_operation_id(&active_id)?, false)
            } else {
                let queued = transaction
                    .query_row(
                        "SELECT operation_id FROM operations
                         WHERE session_id = ?1 AND phase = 'queued'
                         ORDER BY position LIMIT 1",
                        [session_id.to_string()],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(sqlite_error)?;
                let Some(queued) = queued else {
                    transaction.commit().map_err(sqlite_error)?;
                    return Ok(None);
                };
                let operation_id = parse_operation_id(&queued)?;
                let manifest_json = serde_json::to_string(manifest).map_err(json_error)?;
                let changed = transaction
                    .execute(
                        "UPDATE operations
                         SET phase = 'need_decision', manifest_json = ?2,
                             transition_version = transition_version + 1
                         WHERE operation_id = ?1 AND phase = 'queued'
                             AND manifest_json IS NULL",
                        params![operation_id.to_string(), manifest_json],
                    )
                    .map_err(sqlite_error)?;
                if changed != 1 {
                    return Err(KernelError::Corrupt(
                        "operation activation compare-and-set failed".to_owned(),
                    ));
                }
                let changed = transaction
                    .execute(
                        "UPDATE sessions SET active_operation_id = ?2
                         WHERE session_id = ?1 AND active_operation_id IS NULL",
                        params![session_id.to_string(), operation_id.to_string()],
                    )
                    .map_err(sqlite_error)?;
                if changed != 1 {
                    return Err(KernelError::Corrupt(
                        "session activation compare-and-set failed".to_owned(),
                    ));
                }
                (operation_id, true)
            };
            let mut active = load_active_query(&transaction, agent_id, session_id, operation_id)?;
            active.newly_activated = newly_activated;
            transaction.commit().map_err(sqlite_error)?;
            Ok(Some(active))
        })
    }

    pub(crate) fn load_active(
        &self,
        session_id: SessionId,
        operation_id: OperationId,
    ) -> Result<ActiveOperation, KernelError> {
        self.database.with_connection(|connection| {
            let agent_id = connection
                .query_row(
                    "SELECT agent_id FROM sessions
                     WHERE session_id = ?1 AND active_operation_id = ?2",
                    params![session_id.to_string(), operation_id.to_string()],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(sqlite_error)?
                .ok_or_else(|| {
                    KernelError::Corrupt("active operation pointer changed".to_owned())
                })?;
            load_active_query(
                connection,
                parse_agent_id(&agent_id)?,
                session_id,
                operation_id,
            )
        })
    }
}

fn load_active_query(
    connection: &rusqlite::Connection,
    agent_id: AgentId,
    session_id: SessionId,
    operation_id: OperationId,
) -> Result<ActiveOperation, KernelError> {
    let stored = load_operation(connection, session_id, operation_id)?
        .ok_or_else(|| KernelError::Corrupt("active operation is missing".to_owned()))?;
    if stored.outcome.is_some() {
        return Err(KernelError::Corrupt(
            "active operation carries a terminal outcome".to_owned(),
        ));
    }
    let manifest = stored.manifest.ok_or_else(|| {
        KernelError::Corrupt("active operation has no runtime manifest".to_owned())
    })?;
    Ok(ActiveOperation {
        agent_id,
        operation_id,
        command: stored.command,
        manifest,
        checkpoint: stored.checkpoint,
        transition_version: stored.transition_version,
        phase: stored.phase,
        current_effect_batch_id: stored.current_effect_batch_id,
        input_effect_batch_id: stored.input_effect_batch_id,
        newly_activated: false,
    })
}
