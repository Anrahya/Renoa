//! A node sends a message for an agent it executes to another agent of the
//! same owner.
//!
//! The message becomes a command in the owner's conversation with the
//! destination agent, the one every app of the owner opens
//! ([`app_chat_task_id`]), so the agent answers with that conversation in
//! context and the owner sees the message there. The coordinator derives who
//! sent it, never the request: the sender is the agent of the task that holds
//! `from_command`, and that task must be bound to the requesting node. The
//! conversation is opened in the same transaction as the command when no app
//! opened it yet, so a refusal leaves no task, command or record. The answer
//! comes back through [`crate::agent_replies`].

use std::sync::Arc;

use renoa_protocol::{
    AgentMessageKind, AgentOrigin, CommandEnvelope, CommandId, CommandInput, PrincipalId,
    SurfaceRef, TargetCard, TargetRef,
};
use renoa_rcp_wire::app_chat_task_id;
use rusqlite::{OptionalExtension as _, Transaction, TransactionBehavior};
use sha2::{Digest as _, Sha256};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    ControlError, NodeId, ServerMessage, TaskEvent, TaskId, TaskSpec, control_log,
    control_schema::open_connection,
    coordinator::CoordinatorState,
    node_ownership::node_owner,
    store::{
        ControlStore, blocking, id_error, insert_command, insert_task, json_error, load_task,
        sqlite_error,
    },
    wire::{publish_task_event, send_control_error},
};

/// The deepest chain of agent requests. A request is refused beyond it. This
/// is a backstop against runaway exchanges, not a conversation limit, and no
/// agent is shown it.
pub(crate) const MAX_CHAIN_DEPTH: u32 = 100;
pub(crate) const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// What the surface field of a command from an agent says.
pub(crate) const AGENT_SURFACE: &str = "agent";

/// A message as the sending node asks for it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OutgoingMessage {
    /// The command the sending agent is executing.
    pub(crate) from_command: CommandId,
    /// The new command's stable identity.
    pub(crate) message_id: CommandId,
    pub(crate) to_node: NodeId,
    pub(crate) to_target: TargetRef,
    pub(crate) text: String,
}

#[derive(Debug)]
pub(crate) enum MessageAdmission {
    Admitted {
        task_id: TaskId,
        /// The task of the sending agent's command.
        from_task: TaskId,
        command: CommandEnvelope,
        event: Box<TaskEvent>,
    },
    Existing {
        task_id: TaskId,
        from_task: TaskId,
        command: CommandEnvelope,
        pending: bool,
    },
}

/// Derives a stable identity from a domain-separated value. The Host derives
/// its operation identities the same way (`renoa_local::stable_id`); the two
/// crates share no dependency to hold one copy, so a test in each pins the same
/// vector and fails if either changes.
pub(crate) fn derived_id(value: &str) -> Uuid {
    let digest = Sha256::digest(value);
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    Uuid::from_bytes(bytes)
}

/// Admits `message` for `node_id` and answers with `command_accepted`, or
/// with the reason it was refused.
pub(crate) async fn send_agent_message(
    state: &CoordinatorState,
    outgoing: &mpsc::Sender<ServerMessage>,
    node_id: NodeId,
    request_id: u64,
    message: OutgoingMessage,
) {
    let message_id = message.message_id;
    let lifecycle = state.connection_lifecycle.lock().await;
    let (sender_cards, destination) = {
        let nodes = state.nodes.lock().await;
        (
            nodes
                .get(&node_id)
                .map(|node| node.targets.clone())
                .unwrap_or_default(),
            nodes
                .get(&message.to_node)
                .map(|node| (node.targets.clone(), node.clone())),
        )
    };
    let admission = state
        .store
        .admit_agent_message(
            node_id,
            sender_cards,
            destination.as_ref().map(|(cards, _)| cards.clone()),
            message.clone(),
        )
        .await;
    drop(lifecycle);
    let admission = match admission {
        Ok(admission) => admission,
        Err(error) => {
            control_log::event(
                "warn",
                "agent_message_rejected",
                &serde_json::json!({
                    "message_id": message_id,
                    "from_command": message.from_command,
                    "node_id": node_id,
                    "to_node": message.to_node,
                    "to_target": message.to_target.as_str(),
                    "error": error.to_string(),
                }),
            );
            send_control_error(outgoing, Some(request_id), &error).await;
            return;
        }
    };
    let (task_id, from_task, command, event, pending) = match admission {
        MessageAdmission::Admitted {
            task_id,
            from_task,
            command,
            event,
        } => (task_id, from_task, command, Some(*event), true),
        MessageAdmission::Existing {
            task_id,
            from_task,
            command,
            pending,
        } => (task_id, from_task, command, None, pending),
    };
    control_log::event(
        "info",
        if event.is_some() {
            "agent_message_admitted"
        } else {
            "agent_message_replayed"
        },
        &serde_json::json!({
            "message_id": message_id,
            "from_command": message.from_command,
            "node_id": node_id,
            "to_node": message.to_node,
            "to_target": message.to_target.as_str(),
            "task_id": task_id,
            "from_task_id": from_task,
            "depth": command.origin.as_ref().map(|origin| origin.depth),
            "dispatched": pending && destination.is_some(),
        }),
    );
    let _ = outgoing
        .send(ServerMessage::CommandAccepted {
            request_id,
            command_id: message_id,
        })
        .await;
    if let Some(event) = event {
        publish_task_event(state, event).await;
    }
    if let (true, Some((_, node))) = (pending, destination) {
        let _ = node
            .outgoing
            .send(ServerMessage::Execute { task_id, command })
            .await;
    }
}

