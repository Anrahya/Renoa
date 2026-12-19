//! RCP task resolution and command delivery for scheduled automation runs.

use std::time::Duration;

use renoa_local::{RunOutcome, ScheduledRun};
use renoa_protocol::{CommandId, CommandInput};
use renoa_rcp_client::{ClientError, Connection};
use renoa_rcp_wire::{ErrorCode, TaskId};
use tokio_util::sync::CancellationToken;

use super::{
    PAUSE,
    failures::Failures,
    outcome::{finished, refused},
};
use crate::{
    agent_targets,
    bridge::{NodeError, NodeRuntime},
    node_log,
    node_store::CommandOutcome,
};

/// Submits one run and waits for its result. Returns `None` at shutdown; the
/// run stays admitted and is delivered again after the restart.
pub(super) async fn deliver(
    runtime: &NodeRuntime,
    connection: &Connection,
    due: &ScheduledRun,
    shutdown: &CancellationToken,
    failures: &mut Failures,
) -> Result<Option<RunOutcome>, NodeError> {
    let run = &due.run;
    let command_id = CommandId::from_uuid(run.id);
    // A run delivered again, after its result could not be recorded or the
    // node restarted, stays in the task it already executes in, whatever the
    // task resolution would pick now. One that already ended is not sent
    // again: the ledger's outcome stands, whatever the coordinator would say.
    let recorded = runtime.state.task_of_command(command_id).await?;
    if let Some(task_id) = recorded
        && let Some(outcome) = runtime.state.outcome(command_id).await?
    {
        return Ok(Some(finished(outcome, run, task_id)));
    }
    let task_id = match recorded {
        Some(task_id) => task_id,
        None => match task_for(runtime, connection, due, shutdown, failures).await? {
            Resolution::Task(task_id) => task_id,
            Resolution::Refused(reason) => return Ok(Some(refused(due, None, &reason))),
            Resolution::Shutdown => return Ok(None),
        },
    };
    loop {
        match connection
            .submit(task_id, command_id, submission(due))
            .await
        {
            Ok(()) => break,
            Err(error) if error.code() == Some(ErrorCode::NodeOffline) => {
                if !pause(shutdown, PAUSE).await {
                    return Ok(None);
                }
            }
            Err(error @ ClientError::Rejected { .. }) => {
                return Ok(Some(refused(due, Some(task_id), &error.to_string())));
            }
            Err(error) => return Err(error.into()),
        }
    }
    node_log::event(
        "info",
        "automation_submitted",
        &serde_json::json!({
            "automation_id": run.automation_id,
            "run_id": run.id,
            "command_id": command_id,
            "task_id": task_id,
            "due_ms": run.due_ms,
            "late_ms": run.admitted_at_ms.saturating_sub(run.due_ms),
        }),
    );
    Ok(wait_for_outcome(runtime, command_id, shutdown)
        .await?
        .map(|outcome| finished(outcome, run, task_id)))
}

/// The run's command input: its submission, quiet for a heartbeat's run.
fn submission(due: &ScheduledRun) -> CommandInput {
    CommandInput::from_text(due.run.submission.clone()).quiet_if(due.quiet)
}

enum Resolution {
    Task(TaskId),
    Refused(String),
    Shutdown,
}

/// The task a run is submitted to: its conversation's, or else, unless it goes
/// only there, the automation's own, opened here when the run first needs it.
async fn task_for(
    runtime: &NodeRuntime,
    connection: &Connection,
    due: &ScheduledRun,
    shutdown: &CancellationToken,
    failures: &mut Failures,
) -> Result<Resolution, NodeError> {
    if let Some(session) = due.origin_session_id
        && let Some(task_id) = runtime.state.task_for_session(session).await?
    {
        return Ok(Resolution::Task(task_id));
    }
    if due.origin_required {
        return Ok(Resolution::Refused(
            "its conversation is not open here".to_owned(),
        ));
    }
    let agent_id = due.run.agent_id;
    let task_id = TaskId::from_uuid(due.run.automation_id);
    let target = agent_targets::target(agent_id);
    loop {
        let mut delay = PAUSE;
        let nodes = connection
            .list_targets()
            .await?
            .into_iter()
            .filter(|summary| summary.target == target)
            .map(|summary| summary.node_id)
            .collect::<Vec<_>>();
        match nodes.as_slice() {
            [node_id] => match connection
                .open_task(task_id, *node_id, target.clone())
                .await
            {
                Ok(()) => return Ok(Resolution::Task(task_id)),
                Err(error) if error.code() == Some(ErrorCode::NodeOffline) => {}
                Err(error @ ClientError::Rejected { .. }) => {
                    return Ok(Resolution::Refused(error.to_string()));
                }
                Err(error) => return Err(error.into()),
            },
            // This node advertises every Host agent soon after it connects, so
            // only an agent the Host no longer has stays unadvertised.
            [] => match runtime.host.agent_definition(agent_id).await {
                // The Host answered, so the heartbeat resumes on its next tick.
                Ok(Some(_)) => {
                    failures.cleared();
                }
                Ok(None) => {
                    return Ok(Resolution::Refused(format!(
                        "agent {agent_id} no longer exists"
                    )));
                }
                Err(error) => delay = failures.met(&error),
            },
            _ => {
                return Ok(Resolution::Refused(format!(
                    "more than one node advertises `{}`",
                    target.as_str()
                )));
            }
        }
        if !pause(shutdown, delay).await {
            return Ok(Resolution::Shutdown);
        }
    }
}

async fn wait_for_outcome(
    runtime: &NodeRuntime,
    command_id: CommandId,
    shutdown: &CancellationToken,
) -> Result<Option<CommandOutcome>, NodeError> {
    let mut commits = runtime.commits.subscribe();
    loop {
        if let Some(outcome) = runtime.state.outcome(command_id).await? {
            return Ok(Some(outcome));
        }
        tokio::select! {
            () = shutdown.cancelled() => return Ok(None),
            changed = commits.changed() => changed.map_err(|_| {
                NodeError::Protocol("local commit signal closed".to_owned())
            })?,
        }
    }
}

/// Waits before a retry. Returns `false` when the node is shutting down.
async fn pause(shutdown: &CancellationToken, delay: Duration) -> bool {
    tokio::select! {
        () = shutdown.cancelled() => false,
        () = tokio::time::sleep(delay) => true,
    }
}
