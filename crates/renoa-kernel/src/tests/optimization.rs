use std::{
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use tempfile::tempdir;

use super::{RecordingAdapter, UnknownAdapter, effect_runtime, kernel_with_command};
use crate::{
    AgentId, Checkpoint, Command, CommandId, DriveResult, EffectBatchId, EffectId, EffectRecovery,
    Kernel, KernelError, LoopBinding, LoopDecision, LoopError, LoopInput, LoopPlugin,
    OperationOutcome, Runtime, SessionId, schema::open_connection,
};

#[test]
fn pooled_connection_reuses_handle_evicts_non_autocommit_and_rejects_replaced_file() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let kernel = Kernel::open(&database).expect("open kernel");

    // 1. Connection reuse: a connection-scoped temp table survives across calls.
    kernel
        .database
        .with_connection(|conn| {
            conn.execute_batch(
                "CREATE TEMP TABLE pool_probe (v INTEGER); INSERT INTO pool_probe VALUES (42);",
            )
            .map_err(|e| KernelError::Corrupt(e.to_string()))
        })
        .expect("create temp probe");
    let reused: i64 = kernel
        .database
        .with_connection(|conn| {
            conn.query_row("SELECT v FROM pool_probe", [], |row| row.get(0))
                .map_err(|e| KernelError::Corrupt(e.to_string()))
        })
        .expect("reused connection must see its temp table");
    assert_eq!(reused, 42);

    // 2. Non-autocommit eviction: leaving an open transaction evicts the handle.
    kernel
        .database
        .with_connection(|conn| {
            conn.execute_batch("BEGIN IMMEDIATE;")
                .map_err(|e| KernelError::Corrupt(e.to_string()))
        })
        .expect("start bare transaction");
    let fresh_after_dirty = kernel
        .database
        .with_connection(|conn| {
            assert!(
                conn.is_autocommit(),
                "evicted dirty handle must be replaced with an autocommit handle"
            );
            let exists: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_temp_master WHERE name = 'pool_probe'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|e| KernelError::Corrupt(e.to_string()))?;
            Ok(exists)
        })
        .expect("check replacement connection");
    assert_eq!(
        fresh_after_dirty, 0,
        "non-autocommit connection must have been discarded"
    );

    // 3. Error eviction: returning Err discards the connection.
    kernel
        .database
        .with_connection(|conn| {
            conn.execute_batch("CREATE TEMP TABLE err_probe (v INTEGER);")
                .map_err(|e| KernelError::Corrupt(e.to_string()))
        })
        .expect("create err probe");
    let _ = kernel
        .database
        .with_connection::<()>(|_| Err(KernelError::Corrupt("injected".to_owned())));
    let after_err: i64 = kernel
        .database
        .with_connection(|conn| {
            conn.query_row(
                "SELECT count(*) FROM sqlite_temp_master WHERE name = 'err_probe'",
                [],
                |row| row.get(0),
            )
            .map_err(|e| KernelError::Corrupt(e.to_string()))
        })
        .expect("check connection after error");
    assert_eq!(after_err, 0, "errored connection must be evicted");

    // 4. File-identity check rejects a swapped database file on disk.
    let replacement = directory.path().join("replacement.sqlite3");
    std::fs::write(&replacement, b"").expect("create replacement file");
    std::fs::rename(&replacement, &database).expect("replace database inode");
    let err = kernel
        .database
        .with_connection(|_| Ok(()))
        .expect_err("replaced database file must fail closed");
    assert!(
        matches!(err, KernelError::UnsupportedDatabaseAlias { .. }),
        "expected UnsupportedDatabaseAlias, got {err:?}"
    );
}

