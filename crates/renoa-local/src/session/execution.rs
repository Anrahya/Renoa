use std::{ops::ControlFlow, time::Duration};

use renoa_agent::{ContentBlock, Message, TokenUsage};
use renoa_agent_loop::{AgentCommand, COMPACTION_RESULT_EVENT_KIND, MESSAGE_EVENT_KIND};
use renoa_kernel::{
    CancellationId, Command, CommandId, DriveResult, KernelError, OperationId, OperationOutcome,
    Runtime,
};
use tokio_util::sync::CancellationToken;

use super::{LocalSession, LocalSessionError, LocalTurnOutcome, outcome::decode_compaction_result};

impl LocalSession {
    /// Returns a settled durable prompt result without resolving a runtime.
    ///
    /// # Errors
    ///
    /// Returns command encoding, identity conflict, storage, or projection failures.
    pub fn replay_settled_turn(
        &self,
        command_id: CommandId,
        content: &[ContentBlock],
    ) -> Result<Option<LocalTurnOutcome>, LocalSessionError> {
        let Some(operation) = self
            .kernel
            .operation_by_command(self.session_id, command_id)?
        else {
            return Ok(None);
        };
        let stored = decode_command(operation.operation_id, &operation.command)?;
        if stored.prompt_content() != Some(content) {
            return Err(command_conflict(
                operation.command_id,
                operation.operation_id,
            ));
        }
        operation
            .outcome
            .map(|outcome| self.project_outcome(operation.operation_id, outcome))
            .transpose()
    }

    /// Returns a settled durable explicit-compaction result without resolving a runtime.
    ///
    /// # Errors
    ///
    /// Returns command encoding, identity conflict, storage, or projection failures.
    pub fn replay_settled_compaction(
        &self,
        command_id: CommandId,
    ) -> Result<Option<LocalTurnOutcome>, LocalSessionError> {
        let Some(operation) = self
            .kernel
            .operation_by_command(self.session_id, command_id)?
        else {
            return Ok(None);
        };
        if decode_command(operation.operation_id, &operation.command)?
            .prompt_content()
            .is_some()
        {
            return Err(command_conflict(
                operation.command_id,
                operation.operation_id,
            ));
        }
        operation
            .outcome
            .map(|outcome| self.project_outcome(operation.operation_id, outcome))
            .transpose()
    }

    pub(crate) fn cancel_before_execution(
        &self,
        command_id: CommandId,
        content: Option<&[ContentBlock]>,
        cancellation_id: CancellationId,
    ) -> Result<Option<LocalTurnOutcome>, LocalSessionError> {
        let Some(operation) = self
            .kernel
            .operation_by_command(self.session_id, command_id)?
        else {
            // No kernel terminal fact is invented. The admitting surface keeps
            // its cancellation and result durably so this request cannot restart.
            return Ok(Some(LocalTurnOutcome::Cancelled));
        };
        if decode_command(operation.operation_id, &operation.command)?.prompt_content() != content {
            return Err(command_conflict(
                operation.command_id,
                operation.operation_id,
            ));
        }
        if let Some(outcome) = operation.outcome {
            return self
                .project_outcome(operation.operation_id, outcome)
                .map(Some);
        }
        self.kernel.request_cancellation(
            self.session_id,
            operation.operation_id,
            cancellation_id,
        )?;
        // Only the bound runtime may close an unfinished operation and its
        // effect facts. Persist the intent even if that runtime is unavailable.
        Ok(None)
    }

    /// Admits and drives one caller-identified prompt to a Host boundary.
    ///
    /// # Errors
    ///
    /// Returns typed admission, runtime, recovery, ordering, or projection failures.
    pub async fn execute_turn(
        &self,
        command_id: CommandId,
        content: Vec<ContentBlock>,
        runtime: &Runtime,
        cancellation: CancellationToken,
    ) -> Result<LocalTurnOutcome, LocalSessionError> {
        self.execute_command(
            command_id,
            AgentCommand::new(content),
            runtime,
            cancellation,
        )
        .await
    }

    /// Admits and drives a prompt after [`Self::prompt_admission`].
    pub(crate) async fn execute_prompt(
        &self,
        command_id: CommandId,
        command: AgentCommand,
        runtime: &Runtime,
        cancellation: CancellationToken,
    ) -> Result<LocalTurnOutcome, LocalSessionError> {
        self.execute_command(command_id, command, runtime, cancellation)
            .await
    }

