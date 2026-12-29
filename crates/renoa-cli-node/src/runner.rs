//! Per-task serial execution, built-in `/new` and `/status` commands, and
//! live activity forwarding.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use renoa_protocol::{
    Author, CommandId, ExecutionEventKind, ExecutionTerminal, LiveActivity, TargetCard,
};
use renoa_rcp_wire::TaskId;
use tokio::{
    sync::{broadcast, mpsc, watch},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

use crate::{
    NodeError,
    config::TargetConfig,
    harness::{self, HarnessEvent, TurnFailure, TurnRequest},
    store::{CliStore, CommandRecord},
};

const MAX_ASSISTANT_JSON_BYTES: usize = 768 * 1024;
const MAX_ERROR_JSON_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct LiveFrame {
    pub(crate) task_id: TaskId,
    pub(crate) command_id: CommandId,
    pub(crate) activity: LiveActivity,
}

pub(crate) struct CliRuntime {
    targets: HashMap<String, TargetConfig>,
    cards: Vec<TargetCard>,
    pub(crate) store: CliStore,
    commits: watch::Sender<u64>,
    pub(crate) live: broadcast::Sender<LiveFrame>,
    active_cancels: Mutex<HashMap<CommandId, CancellationToken>>,
}

impl CliRuntime {
    pub(crate) fn new(
        targets: Vec<TargetConfig>,
        store: CliStore,
        commits: watch::Sender<u64>,
        live: broadcast::Sender<LiveFrame>,
    ) -> Self {
        let cards = targets.iter().map(TargetConfig::card).collect();
        let by_id = targets
            .into_iter()
            .map(|target| (target.id.clone(), target))
            .collect();
        Self {
            targets: by_id,
            cards,
            store,
            commits,
            live,
            active_cancels: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn advertised_targets(&self) -> Vec<TargetCard> {
        self.cards.clone()
    }

    pub(crate) fn signal_commit(&self) {
        self.commits
            .send_modify(|value| *value = value.wrapping_add(1));
    }

    pub(crate) async fn stop(
        &self,
        task_id: TaskId,
        command_id: CommandId,
    ) -> Result<(), NodeError> {
        self.store.record_stop(task_id, command_id).await?;
        let guard = self
            .active_cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(token) = guard.get(&command_id) {
            token.cancel();
        }
        Ok(())
    }

    fn register_cancel(
        self: &Arc<Self>,
        command_id: CommandId,
        token: CancellationToken,
    ) -> CancelGuard {
        self.active_cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(command_id, token);
        CancelGuard {
            runtime: Arc::clone(self),
            command_id,
        }
    }

    fn emit_live(&self, task_id: TaskId, command_id: CommandId, activity: LiveActivity) {
        let _ = self.live.send(LiveFrame {
            task_id,
            command_id,
            activity,
        });
    }
}

struct CancelGuard {
    runtime: Arc<CliRuntime>,
    command_id: CommandId,
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        self.runtime
            .active_cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.command_id);
    }
}

#[derive(Default)]
pub(crate) struct RunningTasks {
    active: HashMap<TaskId, CancellationToken>,
    join_set: JoinSet<(TaskId, Result<(), NodeError>)>,
}

impl RunningTasks {
    pub(crate) fn is_empty(&self) -> bool {
        self.join_set.is_empty()
    }

    pub(crate) async fn schedule_pending(
        &mut self,
        runtime: Arc<CliRuntime>,
    ) -> Result<(), NodeError> {
        let runnable = runtime.store.load_runnable().await?;
        for record in runnable {
            if self.active.contains_key(&record.task_id) {
                continue;
            }
            let cancel = CancellationToken::new();
            let task_id = record.task_id;
            let command_id = record.command.command_id;
            let guard = runtime.register_cancel(command_id, cancel.clone());
            self.active.insert(task_id, cancel.clone());
            let rt = Arc::clone(&runtime);
            self.join_set.spawn(async move {
                let _guard = guard;
                let res = execute_command(rt, record, cancel).await;
                (task_id, res)
            });
        }
        Ok(())
    }

    pub(crate) async fn join_next(&mut self) -> Option<Result<(), NodeError>> {
        let completed = self.join_set.join_next().await?;
        match completed {
            Ok((task_id, result)) => {
                self.active.remove(&task_id);
                Some(result)
            }
            Err(error) => Some(Err(NodeError::Protocol(format!(
                "execution task panicked: {error}"
            )))),
        }
    }

    pub(crate) async fn cancel_and_drain(&mut self) {
        for (_, token) in self.active.drain() {
            token.cancel();
        }
        while self.join_set.join_next().await.is_some() {}
    }
}

async fn execute_command(
    runtime: Arc<CliRuntime>,
    record: CommandRecord,
    cancel: CancellationToken,
) -> Result<(), NodeError> {
    let command_id = record.command.command_id;
    let task_id = record.task_id;

    if runtime.store.stop_requested(command_id).await? {
        cancel.cancel();
    }
    if cancel.is_cancelled() {
        let terminal = if runtime.store.stop_requested(command_id).await? {
            ExecutionTerminal::Cancelled {
                reason: "stopped before execution started".to_owned(),
            }
        } else {
            ExecutionTerminal::Failed {
                error: "CLI bridge shut down before turn started".to_owned(),
            }
        };
        return finish_unstarted(&runtime, command_id, terminal).await;
    }

    let target = match validate_target(&runtime, &record) {
        Ok(target) => target,
        Err(reason) => {
            return finish_unstarted(
                &runtime,
                command_id,
                ExecutionTerminal::Failed { error: reason },
            )
            .await;
        }
    };

    let prompt = record.command.input.text().trim();
    if record.command.origin.is_none()
        && let Some(reply) = handle_meta_command(&runtime, task_id, &target, prompt).await?
    {
        runtime
            .store
            .append_events(
                command_id,
                vec![
                    ExecutionEventKind::ExecutionStarted,
                    ExecutionEventKind::TurnStarted,
                    ExecutionEventKind::AssistantMessage {
                        text: reply,
                        note: false,
                    },
                    ExecutionEventKind::ExecutionTerminated {
                        terminal: ExecutionTerminal::Completed,
                    },
                ],
            )
            .await?;
        runtime.signal_commit();
        return Ok(());
    }

    run_harness_turn(runtime, record, target, cancel).await
}

fn validate_target(runtime: &CliRuntime, record: &CommandRecord) -> Result<TargetConfig, String> {
    if !matches!(record.command.input.author(), Author::Principal) {
        return Err("CLI bridge targets accept commands only from the owner".to_owned());
    }
    if !record.command.input.attachments().is_empty() {
        return Err("attachments are not supported on CLI bridge targets".to_owned());
    }
    runtime
        .targets
        .get(record.command.target.as_str())
        .cloned()
        .ok_or_else(|| {
            format!(
                "target `{}` is not configured on this CLI node",
                record.command.target.as_str()
            )
        })
}

async fn run_harness_turn(
    runtime: Arc<CliRuntime>,
    record: CommandRecord,
    target: TargetConfig,
    cancel: CancellationToken,
) -> Result<(), NodeError> {
    let command_id = record.command.command_id;
    let task_id = record.task_id;
    runtime
        .store
        .append_events(
            command_id,
            vec![
                ExecutionEventKind::ExecutionStarted,
                ExecutionEventKind::TurnStarted,
            ],
        )
        .await?;
    runtime.signal_commit();

    let request = TurnRequest {
        prompt: format_prompt(&record),
        session_id: runtime.store.get_session_id(task_id).await?,
    };
    let (event_tx, mut event_rx) = mpsc::channel::<HarnessEvent>(256);
    let rt_live = Arc::clone(&runtime);
    let target_id = target.id.clone();
    let forwarder = tokio::spawn(async move {
        let mut seq = 0_u64;
        while let Some(ev) = event_rx.recv().await {
            match ev {
                HarnessEvent::SessionId(sid) => {
                    rt_live
                        .store
                        .set_session_id(task_id, target_id.clone(), Some(sid))
                        .await?;
                }
                HarnessEvent::TextReset => {
                    seq = 0;
                    rt_live.emit_live(task_id, command_id, LiveActivity::TextReset);
                }
                HarnessEvent::TextDelta(text) => {
                    rt_live.emit_live(
                        task_id,
                        command_id,
                        LiveActivity::TextDelta {
                            sequence: seq,
                            text,
                        },
                    );
                    seq = seq.saturating_add(1);
                }
                HarnessEvent::Activity(text) => {
                    rt_live.emit_live(task_id, command_id, LiveActivity::Activity { text });
                }
            }
        }
        Ok::<(), NodeError>(())
    });

    let outcome = harness::run_turn(&target, &request, event_tx, cancel).await;
    forwarder
        .await
        .map_err(|error| NodeError::Protocol(format!("live forwarder panicked: {error}")))??;
    commit_outcome(&runtime, task_id, command_id, &target.id, outcome).await
}

async fn commit_outcome(
    runtime: &CliRuntime,
    task_id: TaskId,
    command_id: CommandId,
    target_id: &str,
    outcome: Result<harness::TurnOutput, TurnFailure>,
) -> Result<(), NodeError> {
    match outcome {
        Ok(output) => {
            if let Some(sid) = output.session_id {
                runtime
                    .store
                    .set_session_id(task_id, target_id.to_owned(), Some(sid))
                    .await?;
            }
            let text = bound_json_string(
                &output.text,
                MAX_ASSISTANT_JSON_BYTES,
                "\n\n[Output truncated to fit RCP frame limit]",
            );
            let mut events = Vec::new();
            if !text.is_empty() {
                events.push(ExecutionEventKind::AssistantMessage { text, note: false });
            }
            events.push(ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Completed,
            });
            runtime.store.append_events(command_id, events).await?;
        }
        Err(TurnFailure::Cancelled) => {
            let terminal = if runtime.store.stop_requested(command_id).await? {
                ExecutionTerminal::Cancelled {
                    reason: "stopped by owner".to_owned(),
                }
            } else {
                ExecutionTerminal::Failed {
                    error: "CLI bridge shut down while turn was running".to_owned(),
                }
            };
            runtime
                .store
                .append_events(
                    command_id,
                    vec![ExecutionEventKind::ExecutionTerminated { terminal }],
                )
                .await?;
        }
        Err(TurnFailure::Failed(error)) => {
            let bounded = bound_json_string(&error, MAX_ERROR_JSON_BYTES, "… [truncated]");
            runtime
                .store
                .append_events(
                    command_id,
                    vec![ExecutionEventKind::ExecutionTerminated {
                        terminal: ExecutionTerminal::Failed { error: bounded },
                    }],
                )
                .await?;
        }
    }
    runtime.signal_commit();
    Ok(())
}