#[test]
fn drive_runs_loop_decisions_off_the_tokio_worker_thread() {
    struct BlockingDecideLoop {
        entered: mpsc::SyncSender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl LoopPlugin for BlockingDecideLoop {
        fn decide(&self, _input: LoopInput) -> Result<LoopDecision, LoopError> {
            let _ = self.entered.send(());
            self.release
                .lock()
                .expect("release lock")
                .recv_timeout(Duration::from_secs(2))
                .map_err(|_| {
                    LoopError::new("sibling Tokio task could not run while decide blocked")
                })?;
            Ok(LoopDecision::Complete {
                checkpoint: Checkpoint::new(1, serde_json::json!({ "done": true })),
                events: Vec::new(),
            })
        }
    }

    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let (kernel, session_id) = kernel_with_command(&database);

    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::sync_channel(1);
    let runtime = Runtime::new(
        LoopBinding::new(
            "blocking-loop",
            "1",
            Arc::new(BlockingDecideLoop {
                entered: entered_tx,
                release: Mutex::new(release_rx),
            }),
        ),
        1,
        "blocking-config-1",
        Vec::new(),
    )
    .expect("valid runtime");

    // Single-threaded Tokio runtime: if `decide` ran on the Tokio worker thread,
    // `unblocker` could never execute and `decide` would time out.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("single-thread runtime");

    rt.block_on(async {
        let unblocker = tokio::spawn(async move {
            loop {
                if entered_rx.try_recv().is_ok() {
                    let _ = release_tx.send(());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        });
        let result = kernel
            .drive(session_id, &runtime)
            .await
            .expect("drive must succeed without stalling Tokio worker");
        assert!(matches!(
            result,
            DriveResult::Finished {
                outcome: OperationOutcome::Completed,
                ..
            }
        ));
        unblocker.await.expect("join unblocker");
    });
}

#[test]
fn schema_six_query_plans_use_partial_and_covering_indexes() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let kernel = Kernel::open(&database).expect("open kernel");
    let agent = AgentId::new();
    let session = SessionId::new();
    kernel.create_agent(agent).expect("agent");
    kernel.create_session(session, agent).expect("session");
    drop(kernel);

    let conn = open_connection(&database).expect("open raw connection");
    let explain = |sql: &str| -> String {
        let mut stmt = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("prepare explain");
        stmt.query_map([], |row| row.get::<_, String>(3))
            .expect("query explain")
            .map(|r| r.expect("detail"))
            .collect::<Vec<_>>()
            .join(" | ")
    };

    let cancel_plan = explain(
        "SELECT 1 FROM cancellation_requests WHERE session_id = 's' AND operation_id = 'o' LIMIT 1",
    );
    assert!(
        cancel_plan.contains("USING COVERING INDEX cancellation_requests_operation"),
        "cancellation lookup must use covering index, got: {cancel_plan}"
    );

    let unfinished_plan = explain(
        "SELECT operation_id FROM operations WHERE session_id = 's' AND outcome_json IS NULL ORDER BY position LIMIT 1",
    );
    assert!(
        unfinished_plan.contains("USING INDEX operations_unfinished"),
        "unfinished lookup must use partial index operations_unfinished, got: {unfinished_plan}"
    );

    let queued_plan =
        explain("SELECT count(*) FROM operations WHERE session_id = 's' AND phase = 'queued'");
    assert!(
        queued_plan.contains("USING COVERING INDEX operations_queued"),
        "queued count must use covering partial index operations_queued, got: {queued_plan}"
    );

    let latest_plan = explain(
        "SELECT operation_id FROM operations WHERE session_id = 's' ORDER BY position DESC LIMIT 1",
    );
    assert!(
        !latest_plan.contains("TEMP B-TREE"),
        "latest operation must use session/position index without temp sort, got: {latest_plan}"
    );
}

#[tokio::test]
async fn inspect_3_query_projection_rejects_corruption_and_matches_targeted_lookups() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let (kernel, session_id) = kernel_with_command(&database);
    let runtime = effect_runtime(
        EffectRecovery::SafeToReplay,
        Arc::new(RecordingAdapter(Arc::new(Mutex::new(Vec::new())))),
    );
    kernel.drive(session_id, &runtime).await.expect("drive 1");

    let second_cmd = CommandId::new();
    let second = kernel
        .submit(
            session_id,
            Command::new(second_cmd, serde_json::json!({ "turn": 2 })),
        )
        .expect("submit 2");
    kernel.drive(session_id, &runtime).await.expect("drive 2");

    let snapshot = kernel.inspect(session_id).expect("inspect");
    assert_eq!(snapshot.operations.len(), 2);

    // Targeted lookups match inspect exactly.
    let by_cmd = kernel
        .operation_by_command(session_id, second_cmd)
        .expect("operation_by_command")
        .expect("second command present");
    assert_eq!(by_cmd.operation_id, second.operation_id);
    assert_eq!(by_cmd.command.content(), &serde_json::json!({ "turn": 2 }));
    assert_eq!(by_cmd.outcome, Some(OperationOutcome::Completed));

    let admitted = kernel
        .admitted_operation(session_id, second.operation_id)
        .expect("admitted_operation")
        .expect("operation present");
    assert_eq!(admitted.outcome, Some(OperationOutcome::Completed));

    assert_eq!(
        kernel
            .operation_by_command(session_id, CommandId::new())
            .expect("missing command"),
        None
    );
    assert!(matches!(
        kernel.operation_by_command(SessionId::new(), second_cmd),
        Err(KernelError::SessionNotFound(_))
    ));
    let rev = kernel
        .session_commands_rev(session_id)
        .expect("session_commands_rev");
    assert_eq!(rev.len(), 2);
    assert_eq!(rev[0].1.command_id(), second_cmd);
    assert_eq!(rev[1].1.command_id(), snapshot.operations[0].command_id);

    // Inject childless batch -> inspect must fail closed as Corrupt.
    let empty_batch = EffectBatchId::new();
    kernel
        .database
        .with_connection(|conn| {
            conn.execute(
                "INSERT INTO effect_batches (batch_id, operation_id, position) VALUES (?1, ?2, 1)",
                rusqlite::params![empty_batch.to_string(), second.operation_id.to_string()],
            )
            .map_err(|e| KernelError::Corrupt(e.to_string()))?;
            Ok(())
        })
        .expect("insert childless batch");
    assert!(
        matches!(kernel.inspect(session_id), Err(KernelError::Corrupt(_))),
        "childless batch must fail inspect"
    );

    // Add an effect at position 2 (gap: missing 0, 1) -> must also fail closed.
    kernel
        .database
        .with_connection(|conn| {
            conn.execute(
                "INSERT INTO effects (
                    effect_id, batch_id, position, binding, binding_revision,
                    recovery, request_json, status, dispatch_count, outcome_json
                 ) VALUES (?1, ?2, 2, 'external', '1', 'safe_to_replay', NULL, 'settled', 1, NULL)",
                rusqlite::params![EffectId::new().to_string(), empty_batch.to_string()],
            )
            .map_err(|e| KernelError::Corrupt(e.to_string()))?;
            Ok(())
        })
        .expect("insert gapped effect");
    assert!(
        matches!(kernel.inspect(session_id), Err(KernelError::Corrupt(_))),
        "gapped child effect position must fail inspect"
    );
}

