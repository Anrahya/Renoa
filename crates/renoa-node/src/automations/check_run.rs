//! Bounded background pool for Host-evaluated Code Mode automation checks.
//!
//! Runs up to [`MAX_IN_FLIGHT`] due checks concurrently beside agent automation
//! delivery and compiled plugin triggers, committing each result atomically,
//! backing off per-automation on commit errors or panics, and draining
//! in-flight checks cleanly before shutdown/deploy.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use renoa_local::{AutomationScheduler, CheckCommit};
use tokio::{sync::Notify, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{PAUSE, now_ms};
use crate::{bridge::NodeRuntime, node_log};

/// Minimum sleep between check poll iterations so sub-minute watches align
/// closely with their due timestamp without busy-polling.
const MIN_CHECK_SLEEP: Duration = Duration::from_millis(100);

/// Independently polls, evaluates, and reaps due automation checks on the
/// scheduler's lease so long-running agent deliveries never block watches.
pub(super) async fn run_loop(
    runtime: Arc<NodeRuntime>,
    scheduler: Arc<AutomationScheduler>,
    wake_notify: Arc<Notify>,
    shutdown: CancellationToken,
    drain: CancellationToken,
) {
    let mut pool = CheckPool::default();
    loop {
        if shutdown.is_cancelled() || drain.is_cancelled() {
            break;
        }
        pool.reap().await;
        pool.pump(&runtime, &scheduler, &wake_notify, &shutdown)
            .await;
        let sleep_for = next_sleep(&scheduler, &pool).await;
        tokio::select! {
            () = shutdown.cancelled() => break,
            () = drain.cancelled() => break,
            () = tokio::time::sleep(sleep_for) => {}
        }
    }
    pool.drain(&shutdown).await;
}

async fn next_sleep(scheduler: &AutomationScheduler, pool: &CheckPool) -> Duration {
    let Ok(now) = now_ms() else {
        return PAUSE;
    };
    let excluded = pool.excluded_ids(Instant::now());
    let Ok(Some(due_ms)) = scheduler.next_check_due_ms(excluded).await else {
        return PAUSE;
    };
    let delta_ms = u64::try_from(due_ms.saturating_sub(now)).unwrap_or(0);
    Duration::from_millis(delta_ms).clamp(MIN_CHECK_SLEEP, PAUSE)
}

const MAX_IN_FLIGHT: usize = 2;
const INITIAL_BACKOFF: Duration = Duration::from_secs(2);
const MAX_BACKOFF: Duration = Duration::from_secs(300);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskOutcome {
    Clean,
    RetryableFailure,
}

struct InFlightCheck {
    automation_id: Uuid,
    handle: JoinHandle<TaskOutcome>,
}

struct BackoffEntry {
    failures: u32,
    hold_until: Instant,
}

#[derive(Default)]
pub(super) struct CheckPool {
    tasks: Vec<InFlightCheck>,
    backoff: HashMap<Uuid, BackoffEntry>,
}

impl Drop for CheckPool {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.handle.abort();
        }
    }
}

impl CheckPool {
    fn record_failure(&mut self, automation_id: Uuid, now: Instant) -> (u32, Duration) {
        let entry = self.backoff.entry(automation_id).or_insert(BackoffEntry {
            failures: 0,
            hold_until: now,
        });
        entry.failures = entry.failures.saturating_add(1);
        let shift = entry.failures.saturating_sub(1).min(8);
        let delay = INITIAL_BACKOFF
            .saturating_mul(1_u32 << shift)
            .min(MAX_BACKOFF);
        entry.hold_until = now + delay;
        (entry.failures, delay)
    }

    fn record_clean(&mut self, automation_id: Uuid) {
        self.backoff.remove(&automation_id);
    }

    fn excluded_ids(&self, now: Instant) -> Vec<Uuid> {
        let mut excluded: Vec<Uuid> = self.tasks.iter().map(|t| t.automation_id).collect();
        for (&id, entry) in &self.backoff {
            if entry.hold_until > now && !excluded.contains(&id) {
                excluded.push(id);
            }
        }
        excluded
    }

