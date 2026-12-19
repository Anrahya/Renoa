//! Operations an authenticated surface performs on its principal's tasks.

use std::sync::Arc;

use renoa_protocol::{CommandId, CommandInput, PrincipalId, SurfaceRef};
use tokio_util::sync::CancellationToken;

use crate::{
    ControlError, ServerMessage, TaskId, TaskSpec, control_log,
    coordinator::CoordinatorState,
    device_admin::{self, SurfaceSession},
    host_calls::HostRequest,
    host_control_rcp,
    operations::SurfaceOperation,
    store::CommandAdmission,
    task_attachment::{AttachRequest, attach_surface},
    wire::{Outgoing, publish_task_event, send_control_error, send_reply},
};

#[expect(
    clippy::too_many_lines,
    reason = "one exhaustive dispatch table owns every surface operation"
)]
pub(crate) async fn handle_surface_operation(
    state: Arc<CoordinatorState>,
    outgoing: &Outgoing,
    connection_cancelled: &CancellationToken,
    session: SurfaceSession,
    request_id: u64,
    operation: SurfaceOperation,
) {
    let principal_id = session.principal_id;
    match operation {
        SurfaceOperation::ListDevices => {
            device_admin::list_devices(&state, outgoing, request_id, &session).await;
        }
        SurfaceOperation::RevokeDevice { device_id } => {
            device_admin::revoke_device(&state, outgoing, request_id, &session, device_id).await;
        }
        SurfaceOperation::CallHost { method, path, body } => {
            host_control_rcp::call_host(
                state,
                outgoing.clone(),
                connection_cancelled.child_token(),
                &session,
                request_id,
                HostRequest { method, path, body },
            )
            .await;
        }
        SurfaceOperation::ShareLink { share_id } => {
            crate::share_links::issue(&state, outgoing, request_id, &session, share_id).await;
        }
        SurfaceOperation::ApproveDevice { code } => {
            crate::device_admin::approve_device(&state, outgoing, request_id, &session, &code)
                .await;
        }
        SurfaceOperation::Push(operation) => {
            crate::push_tokens::handle(&state, outgoing, request_id, &session, operation).await;
        }
        SurfaceOperation::Notice(operation) => {
            crate::setup_notices::handle(&state, outgoing, request_id, &session, operation).await;
        }
        SurfaceOperation::ListTasks => {
            let result = list_tasks(&state, principal_id, request_id).await;
            send_reply(outgoing, request_id, result).await;
        }
        SurfaceOperation::OpenTask {
            task_id,
            node_id,
            target,
        } => {
            let task = TaskSpec {
                task_id,
                principal_id,
                node_id,
                target,
            };
            send_reply(
                outgoing,
                request_id,
                open_task(&state, request_id, task).await,
            )
            .await;
        }
        SurfaceOperation::Attach {
            task_id,
            after_sequence,
            live,
        } => {
            if let Err(error) = attach_surface(
                state,
                outgoing.clone(),
                connection_cancelled.child_token(),
                AttachRequest {
                    request_id,
                    task_id,
                    after_sequence,
                    principal_id,
                    live_activity: live,
                },
            )
            .await
            {
                send_control_error(outgoing, Some(request_id), &error).await;
            }
        }
        SurfaceOperation::Submit {
            task_id,
            command_id,
            input,
        } => {
            let result = submit_command(
                &state,
                outgoing,
                request_id,
                task_id,
                command_id,
                input,
                principal_id,
                session.surface,
            )
            .await;
            if let Err(error) = result {
                send_control_error(outgoing, Some(request_id), &error).await;
            }
        }
        SurfaceOperation::StopCommand {
            task_id,
            command_id,
        } => {
            let result = stop_command(&state, principal_id, request_id, task_id, command_id).await;
            send_reply(outgoing, request_id, result).await;
        }
        SurfaceOperation::DeleteTask { task_id } => {
            let result = delete_task(&state, principal_id, request_id, task_id).await;
            send_reply(outgoing, request_id, result).await;
        }
    }
}

async fn list_tasks(
    state: &CoordinatorState,
    principal_id: PrincipalId,
    request_id: u64,
) -> Result<ServerMessage, ControlError> {
    state
        .store
        .list_tasks(principal_id)
        .await
        .map(|tasks| ServerMessage::TaskList { request_id, tasks })
}

async fn open_task(
    state: &CoordinatorState,
    request_id: u64,
    task: TaskSpec,
) -> Result<ServerMessage, ControlError> {
    let task_id = task.task_id;
    crate::task_opening::open_task(state, task)
        .await
        .map(|()| ServerMessage::TaskOpened {
            request_id,
            task_id,
        })
}

async fn delete_task(
    state: &CoordinatorState,
    principal_id: PrincipalId,
    request_id: u64,
    task_id: TaskId,
) -> Result<ServerMessage, ControlError> {
    crate::task_deletion::delete_task(state, principal_id, task_id)
        .await
        .map(|()| ServerMessage::TaskDeleted {
            request_id,
            task_id,
        })
}

async fn stop_command(
    state: &CoordinatorState,
    principal_id: PrincipalId,
    request_id: u64,
    task_id: TaskId,
    command_id: CommandId,
) -> Result<ServerMessage, ControlError> {
    crate::command_stop::stop_command(state, principal_id, task_id, command_id)
        .await
        .map(|outcome| ServerMessage::StopAccepted {
            request_id,
            command_id,
            outcome,
        })
}

#[allow(
    clippy::too_many_arguments,
    reason = "these values form the complete authenticated command admission boundary"
)]
async fn submit_command(
    state: &CoordinatorState,
    outgoing: &Outgoing,
    request_id: u64,
    task_id: TaskId,
    command_id: CommandId,
    input: CommandInput,
    principal_id: PrincipalId,
    surface: SurfaceRef,
) -> Result<(), ControlError> {
    let task = state
        .store
        .load_task_for_principal(task_id, principal_id)
        .await?;
    let lifecycle = state.connection_lifecycle.lock().await;
    let node = state.nodes.lock().await.get(&task.node_id).cloned();
    let admission = state
        .store
        .admit_command(
            task_id,
            principal_id,
            surface,
            command_id,
            input,
            node.is_some(),
        )
        .await?;
    drop(lifecycle);
    let (command, event, pending) = match admission {
        CommandAdmission::NotAdmitted => {
            control_log::event(
                "warn",
                "command_rejected_node_offline",
                &serde_json::json!({
                    "task_id": task_id,
                    "command_id": command_id,
                    "node_id": task.node_id,
                }),
            );
            return Err(ControlError::node_offline());
        }
        CommandAdmission::Admitted { command, event } => (command, Some(*event), true),
        CommandAdmission::Existing { command, pending } => (command, None, pending),
    };
    control_log::event(
        "info",
        if event.is_some() {
            "command_admitted"
        } else {
            "command_admission_replayed"
        },
        &serde_json::json!({
            "task_id": task_id,
            "command_id": command.command_id,
            "node_id": task.node_id,
            "dispatched": pending && node.is_some(),
        }),
    );
    let _ = outgoing
        .send(ServerMessage::CommandAccepted {
            request_id,
            command_id: command.command_id,
        })
        .await;
    if let Some(event) = event {
        publish_task_event(state, event).await;
    }
    if let (true, Some(node)) = (pending, node) {
        let _ = node
            .outgoing
            .send(ServerMessage::Execute { task_id, command })
            .await;
    }
    Ok(())
}
