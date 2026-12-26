use std::{ops::ControlFlow, path::Path};

use renoa_agent::{Message, StopReason};
use renoa_agent_loop::{MESSAGE_EVENT_KIND, RECEIPTED_EVENT_KIND};
use renoa_kernel::{
    AgentId, CommandId, CommandStanding, EventCursor, Kernel, KernelError, OperationId,
    SemanticEvent, SessionId,
};
use thiserror::Error;

mod execution;
mod outcome;
mod steering;
pub(crate) use execution::PromptAdmission;
#[cfg(test)]
mod timing_tests;

/// One local Agent conversation owned durably by the kernel.
pub struct LocalSession {
    kernel: Kernel,
    agent_id: AgentId,
    session_id: SessionId,
}

/// One kernel-persisted conversation message with stable surface identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalHistoryEntry {
    pub event_id: String,
    pub command_id: CommandId,
    pub message: Message,
}

/// Host-visible result of one exact local coding turn.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LocalTurnOutcome {
    Completed {
        output: String,
        stop_reason: StopReason,
    },
    Compacted {
        estimated_input_tokens: u64,
        /// Whether this compaction wrote a new summary. False when everything
        /// before the command was already summarized.
        summarized: bool,
    },
    Cancelled,
    Failed {
        reason: String,
    },
    /// The turn ended on a tool that asked for an answer, such as
    /// `ask_owner`; `output` is the closing message it ended on.
    WaitingForInput {
        output: String,
    },
}

/// Failure to admit, drive, or project one local Host turn.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum LocalSessionError {
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error("local agent command cannot be encoded: {0}")]
    CommandEncoding(#[source] serde_json::Error),
    #[error("durable command for operation {operation_id} is invalid: {source}")]
    CommandInvalid {
        operation_id: OperationId,
        #[source]
        source: serde_json::Error,
    },
    #[error(transparent)]
    TurnContext(#[from] renoa_agent_loop::TurnContextError),
    #[error("admitted operation {0} is absent from its kernel session")]
    AdmissionMissing(OperationId),
    #[error(
        "session has unfinished operation {operation_id} for command {command_id}; retry that command before submitting another"
    )]
    UnfinishedOperation {
        operation_id: OperationId,
        command_id: CommandId,
    },
    #[error(
        "command {command_id} is already bound to operation {operation_id} with different content"
    )]
    CommandConflict {
        command_id: CommandId,
        operation_id: OperationId,
    },
    #[error("kernel finished operation {actual} before admitted operation {admitted}")]
    EarlierOperationFinished {
        admitted: OperationId,
        actual: OperationId,
    },
    #[error("kernel blocked on operation {actual} before admitted operation {admitted}")]
    EarlierOperationBlocked {
        admitted: OperationId,
        actual: OperationId,
    },
    #[error("admitted operation {0} had no durable outcome")]
    Idle(OperationId),
    #[error("completed operation {0} has no durable assistant message")]
    MessageMissing(OperationId),
    #[error("durable message for operation {operation_id} is invalid: {source}")]
    MessageInvalid {
        operation_id: OperationId,
        #[source]
        source: serde_json::Error,
    },
    #[error("durable compaction result for operation {operation_id} is invalid: {source}")]
    CompactionResultInvalid {
        operation_id: OperationId,
        #[source]
        source: serde_json::Error,
    },
    #[error("completed operation {0} contains more than one durable compaction result")]
    DuplicateCompactionResult(OperationId),
    #[error("completed operation {0} contains both conversation and compaction results")]
    MixedCompletedResult(OperationId),
    #[error("durable token usage for operation {0} overflowed u64")]
    TokenUsageOverflow(OperationId),
    #[error("completed operation {0} ended on a non-assistant message")]
    NonAssistantMessage(OperationId),
    #[error("the kernel returned an unsupported drive result")]
    UnsupportedDriveResult,
    #[error("the kernel returned an unsupported operation outcome")]
    UnsupportedOperationOutcome,
}

impl LocalSession {
    /// Creates one exact Agent and Session in a newly opened kernel database.
    ///
    /// Repeating the same identities is idempotent when their binding matches.
    ///
    /// # Errors
    ///
    /// Returns a kernel ownership, storage, identity, or binding failure.
    pub fn create(
        database: impl AsRef<Path>,
        agent_id: AgentId,
        session_id: SessionId,
    ) -> Result<Self, LocalSessionError> {
        let kernel = Kernel::open(database)?;
        kernel.create_agent(agent_id)?;
        kernel.create_session(session_id, agent_id)?;
        Ok(Self {
            kernel,
            agent_id,
            session_id,
        })
    }

    /// Opens one existing local Session and recovers its Agent binding.
    ///
    /// # Errors
    ///
    /// Returns a kernel ownership, storage, compatibility, or not-found failure.
    pub fn load(
        database: impl AsRef<Path>,
        session_id: SessionId,
    ) -> Result<Self, LocalSessionError> {
        let kernel = Kernel::open(database)?;
        let agent_id = kernel.session_agent(session_id)?;
        Ok(Self {
            kernel,
            agent_id,
            session_id,
        })
    }

    #[must_use]
    pub const fn agent_id(&self) -> AgentId {
        self.agent_id
    }