impl ControlStore {
    /// `sender_cards` are the targets the requesting node advertises and
    /// `destination` those of the destination node, or `None` while it is
    /// offline.
    pub(crate) async fn admit_agent_message(
        &self,
        node_id: NodeId,
        sender_cards: Vec<TargetCard>,
        destination: Option<Vec<TargetCard>>,
        message: OutgoingMessage,
    ) -> Result<MessageAdmission, ControlError> {
        let path = Arc::clone(&self.path);
        blocking(move || {
            let mut connection = open_connection(&path)?;
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
            let admission = admit_in(
                &transaction,
                node_id,
                &sender_cards,
                destination.as_deref(),
                &message,
            )?;
            transaction.commit().map_err(sqlite_error)?;
            Ok(admission)
        })
        .await
    }
}

/// Runs every check before its first write; the caller commits only on `Ok`.
fn admit_in(
    transaction: &Transaction<'_>,
    node_id: NodeId,
    sender_cards: &[TargetCard],
    destination: Option<&[TargetCard]>,
    message: &OutgoingMessage,
) -> Result<MessageAdmission, ControlError> {
    let principal_id = node_owner(transaction, node_id)?.ok_or_else(|| {
        ControlError::role(
            "This machine has no owner, so its agents cannot message other agents. Tell the person you are working with.",
        )
    })?;
    let (from_task, source, source_command) =
        load_source(transaction, node_id, principal_id, message)?;
    let depth = message_depth(&source_command, message)?;
    if node_owner(transaction, message.to_node)? != Some(principal_id) {
        return Err(ControlError::not_found(
            "That agent is not one of your owner's agents. Look up the agents again and choose a name from the list.",
        ));
    }
    if (node_id, &source.target) == (message.to_node, &message.to_target) {
        return Err(ControlError::invalid(
            "An agent cannot message itself. Choose a different agent.",
        ));
    }
    let task_id = app_chat_task_id(message.to_node, message.to_target.as_str());
    let command_with = |name: String, primary: bool| CommandEnvelope {
        command_id: message.message_id,
        principal_id,
        surface: SurfaceRef::new(AGENT_SURFACE),
        target: message.to_target.clone(),
        // A message from a quiet command is quiet, so a heartbeat's
        // conversation with another agent wakes no one either.
        input: CommandInput::from_text(message.text.clone()).quiet_if(source_command.input.quiet()),
        origin: Some(AgentOrigin {
            from_command: message.from_command,
            from: source.target.clone(),
            name,
            primary,
            depth,
            kind: AgentMessageKind::Request,
        }),
    };
    // A durable admission outranks today's availability, and a rename or
    // main-agent move since, so an uncertain retry observes its original result.
    // The stored task is compared by its binding, not its identity, so a
    // message admitted under an earlier derivation still converges.
    if let Some((stored, stored_task, pending)) = stored_message(transaction, message.message_id)? {
        let (stored_name, stored_primary) = stored.origin.as_ref().map_or_else(
            || (String::new(), false),
            |origin| (origin.name.clone(), origin.primary),
        );
        let stored_task = TaskId::from_uuid(stored_task.parse().map_err(id_error)?);
        let bound = load_task(transaction, stored_task)?;
        if stored != command_with(stored_name, stored_primary)
            || (bound.node_id, &bound.target) != (message.to_node, &message.to_target)
        {
            return Err(ControlError::conflict(
                "That message was already sent with different content. Send the new content as a new message.",
            ));
        }
        return Ok(MessageAdmission::Existing {
            task_id: stored_task,
            from_task,
            command: stored,
            pending,
        });
    }
    let (name, primary) = sender_cards
        .iter()
        .find(|card| card.target == source.target)
        .map(|card| (card.name.clone(), card.primary))
        .ok_or_else(|| {
            ControlError::invalid(
                "Renoa does not yet know this agent's name, so the message cannot say who it is from. Wait a moment and try again.",
            )
        })?;
    let command = command_with(name, primary);
    let command_json = serde_json::to_string(&command).map_err(json_error)?;
    match destination {
        None => {
            return Err(ControlError::node_offline_with(
                "That agent's machine is not connected right now.",
            ));
        }
        Some(cards) if !cards.iter().any(|card| card.target == message.to_target) => {
            return Err(ControlError::not_found(
                "That agent is no longer available on its machine. Look up the agents again and choose a name from the list.",
            ));
        }
        Some(_) => {}
    }
    open_chat(
        transaction,
        &TaskSpec {
            task_id,
            principal_id,
            node_id: message.to_node,
            target: message.to_target.clone(),
        },
    )?;
    let event = insert_command(transaction, task_id, &command, &command_json)?;
    Ok(MessageAdmission::Admitted {
        task_id,
        from_task,
        command,
        event: Box::new(event),
    })
}