async fn finish_unstarted(
    runtime: &CliRuntime,
    command_id: CommandId,
    terminal: ExecutionTerminal,
) -> Result<(), NodeError> {
    runtime
        .store
        .append_events(
            command_id,
            vec![
                ExecutionEventKind::ExecutionStarted,
                ExecutionEventKind::ExecutionTerminated { terminal },
            ],
        )
        .await?;
    runtime.signal_commit();
    Ok(())
}

async fn handle_meta_command(
    runtime: &CliRuntime,
    task_id: TaskId,
    target: &TargetConfig,
    prompt: &str,
) -> Result<Option<String>, NodeError> {
    match prompt {
        "/new" | "/reset" => {
            runtime
                .store
                .set_session_id(task_id, target.id.clone(), None)
                .await?;
            Ok(Some(format!(
                "Started a fresh {} session. Shared files in `{}` are untouched.",
                target.harness.label(),
                target.workspace.display()
            )))
        }
        "/status" => {
            let sid = runtime.store.get_session_id(task_id).await?;
            let sid_str = sid.as_deref().unwrap_or("none (new session)");
            Ok(Some(format!(
                "Target: `{}`\nHarness: `{}`\nWorkspace: `{}`\nTurbo: `{}`\nSession: `{sid_str}`",
                target.id,
                target.harness.label(),
                target.workspace.display(),
                target.turbo
            )))
        }
        _ => Ok(None),
    }
}