    /// Admits and drives one caller-identified explicit compaction operation.
    ///
    /// # Errors
    ///
    /// Returns typed admission, runtime, recovery, ordering, or projection failures.
    pub async fn execute_compaction(
        &self,
        command_id: CommandId,
        runtime: &Runtime,
        cancellation: CancellationToken,
    ) -> Result<LocalTurnOutcome, LocalSessionError> {
        self.execute_command(command_id, AgentCommand::compact(), runtime, cancellation)
            .await
    }

    async fn execute_command(
        &self,
        command_id: CommandId,
        command: AgentCommand,
        runtime: &Runtime,
        cancellation: CancellationToken,
    ) -> Result<LocalTurnOutcome, LocalSessionError> {
        // New pre-cancelled work needs no admission. A recovered command must
        // instead settle its existing kernel operation before later work can run.
        if cancellation.is_cancelled()
            && !self
                .kernel
                .command_standing(self.session_id, command_id)?
                .admitted
        {
            return Ok(LocalTurnOutcome::Cancelled);
        }
        let command = encode_command(command)?;
        let admission = match self
            .kernel
            .submit_exclusive(self.session_id, Command::new(command_id, command))
        {
            Ok(admission) => admission,
            Err(KernelError::UnfinishedOperation {
                operation_id,
                command_id,
            }) => {
                return Err(LocalSessionError::UnfinishedOperation {
                    operation_id,
                    command_id,
                });
            }
            Err(KernelError::CommandConflict {
                command_id,
                operation_id,
            }) => {
                return Err(LocalSessionError::CommandConflict {
                    command_id,
                    operation_id,
                });
            }
            Err(error) => return Err(error.into()),
        };
        if let Some(outcome) = self.admitted_outcome(admission.operation_id)? {
            return self.project_outcome(admission.operation_id, outcome);
        }

        let execution = self.kernel.drive(self.session_id, runtime);
        tokio::pin!(execution);
        let run = tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                let cancellation_id = CancellationId::new();
                loop {
                    match self.kernel.request_cancellation(
                        self.session_id,
                        admission.operation_id,
                        cancellation_id,
                    ) {
                        Ok(()) => break execution.await?,
                        Err(KernelError::OperationNotCancellable(_)) => {
                            if let Ok(result) =
                                tokio::time::timeout(Duration::from_millis(2), &mut execution).await
                            {
                                break result?;
                            }
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
            },
            result = &mut execution => result?,
        };
        match run {
            DriveResult::Finished {
                operation_id,
                outcome,
            } if operation_id == admission.operation_id => {
                self.project_outcome(operation_id, outcome)
            }
            DriveResult::Finished { operation_id, .. } => {
                Err(LocalSessionError::EarlierOperationFinished {
                    admitted: admission.operation_id,
                    actual: operation_id,
                })
            }
            DriveResult::Blocked { operation_id } if operation_id == admission.operation_id => {
                let outcome =
                    self.kernel
                        .abandon_unknown_effect(self.session_id, operation_id, runtime)?;
                self.project_outcome(operation_id, outcome)
            }
            DriveResult::Blocked { operation_id } => {
                Err(LocalSessionError::EarlierOperationBlocked {
                    admitted: admission.operation_id,
                    actual: operation_id,
                })
            }
            DriveResult::Idle => Err(LocalSessionError::Idle(admission.operation_id)),
            _ => Err(LocalSessionError::UnsupportedDriveResult),
        }
    }

    /// Whether `command_id` was already admitted. A retry gets the stored
    /// command, so it never recomputes its time or context; a new prompt gets
    /// the previous prompt's observation time to compute them from.
    pub(crate) fn prompt_admission(
        &self,
        command_id: CommandId,
        content: &[ContentBlock],
    ) -> Result<PromptAdmission, LocalSessionError> {
        if let Some(operation) = self
            .kernel
            .operation_by_command(self.session_id, command_id)?
        {
            let command = decode_command(operation.operation_id, &operation.command)?;
            if command.prompt_content() != Some(content) {
                return Err(command_conflict(
                    operation.command_id,
                    operation.operation_id,
                ));
            }
            return Ok(PromptAdmission::Admitted(command));
        }
        let previous_observed_at =
            self.kernel
                .visit_session_commands_rev(self.session_id, |operation_id, stored| {
                    match decode_command(operation_id, &stored) {
                        Ok(command) => match command.observed_at_unix_ms() {
                            Some(observed_at) => ControlFlow::Break(Ok(observed_at)),
                            None => ControlFlow::Continue(()),
                        },
                        Err(error) => ControlFlow::Break(Err(error)),
                    }
                })?
                .transpose()?;
        Ok(PromptAdmission::New {
            previous_observed_at,
        })
    }

    /// Most recent observed prompt timestamp in this session whose command
    /// satisfies `keep`, walking backwards from the newest operation.
    pub(crate) fn previous_observed_matching<E>(
        &self,
        mut keep: impl FnMut(CommandId, &AgentCommand) -> Result<bool, E>,
    ) -> Result<Result<Option<i64>, E>, LocalSessionError> {
        let found =
            self.kernel
                .visit_session_commands_rev(self.session_id, |operation_id, stored| {
                    let command_id = stored.command_id();
                    let command = match decode_command(operation_id, &stored) {
                        Ok(command) => command,
                        Err(error) => return ControlFlow::Break(Err(error)),
                    };
                    let Some(observed_at) = command.observed_at_unix_ms() else {
                        return ControlFlow::Continue(());
                    };
                    match keep(command_id, &command) {
                        Ok(true) => ControlFlow::Break(Ok(Ok(observed_at))),
                        Ok(false) => ControlFlow::Continue(()),
                        Err(error) => ControlFlow::Break(Ok(Err(error))),
                    }
                })?;
        match found {
            None => Ok(Ok(None)),
            Some(Err(error)) => Err(error),
            Some(Ok(Ok(observed_at))) => Ok(Ok(Some(observed_at))),
            Some(Ok(Err(error))) => Ok(Err(error)),
        }
    }

    /// Returns the newest durable provider usage or post-compaction estimate.
    ///
    /// # Errors
    ///
    /// Returns storage, payload decoding, or checked token-arithmetic failures.
    pub fn latest_context_tokens(&self) -> Result<Option<u64>, LocalSessionError> {
        let found = self.kernel.visit_events_rev(
            self.session_id,
            &[MESSAGE_EVENT_KIND, COMPACTION_RESULT_EVENT_KIND],
            |event| {
                if event.kind == MESSAGE_EVENT_KIND {
                    match serde_json::from_value::<Message>(event.payload) {
                        Ok(Message::Assistant { usage, .. }) => ControlFlow::Break(match usage {
                            Some(usage) => context_tokens(usage)
                                .ok_or(LocalSessionError::TokenUsageOverflow(event.operation_id))
                                .map(Some),
                            None => Ok(None),
                        }),
                        Ok(_) => ControlFlow::Continue(()),
                        Err(source) => ControlFlow::Break(Err(LocalSessionError::MessageInvalid {
                            operation_id: event.operation_id,
                            source,
                        })),
                    }
                } else {
                    ControlFlow::Break(
                        decode_compaction_result(event.operation_id, event.payload)
                            .map(|result| Some(result.estimated_input_tokens())),
                    )
                }
            },
        )?;
        found.unwrap_or(Ok(None))
    }

    fn admitted_outcome(
        &self,
        operation_id: OperationId,
    ) -> Result<Option<OperationOutcome>, LocalSessionError> {
        let admitted = self
            .kernel
            .admitted_operation(self.session_id, operation_id)?
            .ok_or(LocalSessionError::AdmissionMissing(operation_id))?;
        if admitted.outcome.is_none()
            && let Some((unfinished_op, unfinished_cmd)) = admitted.first_unfinished
            && unfinished_op != operation_id
        {
            return Err(LocalSessionError::UnfinishedOperation {
                operation_id: unfinished_op,
                command_id: unfinished_cmd,
            });
        }
        Ok(admitted.outcome)
    }
}

pub(super) fn encode_command(
    command: AgentCommand,
) -> Result<serde_json::Value, LocalSessionError> {
    serde_json::to_value(command).map_err(LocalSessionError::CommandEncoding)
}

fn decode_command(
    operation_id: OperationId,
    command: &Command,
) -> Result<AgentCommand, LocalSessionError> {
    serde_json::from_value(command.content().clone()).map_err(|source| {
        LocalSessionError::CommandInvalid {
            operation_id,
            source,
        }
    })
}

fn command_conflict(command_id: CommandId, operation_id: OperationId) -> LocalSessionError {
    LocalSessionError::CommandConflict {
        command_id,
        operation_id,
    }
}

fn context_tokens(usage: TokenUsage) -> Option<u64> {
    usage
        .input
        .checked_add(usage.cache_read)?
        .checked_add(usage.cache_write)?
        .checked_add(usage.output)
}

/// What admitting one prompt starts from.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PromptAdmission {
    /// The command stored when this identity was first admitted.
    Admitted(AgentCommand),
    /// A new prompt, after one observed at `previous_observed_at`.
    New { previous_observed_at: Option<i64> },
}
