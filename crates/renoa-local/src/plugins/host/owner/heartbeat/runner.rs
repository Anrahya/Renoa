//! Executes a `renoa.owner` heartbeat run on the Host inside the agent's
//! latest owner conversation as a receipted background turn (or a fallback
//! background session when the agent has no conversation yet), and closes any
//! stale heartbeat left unfinished by a crash.

use std::path::PathBuf;

use renoa_agent::StopReason;
use renoa_kernel::{AgentId, CommandId};
use rusqlite::OptionalExtension as _;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    hours, idle_id, idle_minutes,
    pin::{self, FrozenHeartbeat},
    prompt, receipt,
};
use crate::{
    AgentSession, AutomationRun, LocalHost, LocalHostError, LocalTurnOutcome, RunStatus,
    host::catalog,
    plugins::{
        PluginError,
        host::{
            HostPluginId,
            memory::{self, note_pass},
            state,
            triggers::Ended,
        },
    },
};

/// Skip a steady heartbeat if the owner sent a message within this window.
const ACTIVE_CHAT_GUARD_MS: i64 = 15 * 60_000;
/// Grace slack when verifying an idle check is still past the quiet threshold.
const IDLE_SLACK_MS: i64 = 30_000;

struct TargetConversation {
    session: Uuid,
    principal: Uuid,
    workspace: PathBuf,
    last_activity_ms: i64,
}

/// Runs one admitted heartbeat (`steady` or `idle`) as of `now_ms`.
///
/// If a prior attempt froze a pin for `run.id` before crashing, recovery always
/// targets that exact frozen `(session_id, principal, prompt)` so replay or
/// cancellation never hits `CommandConflict` or `RuntimeMismatch` and never
/// orphans an unfinished operation.
pub(crate) async fn run(
    host: &LocalHost,
    run: &AutomationRun,
    now_ms: i64,
) -> Result<Ended, LocalHostError> {
    let data_directory = host.home().path().to_path_buf();
    let run_id = run.id;
    let frozen = tokio::task::spawn_blocking(move || pin::load(&data_directory, run_id))
        .await?
        .map_err(LocalHostError::from)?;
    if let Some(pin) = frozen {
        return resume_frozen(host, run.agent_id, pin).await;
    }
    if host.memory_runs_stopped() {
        return Err(LocalHostError::Plugin(PluginError::Unavailable(
            "background runs are draining".to_owned(),
        )));
    }
    run_fresh(host, run, now_ms).await
}

async fn resume_frozen(
    host: &LocalHost,
    agent: AgentId,
    pin: FrozenHeartbeat,
) -> Result<Ended, LocalHostError> {
    if !host.has_session(pin.session_id)? {
        return Ok(Ended {
            status: RunStatus::Skipped,
            output: "Target conversation no longer exists.".to_owned(),
            failed_tool_calls: None,
        });
    }
    let claim = CancellationToken::new();
    let Some(session) = host
        .open_for_note_pass(agent, pin.session_id, &pin.workspace, &claim)
        .await?
    else {
        return Err(LocalHostError::Plugin(PluginError::Unavailable(
            "frozen heartbeat session is busy or draining".to_owned(),
        )));
    };
    let outcome = session
        .execute_heartbeat(pin.run_id, &pin.prompt, pin.principal, claim)
        .await?;
    let messages = session
        .command_messages(pin.run_id)
        .await
        .unwrap_or_default();
    settle_frozen(host, agent, &pin, outcome, &messages).await
}