    pub(super) async fn reap(&mut self) {
        let mut index = 0;
        while index < self.tasks.len() {
            if self.tasks[index].handle.is_finished() {
                let task = self.tasks.swap_remove(index);
                match task.handle.await {
                    Ok(TaskOutcome::Clean) => self.record_clean(task.automation_id),
                    Ok(TaskOutcome::RetryableFailure) => {
                        let (failures, delay) =
                            self.record_failure(task.automation_id, Instant::now());
                        node_log::event(
                            "warn",
                            "automation_check_held_back",
                            &serde_json::json!({
                                "automation_id": task.automation_id,
                                "failures": failures,
                                "retry_ms": u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                            }),
                        );
                    }
                    Err(error) if error.is_cancelled() => {}
                    Err(error) => {
                        let (failures, delay) =
                            self.record_failure(task.automation_id, Instant::now());
                        node_log::event(
                            "error",
                            "automation_check_panicked",
                            &serde_json::json!({
                                "automation_id": task.automation_id,
                                "failures": failures,
                                "retry_ms": u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                                "error": error.to_string(),
                            }),
                        );
                    }
                }
            } else {
                index += 1;
            }
        }
    }

    pub(super) async fn pump(
        &mut self,
        runtime: &Arc<NodeRuntime>,
        scheduler: &Arc<AutomationScheduler>,
        wake_notify: &Arc<Notify>,
        shutdown: &CancellationToken,
    ) {
        while self.tasks.len() < MAX_IN_FLIGHT && !shutdown.is_cancelled() {
            let Ok(now) = now_ms() else { return };
            let excluded = self.excluded_ids(Instant::now());
            let due = match scheduler.next_due_check(now, excluded).await {
                Ok(Some(due)) => due,
                Ok(None) => return,
                Err(error) => {
                    node_log::event(
                        "warn",
                        "automation_check_poll_failed",
                        &serde_json::json!({ "error": error.to_string() }),
                    );
                    return;
                }
            };
            let automation_id = due.automation_id;
            let handle = tokio::spawn(run_one_check(
                Arc::clone(runtime),
                Arc::clone(scheduler),
                Arc::clone(wake_notify),
                due,
                now,
                shutdown.child_token(),
            ));
            self.tasks.push(InFlightCheck {
                automation_id,
                handle,
            });
        }
    }

    pub(super) async fn drain(&mut self, shutdown: &CancellationToken) {
        let tasks = std::mem::take(&mut self.tasks);
        if tasks.is_empty() {
            return;
        }
        let mut remaining = Vec::new();
        for task in tasks {
            let automation_id = task.automation_id;
            let mut handle = task.handle;
            tokio::select! {
                () = shutdown.cancelled() => {
                    remaining.push(InFlightCheck { automation_id, handle });
                }
                result = &mut handle => {
                    log_if_panicked(automation_id, result);
                }
            }
        }
        if remaining.is_empty() {
            return;
        }
        // Shutdown already cancelled every task's child token; allow a short
        // grace period for in-flight MCP adapter process groups to stop cleanly
        // before resorting to abort().
        let deadline = tokio::time::Instant::now() + SHUTDOWN_GRACE;
        for mut task in remaining {
            if let Ok(result) = tokio::time::timeout_at(deadline, &mut task.handle).await {
                log_if_panicked(task.automation_id, result);
            } else {
                task.handle.abort();
            }
        }
    }
}

fn log_if_panicked(automation_id: Uuid, result: Result<TaskOutcome, tokio::task::JoinError>) {
    if let Err(error) = result
        && !error.is_cancelled()
    {
        node_log::event(
            "error",
            "automation_check_panicked",
            &serde_json::json!({
                "automation_id": automation_id,
                "error": error.to_string(),
            }),
        );
    }
}