fn downgrade_to_schema_five(database: &std::path::Path) -> i64 {
    let conn = open_connection(database).expect("open raw db");
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         DROP TABLE resolved_unknown_batches;
         DROP TRIGGER release_finished_effect_payloads;
         DROP VIEW finished_effect_payloads;
         DROP INDEX operations_unfinished;
         DROP INDEX operations_queued;
         ALTER TABLE effects RENAME TO effects_v6;
         CREATE TABLE effects (
            effect_id TEXT PRIMARY KEY NOT NULL,
            batch_id TEXT NOT NULL REFERENCES effect_batches(batch_id),
            position INTEGER NOT NULL CHECK (position >= 0),
            binding TEXT NOT NULL CHECK (length(binding) > 0),
            binding_revision TEXT NOT NULL CHECK (length(binding_revision) > 0),
            recovery TEXT NOT NULL CHECK (recovery IN ('safe_to_replay', 'never_replay')),
            request_json TEXT CHECK (request_json IS NOT NULL OR status = 'settled'),
            status TEXT NOT NULL CHECK (
                status IN ('intent_committed', 'dispatch_started', 'settled', 'outcome_unknown')
            ),
            dispatch_count INTEGER NOT NULL CHECK (dispatch_count >= 0),
            outcome_json TEXT,
            UNIQUE (batch_id, position),
            CHECK ((status = 'settled') = (outcome_json IS NOT NULL))
         ) STRICT;
         INSERT INTO effects SELECT effect_id, batch_id, position, binding,
            binding_revision, recovery, request_json, status, dispatch_count,
            CASE WHEN status = 'settled' THEN
                json_object('status', 'success', 'value', json_object('blob', printf('%.*c', 262144, 'z')))
            ELSE NULL END
         FROM effects_v6;
         DROP TABLE effects_v6;
         CREATE VIEW finished_effect_requests AS
            SELECT e.effect_id, o.operation_id, length(CAST(e.request_json AS BLOB)) AS bytes
            FROM effects AS e
            JOIN effect_batches AS b ON b.batch_id = e.batch_id
            JOIN operations AS o ON o.operation_id = b.operation_id
            WHERE o.outcome_json IS NOT NULL AND e.status = 'settled' AND e.request_json IS NOT NULL;
         CREATE TRIGGER release_finished_effect_requests
            AFTER UPDATE OF phase ON operations
         BEGIN
            UPDATE effects SET request_json = NULL
            WHERE effect_id IN (SELECT effect_id FROM finished_effect_requests WHERE operation_id = NEW.operation_id);
         END;
         PRAGMA user_version = 5;
         PRAGMA wal_checkpoint(TRUNCATE);",
    )
    .expect("downgrade to schema 5");
    conn.query_row("PRAGMA page_count", [], |r| r.get(0))
        .expect("page count before")
}