async fn run_fresh(
    host: &LocalHost,
    run: &AutomationRun,
    now_ms: i64,
) -> Result<Ended, LocalHostError> {
    let agent = run.agent_id;
    let is_idle = run.automation_id == idle_id(agent);
    let database = host.database().to_path_buf();
    let (enabled, steady_hours, idle_min, conversation) =
        tokio::task::spawn_blocking(move || -> Result<_, PluginError> {
            let db = catalog::open_verified(&database)?;
            let enabled = state::enabled_in(&db, agent, HostPluginId::Owner)?;
            let steady_hours = hours(&db, agent)?;
            let idle_min = idle_minutes(&db, agent)?;
            let conversation = latest_conversation(&db, agent)?;
            Ok((enabled, steady_hours, idle_min, conversation))
        })
        .await?
        .map_err(LocalHostError::from)?;

    if !enabled || steady_hours == 0 || (is_idle && idle_min == 0) {
        return Ok(skipped("Heartbeat is turned off for this agent."));
    }
    if let Some(reason) = guard_activity(conversation.as_ref(), is_idle, idle_min, now_ms) {
        return Ok(skipped(reason));
    }

    let claim = CancellationToken::new();
    let (session, session_id, workspace, principal) =
        match claim_target(host, agent, run.automation_id, conversation, &claim).await? {
            ClaimResult::Claimed(claimed) => claimed,
            ClaimResult::Skipped(reason) => return Ok(skipped(reason)),
        };

    // Close any stale background pass or prior heartbeat in this session before
    // admitting a new receipted command.
    let _ = note_pass::close_stale(&session).await;
    let _ = close_stale_except(&session, Some(run.id)).await;
    if claim.is_cancelled() {
        return Ok(skipped("Preempted by owner activity."));
    }

    let database = host.database().to_path_buf();
    let data_directory = host.home().path().to_path_buf();
    let idle_arg = is_idle.then_some(idle_min);
    let built = tokio::task::spawn_blocking(move || {
        let db = catalog::open_verified(&database)?;
        prompt::build(&db, &data_directory, agent, principal, idle_arg, now_ms)
    })
    .await?
    .map_err(LocalHostError::from)?;

    let frozen = FrozenHeartbeat {
        run_id: run.id,
        session_id,
        workspace,
        principal,
        prompt: built.prompt,
        local_now: built.local_now.to_string(),
        quiet_session_ids: built.quiet_session_ids,
        quiet_timed: built
            .quiet_timed
            .into_iter()
            .map(|(id, due)| (id, due.to_string()))
            .collect(),
        closed: false,
    };
    let data_directory = host.home().path().to_path_buf();
    let pin_copy = frozen.clone();
    tokio::task::spawn_blocking(move || pin::freeze(&data_directory, &pin_copy))
        .await?
        .map_err(LocalHostError::from)?;

    let outcome = session
        .execute_heartbeat(frozen.run_id, &frozen.prompt, frozen.principal, claim)
        .await?;
    let messages = session.command_messages(run.id).await.unwrap_or_default();
    // Keep the pin until `AutomationScheduler::finish_plugin_run` commits.
    settle_frozen(host, agent, &frozen, outcome, &messages).await
}

enum ClaimResult {
    Claimed((crate::host::ClaimedSession, Uuid, PathBuf, Option<Uuid>)),
    Skipped(&'static str),
}

async fn claim_target(
    host: &LocalHost,
    agent: AgentId,
    automation_id: Uuid,
    conversation: Option<TargetConversation>,
    claim: &CancellationToken,
) -> Result<ClaimResult, LocalHostError> {
    let (session_id, workspace, principal) = if let Some(conv) = conversation {
        (conv.session, conv.workspace, Some(conv.principal))
    } else {
        let workspace = host.agent_workspace(agent).await?;
        let _ = host
            .ensure_agent_session(agent, &workspace, automation_id)
            .await?;
        (automation_id, workspace, None)
    };
    let Some(session) = host
        .open_for_note_pass(agent, session_id, &workspace, claim)
        .await?
    else {
        if host.memory_runs_stopped() {
            return Err(LocalHostError::Plugin(PluginError::Unavailable(
                "background runs are draining".to_owned(),
            )));
        }
        return Ok(ClaimResult::Skipped(
            "Conversation is active right now; skipped.",
        ));
    };
    Ok(ClaimResult::Claimed((
        session, session_id, workspace, principal,
    )))
}

fn guard_activity(
    conversation: Option<&TargetConversation>,
    is_idle: bool,
    idle_min: u16,
    now_ms: i64,
) -> Option<&'static str> {
    if let Some(conv) = conversation {
        let quiet_ms = now_ms.saturating_sub(conv.last_activity_ms);
        if is_idle {
            let needed_ms = i64::from(idle_min) * 60_000;
            if quiet_ms + IDLE_SLACK_MS < needed_ms {
                return Some("Owner resumed chatting before the idle check; skipped.");
            }
        } else if quiet_ms < ACTIVE_CHAT_GUARD_MS {
            return Some("Owner was active recently; skipped.");
        }
        None
    } else if is_idle {
        Some("No owner conversation exists for this idle check.")
    } else {
        None
    }
}