async fn run_one_check(
    runtime: Arc<NodeRuntime>,
    scheduler: Arc<AutomationScheduler>,
    wake_notify: Arc<Notify>,
    due: renoa_local::DueCheck,
    now: i64,
    cancel: CancellationToken,
) -> TaskOutcome {
    let automation_id = due.automation_id;
    let eval = scheduler
        .evaluate_check(&runtime.host, due, now, cancel.clone())
        .await;
    if cancel.is_cancelled() {
        return TaskOutcome::Clean;
    }
    let duration_ms = eval.duration_ms;
    let plugin_calls = eval.plugin_calls;
    let Ok(commit_now) = now_ms() else {
        return TaskOutcome::RetryableFailure;
    };
    match scheduler.commit_check(eval, commit_now).await {
        Ok(CheckCommit::Slept { disarmed }) => {
            node_log::event(
                "info",
                "automation_check_completed",
                &serde_json::json!({
                    "automation_id": automation_id,
                    "wake": false,
                    "duration_ms": duration_ms,
                    "plugin_calls": plugin_calls,
                    "disarmed": disarmed,
                }),
            );
            TaskOutcome::Clean
        }
        Ok(CheckCommit::Woke { run_id, disarmed }) => {
            wake_notify.notify_one();
            node_log::event(
                "info",
                "automation_check_completed",
                &serde_json::json!({
                    "automation_id": automation_id,
                    "wake": true,
                    "run_id": run_id,
                    "duration_ms": duration_ms,
                    "plugin_calls": plugin_calls,
                    "disarmed": disarmed,
                }),
            );
            TaskOutcome::Clean
        }
        Ok(CheckCommit::CooldownSuppressed { disarmed }) => {
            node_log::event(
                "info",
                "automation_check_completed",
                &serde_json::json!({
                    "automation_id": automation_id,
                    "wake": false,
                    "cooldown_suppressed": true,
                    "duration_ms": duration_ms,
                    "plugin_calls": plugin_calls,
                    "disarmed": disarmed,
                }),
            );
            TaskOutcome::Clean
        }
        Ok(CheckCommit::Failed {
            consecutive_failures,
            paused,
        }) => {
            node_log::event(
                "warn",
                "automation_check_failed",
                &serde_json::json!({
                    "automation_id": automation_id,
                    "consecutive_failures": consecutive_failures,
                    "paused": paused,
                    "duration_ms": duration_ms,
                    "plugin_calls": plugin_calls,
                }),
            );
            TaskOutcome::Clean
        }
        Ok(CheckCommit::Stale) => TaskOutcome::Clean,
        Err(error) => {
            node_log::event(
                "warn",
                "automation_check_commit_failed",
                &serde_json::json!({
                    "automation_id": automation_id,
                    "error": error.to_string(),
                }),
            );
            TaskOutcome::RetryableFailure
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_boundedly_and_resets_on_clean() {
        let mut pool = CheckPool::default();
        let id = Uuid::new_v4();
        let t0 = Instant::now();
        assert_eq!(pool.record_failure(id, t0), (1, Duration::from_secs(2)));
        assert_eq!(pool.record_failure(id, t0), (2, Duration::from_secs(4)));
        assert_eq!(pool.record_failure(id, t0), (3, Duration::from_secs(8)));
        assert!(pool.excluded_ids(t0 + Duration::from_secs(1)).contains(&id));
        assert!(!pool.excluded_ids(t0 + Duration::from_secs(9)).contains(&id));
        for _ in 0..10 {
            let (_, delay) = pool.record_failure(id, t0);
            assert!(delay <= MAX_BACKOFF);
        }
        pool.record_clean(id);
        assert!(!pool.excluded_ids(t0).contains(&id));
    }

    #[tokio::test]
    async fn wake_notify_unblocks_pending_waiter_immediately_and_stores_permit() {
        let notify = Arc::new(Notify::new());
        // Pre-notified permit is not lost even before the waiter awaits.
        notify.notify_one();
        tokio::time::timeout(Duration::from_millis(50), notify.notified())
            .await
            .expect("stored wake permit must unblock immediately");
    }
}