#[tokio::test]
async fn schema_five_migrates_to_six_releasing_outcomes_and_enforcing_indexes() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let (kernel, session_id) = kernel_with_command(&database);
    let finished = effect_runtime(
        EffectRecovery::SafeToReplay,
        Arc::new(RecordingAdapter(Arc::new(Mutex::new(Vec::new())))),
    );
    kernel.drive(session_id, &finished).await.expect("finish");
    kernel
        .submit(
            session_id,
            Command::new(CommandId::new(), serde_json::json!({ "work": "pending" })),
        )
        .expect("submit pending");
    let blocked = effect_runtime(EffectRecovery::NeverReplay, Arc::new(UnknownAdapter));
    assert!(matches!(
        kernel.drive(session_id, &blocked).await.expect("block"),
        DriveResult::Blocked { .. }
    ));
    drop(kernel);

    let pages_before = downgrade_to_schema_five(&database);

    // Open upgrades Schema 5 -> 6, releases outcome_json, vacuums, and installs trigger + indexes.
    let upgraded = Kernel::open(&database).expect("upgrade schema 5 to 6");
    let snap = upgraded.inspect(session_id).expect("inspect");
    assert_eq!(
        snap.operations[0].effect_batches[0].effects[0].request,
        None
    );
    assert_eq!(
        snap.operations[0].effect_batches[0].effects[0].outcome,
        None
    );
    assert_eq!(
        snap.operations[1].effect_batches[0].effects[0].request,
        Some(serde_json::json!({ "work": "pending" }))
    );
    drop(upgraded);

    let conn = open_connection(&database).expect("reopen upgraded");
    let (version, pages, free): (i64, i64, i64) = conn
        .query_row(
            "SELECT (SELECT user_version FROM pragma_user_version),
                    (SELECT page_count FROM pragma_page_count),
                    (SELECT freelist_count FROM pragma_freelist_count)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("read pragmas");
    assert_eq!(version, 7);
    assert_eq!(free, 0, "released outcome space must be vacuumed");
    assert!(
        pages < pages_before,
        "{pages} pages vs {pages_before} before"
    );

    let trigger_sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = 'release_finished_effect_payloads'",
            [],
            |r| r.get(0),
        )
        .expect("trigger sql");
    assert!(
        trigger_sql.contains("WHEN NEW.outcome_json IS NOT NULL"),
        "trigger must guard intermediate phase updates: {trigger_sql}"
    );
    let legacy_count: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master
             WHERE name IN ('finished_effect_requests', 'release_finished_effect_requests')",
            [],
            |r| r.get(0),
        )
        .expect("legacy check");
    assert_eq!(
        legacy_count, 0,
        "legacy v4/v5 release view/trigger must be removed"
    );

    // Dropping either partial index fails closed on reopen.
    conn.execute_batch("DROP INDEX operations_unfinished;")
        .expect("drop partial index");
    drop(conn);
    assert!(
        matches!(Kernel::open(&database), Err(KernelError::Corrupt(_))),
        "missing partial index must fail closed"
    );
}