async fn settle_frozen(
    host: &LocalHost,
    agent: AgentId,
    pin: &FrozenHeartbeat,
    outcome: LocalTurnOutcome,
    messages: &[renoa_agent::Message],
) -> Result<Ended, LocalHostError> {
    let failed = u32::try_from(note_pass::failed_calls(messages)).unwrap_or(u32::MAX);
    match outcome {
        LocalTurnOutcome::Completed {
            stop_reason: StopReason::Stop,
            ..
        } => {
            // Only mark quiet nudges fired when the turn stopped cleanly with
            // zero tool failures; if a tool failed (e.g. expired auth), keep
            // the quiet nudges live so a later heartbeat retries once fixed.
            if failed == 0
                && let Some(principal) = pin.principal
                && (!pin.quiet_session_ids.is_empty() || !pin.quiet_timed.is_empty())
            {
                let data_directory = host.home().path().to_path_buf();
                let pin = pin.clone();
                let recorded = tokio::task::spawn_blocking(move || {
                    let local_now = pin.parsed_local_now()?;
                    let timed = pin.parsed_quiet_timed()?;
                    record_quiet_fired(
                        &data_directory,
                        principal,
                        local_now,
                        &pin.quiet_session_ids,
                        &timed,
                    )
                })
                .await?;
                if let Err(error) = recorded {
                    renoa_telemetry::event(
                        "renoa.host",
                        "warn",
                        "heartbeat_quiet_nudge_unrecorded",
                        &serde_json::json!({
                            "agent_id": agent,
                            "principal_id": principal,
                            "error": error.to_string(),
                        }),
                    );
                }
            }
            Ok(Ended {
                status: RunStatus::Succeeded,
                output: receipt::run_summary(messages),
                failed_tool_calls: Some(failed),
            })
        }
        LocalTurnOutcome::WaitingForInput { .. } => Ok(Ended {
            status: RunStatus::Succeeded,
            output: receipt::run_summary(messages),
            failed_tool_calls: Some(failed),
        }),
        LocalTurnOutcome::Cancelled => Ok(Ended {
            status: RunStatus::Skipped,
            output: "Preempted by owner activity.".to_owned(),
            failed_tool_calls: Some(failed),
        }),
        LocalTurnOutcome::Completed { stop_reason, .. } => Ok(Ended {
            status: RunStatus::Failed,
            output: format!("Heartbeat stopped early ({stop_reason:?})."),
            failed_tool_calls: Some(failed),
        }),
        LocalTurnOutcome::Failed { reason } => Ok(Ended {
            status: RunStatus::Failed,
            output: reason,
            failed_tool_calls: Some(failed),
        }),
        LocalTurnOutcome::Compacted { .. } => Ok(Ended {
            status: RunStatus::Failed,
            output: "Heartbeat ended in unexpected compaction.".to_owned(),
            failed_tool_calls: Some(failed),
        }),
    }
}

/// Closes any heartbeat command a crashed process left admitted and unfinished
/// in `session` so the owner's next message or another background pass is
/// never blocked. Uses the exact frozen `(prompt, principal)` from disk.
pub(crate) async fn close_stale(session: &AgentSession) -> Result<(), PluginError> {
    close_stale_except(session, None).await
}

