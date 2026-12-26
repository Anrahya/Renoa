use std::ops::ControlFlow;

use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::{
    AgentId, Command, CommandId, Kernel, KernelError, OperationId, OperationOutcome,
    OperationSnapshot, SessionId, SessionSnapshot,
    admission::{
        UNFINISHED_OPERATION, from_sql_integer, parse_agent_id, parse_command_id,
        parse_operation_id,
    },
    effect_store::load_session_effect_batches,
    operation_store::{StoredOperationRow, require_state_version},
    schema::{json_error, sqlite_error},
};

impl Kernel {
    /// Reads the Agent bound to `session_id` without hydrating operations,
    /// commands, or effect batches.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::SessionNotFound`] for an unknown session, or a
    /// corruption or storage failure.
    pub fn session_agent(&self, session_id: SessionId) -> Result<AgentId, KernelError> {
        self.database.with_connection(|connection| {
            let agent_id = connection
                .query_row(
                    "SELECT agent_id FROM sessions WHERE session_id = ?1",
                    [session_id.to_string()],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(sqlite_error)?
                .ok_or(KernelError::SessionNotFound(session_id))?;
            parse_agent_id(&agent_id)
        })
    }

    /// Reads one transactionally consistent session snapshot in 3 flat
    /// session-scoped queries.
    ///
    /// # Errors
    ///
    /// Returns a not-found, compatibility, corruption, or storage failure.
    pub fn inspect(&self, session_id: SessionId) -> Result<SessionSnapshot, KernelError> {
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sqlite_error)?;
            let agent_id = transaction
                .query_row(
                    "SELECT agent_id FROM sessions WHERE session_id = ?1",
                    [session_id.to_string()],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(sqlite_error)?
                .ok_or(KernelError::SessionNotFound(session_id))?;
            let mut batches_by_operation = load_session_effect_batches(&transaction, session_id)?;
            let mut statement = transaction
                .prepare_cached(
                    "SELECT o.operation_id, o.position,
                            o.command_id, c.content_json, o.phase, o.state_version,
                            o.transition_version, o.manifest_json, o.checkpoint_json,
                            o.current_effect_batch_id, o.input_effect_batch_id, o.outcome_json
                     FROM operations AS o
                     JOIN commands AS c
                       ON c.session_id = o.session_id AND c.command_id = o.command_id
                     WHERE o.session_id = ?1 ORDER BY o.position",
                )
                .map_err(sqlite_error)?;
            let rows = statement
                .query_map([session_id.to_string()], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        StoredOperationRow::read(row, 2)?,
                    ))
                })
                .map_err(sqlite_error)?;
            let mut operations = Vec::new();
            for row in rows {
                let (operation_id, position, stored) = row.map_err(sqlite_error)?;
                let operation_id = parse_operation_id(&operation_id)?;
                let stored = stored.decode()?;
                let command_id = stored.command.command_id();
                operations.push(OperationSnapshot {
                    operation_id,
                    command_id,
                    command: stored.command,
                    position: from_sql_integer(position, "operation position")?,
                    status: stored.phase.status(),
                    manifest: stored.manifest,
                    checkpoint: stored.checkpoint,
                    outcome: stored.outcome,
                    effect_batches: batches_by_operation
                        .remove(&operation_id)
                        .unwrap_or_default(),
                });
            }
            drop(statement);
            transaction.commit().map_err(sqlite_error)?;
            Ok(SessionSnapshot {
                agent_id: parse_agent_id(&agent_id)?,
                operations,
            })
        })
    }

    /// Reads one operation's command and settled outcome by `command_id`
    /// without hydrating effect batches, checkpoints, or manifests.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::SessionNotFound`] for an unknown session, or a
    /// compatibility, corruption, or storage failure.
    pub fn operation_by_command(
        &self,
        session_id: SessionId,
        command_id: CommandId,
    ) -> Result<Option<CommandOperation>, KernelError> {
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sqlite_error)?;
            let row = transaction
                .query_row(
                    "SELECT o.operation_id, o.state_version, c.content_json, o.outcome_json
                     FROM operations AS o
                     JOIN commands AS c
                       ON c.session_id = o.session_id AND c.command_id = o.command_id
                     WHERE o.session_id = ?1 AND o.command_id = ?2",
                    params![session_id.to_string(), command_id.to_string()],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, Option<String>>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(sqlite_error)?;
            let result = if let Some((operation_id, state_version, content_json, outcome_json)) =
                row
            {
                require_state_version(state_version)?;
                let operation_id = parse_operation_id(&operation_id)?;
                let command: Command = serde_json::from_str(&content_json).map_err(json_error)?;
                if command.command_id() != command_id {
                    return Err(KernelError::Corrupt(
                        "stored command identity does not match command key".to_owned(),
                    ));
                }
                let outcome = outcome_json
                    .map(|value| serde_json::from_str(&value).map_err(json_error))
                    .transpose()?;
                Some(CommandOperation {
                    operation_id,
                    command_id,
                    command,
                    outcome,
                })
            } else {
                require_session(&transaction, session_id)?;
                None
            };
            transaction.commit().map_err(sqlite_error)?;
            Ok(result)
        })
    }

    /// Reads an admitted operation's outcome and, while unfinished, the earliest
    /// unfinished operation in `session_id` without hydrating payloads.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::SessionNotFound`] for an unknown session, or a
    /// compatibility, corruption, or storage failure.
    pub fn admitted_operation(
        &self,
        session_id: SessionId,
        operation_id: OperationId,
    ) -> Result<Option<AdmittedOperation>, KernelError> {
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sqlite_error)?;
            let row = transaction
                .query_row(
                    "SELECT state_version, outcome_json
                     FROM operations
                     WHERE session_id = ?1 AND operation_id = ?2",
                    params![session_id.to_string(), operation_id.to_string()],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?)),
                )
                .optional()
                .map_err(sqlite_error)?;
            let result = if let Some((state_version, outcome_json)) = row {
                require_state_version(state_version)?;
                let outcome: Option<OperationOutcome> = outcome_json
                    .map(|value| serde_json::from_str(&value).map_err(json_error))
                    .transpose()?;
                let first_unfinished = if outcome.is_none() {
                    transaction
                        .query_row(
                            &format!(
                                "SELECT operation_id, command_id FROM operations
                                 WHERE session_id = ?1 AND {UNFINISHED_OPERATION}
                                 ORDER BY position LIMIT 1"
                            ),
                            [session_id.to_string()],
                            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                        )
                        .optional()
                        .map_err(sqlite_error)?
                        .map(|(op_id, cmd_id)| {
                            Ok::<_, KernelError>((
                                parse_operation_id(&op_id)?,
                                parse_command_id(&cmd_id)?,
                            ))
                        })
                        .transpose()?
                } else {
                    None
                };
                Some(AdmittedOperation {
                    outcome,
                    first_unfinished,
                })
            } else {
                require_session(&transaction, session_id)?;
                None
            };
            transaction.commit().map_err(sqlite_error)?;
            Ok(result)
        })
    }

    /// Visits admitted commands of `session_id` newest-first, stopping as soon
    /// as `visit` returns [`ControlFlow::Break`].
    ///
    /// `visit` runs while this call holds the kernel's connection lock and read
    /// transaction; callbacks must not invoke methods on the same [`Kernel`].
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::SessionNotFound`] for an unknown session, or a
    /// compatibility, corruption, or storage failure.
    pub fn visit_session_commands_rev<B>(
        &self,
        session_id: SessionId,
        mut visit: impl FnMut(OperationId, Command) -> ControlFlow<B>,
    ) -> Result<Option<B>, KernelError> {
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sqlite_error)?;
            require_session(&transaction, session_id)?;
            let mut statement = transaction
                .prepare_cached(
                    "SELECT o.operation_id, o.command_id, o.state_version, c.content_json
                     FROM operations AS o
                     JOIN commands AS c
                       ON c.session_id = o.session_id AND c.command_id = o.command_id
                     WHERE o.session_id = ?1
                     ORDER BY o.position DESC",
                )
                .map_err(sqlite_error)?;
            let rows = statement
                .query_map([session_id.to_string()], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                })
                .map_err(sqlite_error)?;
            let mut found = None;
            for row in rows {
                let (op_id, cmd_id, state_version, content_json) = row.map_err(sqlite_error)?;
                require_state_version(state_version)?;
                let operation_id = parse_operation_id(&op_id)?;
                let expected_id = parse_command_id(&cmd_id)?;
                let command: Command = serde_json::from_str(&content_json).map_err(json_error)?;
                if command.command_id() != expected_id {
                    return Err(KernelError::Corrupt(
                        "stored command identity does not match command key".to_owned(),
                    ));
                }
                if let ControlFlow::Break(value) = visit(operation_id, command) {
                    found = Some(value);
                    break;
                }
            }
            drop(statement);
            transaction.commit().map_err(sqlite_error)?;
            Ok(found)
        })
    }

    /// Reads admitted commands of `session_id` newest-first without hydrating
    /// effect batches, checkpoints, or manifests.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::SessionNotFound`] for an unknown session, or a
    /// compatibility, corruption, or storage failure.
    pub fn session_commands_rev(
        &self,
        session_id: SessionId,
    ) -> Result<Vec<(OperationId, Command)>, KernelError> {
        let mut commands = Vec::new();
        self.visit_session_commands_rev(session_id, |operation_id, command| {
            commands.push((operation_id, command));
            ControlFlow::<()>::Continue(())
        })?;
        Ok(commands)
    }

    /// Where `command_id` stands in `session_id`, from one read instead of a
    /// whole snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::SessionNotFound`] for a session the kernel does
    /// not hold, or a storage failure.
    pub fn command_standing(
        &self,
        session_id: SessionId,
        command_id: CommandId,
    ) -> Result<CommandStanding, KernelError> {
        self.database.with_connection(|connection| {
            let (admitted, other_unfinished) = connection
                .query_row(
                    &format!(
                        "SELECT
                            EXISTS (SELECT 1 FROM operations
                                    WHERE session_id = ?1 AND command_id = ?2),
                            EXISTS (SELECT 1 FROM operations
                                    WHERE session_id = ?1 AND command_id <> ?2
                                      AND {UNFINISHED_OPERATION})
                         FROM sessions WHERE session_id = ?1"
                    ),
                    [session_id.to_string(), command_id.to_string()],
                    |row| Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?)),
                )
                .optional()
                .map_err(sqlite_error)?
                .ok_or(KernelError::SessionNotFound(session_id))?;
            Ok(CommandStanding {
                admitted,
                other_unfinished,
            })
        })
    }
}

fn require_session(
    connection: &rusqlite::Connection,
    session_id: SessionId,
) -> Result<(), KernelError> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id = ?1)",
            [session_id.to_string()],
            |row| row.get(0),
        )
        .map_err(sqlite_error)?;
    if exists {
        Ok(())
    } else {
        Err(KernelError::SessionNotFound(session_id))
    }
}

/// One operation's command and settled outcome, loaded without effect batches.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CommandOperation {
    pub operation_id: OperationId,
    pub command_id: CommandId,
    pub command: Command,
    pub outcome: Option<OperationOutcome>,
}

/// One admitted operation's outcome and the session's earliest unfinished
/// operation, if the admitted operation itself is still unfinished.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct AdmittedOperation {
    pub outcome: Option<OperationOutcome>,
    pub first_unfinished: Option<(OperationId, CommandId)>,
}

/// Where one command stands in its session before a caller resolves its
/// runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandStanding {
    /// The kernel holds an operation for this command.
    pub admitted: bool,
    /// Another operation in the session has no outcome, which exclusive
    /// admission refuses this command for.
    pub other_unfinished: bool,
}