#[test]
fn pooled_connection_clears_poison_and_resumes_reusing_after_panic() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let kernel = Kernel::open(&database).expect("open kernel");

    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = kernel
            .database
            .with_connection::<()>(|_| panic!("injected kernel pool poison"));
    }));
    assert!(panicked.is_err());

    // First call after panic opens a healthy replacement connection.
    kernel
        .database
        .with_connection(|conn| {
            conn.execute_batch(
                "CREATE TEMP TABLE kernel_poison_probe (v INTEGER);
                 INSERT INTO kernel_poison_probe VALUES (99);",
            )
            .map_err(|e| KernelError::Corrupt(e.to_string()))
        })
        .expect("call after panic");

    // Second call must reuse that replacement handle rather than evicting it on stale poison.
    let value: i64 = kernel
        .database
        .with_connection(|conn| {
            conn.query_row("SELECT v FROM kernel_poison_probe", [], |row| row.get(0))
                .map_err(|e| KernelError::Corrupt(e.to_string()))
        })
        .expect("connection pool must resume reusing after poison is cleared");
    assert_eq!(value, 99);
}

struct GateDecideLoop {
    first_call: std::sync::atomic::AtomicBool,
    entered: mpsc::SyncSender<()>,
    release: Mutex<mpsc::Receiver<()>>,
    exited: mpsc::SyncSender<()>,
}

impl LoopPlugin for GateDecideLoop {
    fn decide(&self, _input: LoopInput) -> Result<LoopDecision, LoopError> {
        if !self
            .first_call
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            let _ = self.entered.send(());
            let _ = self
                .release
                .lock()
                .expect("release lock")
                .recv_timeout(Duration::from_secs(2));
            let _ = self.exited.send(());
        }
        Ok(LoopDecision::Complete {
            checkpoint: Checkpoint::new(1, serde_json::json!({ "done": true })),
            events: Vec::new(),
        })
    }
}

#[tokio::test]
async fn dropping_drive_mid_decide_keeps_session_busy_until_blocking_task_exits() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let (kernel, session_id) = kernel_with_command(&database);
    let kernel = Arc::new(kernel);

    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::sync_channel(1);
    let (exited_tx, exited_rx) = mpsc::sync_channel(1);
    let runtime = Arc::new(
        Runtime::new(
            LoopBinding::new(
                "gate-loop",
                "1",
                Arc::new(GateDecideLoop {
                    first_call: std::sync::atomic::AtomicBool::new(false),
                    entered: entered_tx,
                    release: Mutex::new(release_rx),
                    exited: exited_tx,
                }),
            ),
            1,
            "gate-config-1",
            Vec::new(),
        )
        .expect("valid runtime"),
    );

    let k1 = Arc::clone(&kernel);
    let r1 = Arc::clone(&runtime);
    let handle = tokio::spawn(async move { k1.drive(session_id, &r1).await });

    // Wait until `decide` is actively running on the blocking pool, then drop `drive`.
    tokio::task::spawn_blocking(move || {
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("decide entered");
    })
    .await
    .expect("join entered wait");
    handle.abort();
    let _ = handle.await;

    // While the orphaned `spawn_blocking` task is still running, the session MUST remain Busy.
    let err = kernel
        .drive(session_id, &runtime)
        .await
        .expect_err("second driver must not overlap orphaned blocking task");
    assert!(
        matches!(err, KernelError::Busy(id) if id == session_id),
        "expected KernelError::Busy, got {err:?}"
    );

    // Release the orphaned blocking task and wait until it exits and drops its lease.
    release_tx.send(()).expect("release decide");
    tokio::task::spawn_blocking(move || {
        exited_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("decide exited");
    })
    .await
    .expect("join exited wait");

    // Once the orphaned blocking task drops its lease, the next drive acquires cleanly.
    let mut final_res = None;
    for _ in 0..50 {
        match kernel.drive(session_id, &runtime).await {
            Err(KernelError::Busy(_)) => tokio::time::sleep(Duration::from_millis(5)).await,
            other => {
                final_res = Some(other.expect("drive after lease release"));
                break;
            }
        }
    }
    assert!(
        matches!(
            final_res,
            Some(DriveResult::Finished {
                outcome: OperationOutcome::Completed,
                ..
            })
        ),
        "expected drive to complete once orphaned task dropped lease, got {final_res:?}"
    );
}