/// The text limits, and the depth the message would have in its chain: one
/// deeper than the command it is sent from.
fn message_depth(
    source_command: &CommandEnvelope,
    message: &OutgoingMessage,
) -> Result<u32, ControlError> {
    if message.text.trim().is_empty() {
        return Err(ControlError::invalid(
            "The message text is empty. Write what you want the other agent to know or do.",
        ));
    }
    if message.text.len() > MAX_MESSAGE_BYTES {
        return Err(ControlError::invalid(format!(
            "The message text is {} bytes and the limit is {MAX_MESSAGE_BYTES}. Shorten it and send it again.",
            message.text.len()
        )));
    }
    let depth = source_command
        .origin
        .as_ref()
        .map_or(0, |origin| origin.depth)
        .saturating_add(1);
    if depth > MAX_CHAIN_DEPTH {
        return Err(ControlError::invalid(
            "This exchange between agents has gone on too long and was stopped. Do not message \
             another agent about it; tell your owner what you were trying to do.",
        ));
    }
    Ok(depth)
}

/// The command `message_id` admitted earlier, the task it went to, and
/// whether its delivery is still pending.
fn stored_message(
    transaction: &Transaction<'_>,
    message_id: CommandId,
) -> Result<Option<(CommandEnvelope, String, bool)>, ControlError> {
    let row = transaction
        .query_row(
            "SELECT command_json, task_id, EXISTS(
                SELECT 1 FROM pending_executions
                WHERE pending_executions.command_id = commands.command_id
             ) FROM commands WHERE command_id = ?1",
            [message_id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            },
        )
        .optional()
        .map_err(sqlite_error)?;
    row.map(|(json, task, pending)| {
        serde_json::from_str(&json)
            .map(|command| (command, task, pending))
            .map_err(json_error)
    })
    .transpose()
}

/// The task, its binding and the command `message.from_command` names, which
/// must belong to `principal_id` and be bound to `node_id`: a node speaks only
/// for the agents it executes.
fn load_source(
    transaction: &Transaction<'_>,
    node_id: NodeId,
    principal_id: PrincipalId,
    message: &OutgoingMessage,
) -> Result<(TaskId, crate::store::StoredTask, CommandEnvelope), ControlError> {
    let not_found = || {
        ControlError::not_found(
            "Renoa cannot tell which conversation this message is sent from. If it keeps failing, tell your owner.",
        )
    };
    let row = transaction
        .query_row(
            "SELECT task_id, command_json FROM commands WHERE command_id = ?1",
            [message.from_command.to_string()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(sqlite_error)?
        .ok_or_else(not_found)?;
    let task_id = TaskId::from_uuid(row.0.parse().map_err(id_error)?);
    let task = load_task(transaction, task_id)?;
    if task.node_id != node_id || task.principal_id != principal_id {
        return Err(not_found());
    }
    let command = serde_json::from_str(&row.1).map_err(json_error)?;
    Ok((task_id, task, command))
}

/// Opens the owner's conversation with the destination agent, or checks that
/// the one an app or an earlier message opened has the binding this message
/// needs.
fn open_chat(transaction: &Transaction<'_>, task: &TaskSpec) -> Result<(), ControlError> {
    let existing = transaction
        .query_row(
            "SELECT principal_id, node_id, target_json FROM tasks WHERE task_id = ?1",
            [task.task_id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(sqlite_error)?;
    match existing {
        None => insert_task(transaction, task),
        Some(bound)
            if bound
                == (
                    task.principal_id.to_string(),
                    task.node_id.to_string(),
                    serde_json::to_string(&task.target).map_err(json_error)?,
                ) =>
        {
            Ok(())
        }
        Some(_) => Err(ControlError::conflict(
            "The conversation with that agent could not be opened, because its identity is already in use. Tell your owner.",
        )),
    }
}

#[cfg(test)]
mod tests;