    #[must_use]
    pub const fn session_id(&self) -> SessionId {
        self.session_id
    }

    /// Where `command_id` stands before its runtime is resolved: whether the
    /// kernel holds it, and whether another command is unfinished, which the
    /// kernel's exclusive admission refuses this one for.
    ///
    /// # Errors
    ///
    /// Returns kernel storage failures.
    pub(crate) fn command_standing(
        &self,
        command_id: CommandId,
    ) -> Result<CommandStanding, LocalSessionError> {
        Ok(self.kernel.command_standing(self.session_id, command_id)?)
    }

    /// Projects the durable conversation for surface replay: every message but
    /// a receipted operation's, a note pass, which no surface shows.
    ///
    /// # Errors
    ///
    /// Returns kernel corruption or an invalid persisted message payload.
    pub fn history(&self) -> Result<Vec<LocalHistoryEntry>, LocalSessionError> {
        let events = self
            .kernel
            .events_after(self.session_id, EventCursor::START)?
            .events;
        decode_messages(events, false)
    }

    /// Projects the durable messages of one command for surface replay,
    /// leaving out a receipted operation's exchange.
    ///
    /// # Errors
    ///
    /// Returns kernel corruption or an invalid persisted message payload.
    pub fn command_history(
        &self,
        command_id: CommandId,
    ) -> Result<Vec<LocalHistoryEntry>, LocalSessionError> {
        let events = self.kernel.command_events(self.session_id, command_id)?;
        decode_messages(events, false)
    }

    /// Projects every durable message of one command, a receipted operation's
    /// included: what a note pass or heartbeat reads back of its own exchange.
    ///
    /// # Errors
    ///
    /// As [`Self::history`].
    pub(crate) fn command_messages(
        &self,
        command_id: CommandId,
    ) -> Result<Vec<LocalHistoryEntry>, LocalSessionError> {
        let events = self.kernel.command_events(self.session_id, command_id)?;
        decode_messages(events, true)
    }

    /// Whether the session holds any non-receipted conversation message
    /// belonging to a command other than `excluded`.
    ///
    /// # Errors
    ///
    /// Returns kernel corruption or an invalid persisted message payload.
    pub(crate) fn has_other_history(&self, excluded: CommandId) -> Result<bool, LocalSessionError> {
        struct SeenOperation {
            id: OperationId,
            has_message: bool,
            is_receipted: bool,
            invalid_message: Option<LocalSessionError>,
        }

        impl SeenOperation {
            fn finish(self) -> Result<bool, LocalSessionError> {
                if self.is_receipted {
                    return Ok(false);
                }
                if let Some(error) = self.invalid_message {
                    return Err(error);
                }
                Ok(self.has_message)
            }
        }

        let mut current: Option<SeenOperation> = None;
        let outcome = self.kernel.visit_events_rev(
            self.session_id,
            &[MESSAGE_EVENT_KIND, RECEIPTED_EVENT_KIND],
            |event| {
                if event.command_id == excluded {
                    return ControlFlow::Continue(());
                }
                if current
                    .as_ref()
                    .is_some_and(|seen| seen.id != event.operation_id)
                    && let Some(finished) = current.take()
                {
                    match finished.finish() {
                        Ok(true) => return ControlFlow::Break(Ok(true)),
                        Ok(false) => {}
                        Err(error) => return ControlFlow::Break(Err(error)),
                    }
                }
                let seen = current.get_or_insert(SeenOperation {
                    id: event.operation_id,
                    has_message: false,
                    is_receipted: false,
                    invalid_message: None,
                });
                if event.kind == RECEIPTED_EVENT_KIND {
                    seen.is_receipted = true;
                } else if event.kind == MESSAGE_EVENT_KIND {
                    match serde_json::from_value::<Message>(event.payload) {
                        Ok(_) => seen.has_message = true,
                        Err(source) if seen.invalid_message.is_none() => {
                            seen.invalid_message = Some(LocalSessionError::MessageInvalid {
                                operation_id: event.operation_id,
                                source,
                            });
                        }
                        Err(_) => {}
                    }
                }
                ControlFlow::Continue(())
            },
        )?;
        match outcome {
            Some(result) => result,
            None => current.map_or(Ok(false), SeenOperation::finish),
        }
    }
}

/// Decodes message events, leaving out any receipted operation unless
/// `receipted` is true.
fn decode_messages(
    events: Vec<SemanticEvent>,
    receipted: bool,
) -> Result<Vec<LocalHistoryEntry>, LocalSessionError> {
    let hidden: std::collections::HashSet<OperationId> = if receipted {
        std::collections::HashSet::new()
    } else {
        events
            .iter()
            .filter(|event| event.kind == RECEIPTED_EVENT_KIND)
            .map(|event| event.operation_id)
            .collect()
    };
    events
        .into_iter()
        .filter(|event| event.kind == MESSAGE_EVENT_KIND && !hidden.contains(&event.operation_id))
        .map(|event| {
            let message = serde_json::from_value::<Message>(event.payload).map_err(|source| {
                LocalSessionError::MessageInvalid {
                    operation_id: event.operation_id,
                    source,
                }
            })?;
            Ok(LocalHistoryEntry {
                event_id: event.event_id.to_string(),
                command_id: event.command_id,
                message,
            })
        })
        .collect()
}