async fn close_stale_except(
    session: &AgentSession,
    skip_run: Option<Uuid>,
) -> Result<(), PluginError> {
    let at = session.pass_ref();
    let data_directory = at.data_directory.clone();
    let session_id = at.session;
    let pins = tokio::task::spawn_blocking(move || pin::for_session(&data_directory, session_id))
        .await
        .map_err(|error| PluginError::Unavailable(error.to_string()))??;

    for mut pin in pins {
        if skip_run == Some(pin.run_id) {
            continue;
        }
        // A pin whose automation run is no longer pending (finished, pruned by
        // retention, or deleted) only needs any unfinished kernel operation
        // closed before the leftover pin file is unlinked.
        let database = at.database.clone();
        let run_id = pin.run_id;
        let run_pending: bool = tokio::task::spawn_blocking(move || -> Result<_, PluginError> {
            let db = catalog::open_verified(&database)?;
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM host_automation_runs WHERE id = ?1 AND output IS NULL)",
                [run_id.to_string()],
                |row| row.get::<_, bool>(0),
            )?)
        })
        .await
        .map_err(|error| PluginError::Unavailable(error.to_string()))??;
        if !run_pending {
            if !pin.closed {
                let standing = session
                    .command_standing(CommandId::from_uuid(pin.run_id))
                    .map_err(|error| PluginError::Unavailable(error.to_string()))?;
                if standing.admitted {
                    let cancelled = CancellationToken::new();
                    cancelled.cancel();
                    let _ = session
                        .execute_heartbeat(pin.run_id, &pin.prompt, pin.principal, cancelled)
                        .await
                        .map_err(|error| PluginError::Unavailable(error.to_string()))?;
                }
            }
            pin::remove(&at.data_directory, pin.run_id);
            continue;
        }
        if pin.closed {
            continue;
        }
        let standing = session
            .command_standing(CommandId::from_uuid(pin.run_id))
            .map_err(|error| PluginError::Unavailable(error.to_string()))?;
        if standing.admitted {
            let cancelled = CancellationToken::new();
            cancelled.cancel();
            let _ = session
                .execute_heartbeat(pin.run_id, &pin.prompt, pin.principal, cancelled)
                .await
                .map_err(|error| PluginError::Unavailable(error.to_string()))?;
            pin.closed = true;
            let data_directory = at.data_directory.clone();
            let updated = pin.clone();
            let _ =
                tokio::task::spawn_blocking(move || pin::freeze(&data_directory, &updated)).await;
        }
    }
    Ok(())
}

fn skipped(message: &str) -> Ended {
    Ended {
        status: RunStatus::Skipped,
        output: message.to_owned(),
        failed_tool_calls: None,
    }
}

fn latest_conversation(
    db: &rusqlite::Connection,
    agent: AgentId,
) -> Result<Option<TargetConversation>, PluginError> {
    // Only read `host_memory_conversations` while `agent` is the active
    // `renoa.memory` driver so stale frozen rows are never used when memory is
    // off or main agent moved elsewhere.
    if memory::nightly::driver(db)? != Some(agent) {
        return Ok(None);
    }
    // Only target `host_memory_conversations` when there is a single principal
    // (the Host owner) so the owner's feed and heartbeat receipts can never
    // leak into another contact's conversation.
    let single_principal: bool = db.query_row(
        "SELECT count(DISTINCT principal_id) = 1 FROM host_memory_conversations WHERE agent_id = ?1",
        [agent.to_string()],
        |row| row.get(0),
    )?;
    if !single_principal {
        return Ok(None);
    }
    let row: Option<(String, String, String, i64)> = db
        .query_row(
            "SELECT session_id, principal_id, workspace, last_activity_ms
             FROM host_memory_conversations
             WHERE agent_id = ?1
             ORDER BY last_activity_ms DESC, session_id
             LIMIT 1",
            [agent.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    let Some((session, principal, workspace, last_activity_ms)) = row else {
        return Ok(None);
    };
    let parse = |value: &str| {
        Uuid::parse_str(value)
            .map_err(|error| PluginError::Invalid(format!("stored conversation id: {error}")))
    };
    Ok(Some(TargetConversation {
        session: parse(&session)?,
        principal: parse(&principal)?,
        workspace: PathBuf::from(workspace),
        last_activity_ms,
    }))
}

fn record_quiet_fired(
    data_directory: &std::path::Path,
    principal: Uuid,
    now: jiff::civil::DateTime,
    session_ids: &[String],
    timed: &[(String, jiff::civil::DateTime)],
) -> Result<(), PluginError> {
    let Some(memory) = memory::for_jobs(data_directory, principal)
        .map_err(|error| PluginError::Unavailable(error.to_string()))?
    else {
        return Ok(());
    };
    for id in session_ids {
        memory
            .record_fired(id, None, now)
            .map_err(|error| PluginError::Unavailable(error.to_string()))?;
    }
    for (id, due) in timed {
        memory
            .record_fired(id, Some(*due), now)
            .map_err(|error| PluginError::Unavailable(error.to_string()))?;
    }
    Ok(())
}