fn format_prompt(record: &CommandRecord) -> String {
    let text = record.command.input.text();
    if let Some(origin) = &record.command.origin {
        format!(
            "[Message from {} ({})]:\n{text}",
            origin.name,
            origin.from.as_str()
        )
    } else {
        text.to_owned()
    }
}

/// Bounds `raw` so its JSON-encoded representation (including escape expansion)
/// fits within `max_json_bytes`.
fn bound_json_string(raw: &str, max_json_bytes: usize, suffix: &str) -> String {
    if json_string_len(raw) <= max_json_bytes {
        return raw.to_owned();
    }
    let suffix_json_len = json_string_len(suffix);
    let budget = max_json_bytes.saturating_sub(suffix_json_len);
    let mut lo = 0_usize;
    let mut hi = raw.len();
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let mut cut = mid;
        while cut > lo && !raw.is_char_boundary(cut) {
            cut -= 1;
        }
        if cut == lo {
            break;
        }
        if json_string_len(&raw[..cut]) <= budget {
            lo = cut;
        } else {
            hi = cut.saturating_sub(1);
        }
    }
    format!("{}{suffix}", &raw[..lo])
}

fn json_string_len(value: &str) -> usize {
    serde_json::to_string(value).map_or(value.len() * 6 + 2, |encoded| encoded.len())
}
