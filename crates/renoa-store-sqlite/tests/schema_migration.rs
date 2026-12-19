use renoa_core::{
    CommandEnvelope, CommandId, CommandInput, PrincipalId, ResolvedAgent, RunAdmission, RunId,
    RunStore, SurfaceRef, TargetRef,
};
use renoa_store_sqlite::SqliteRunStore;
use rusqlite::params;
use tempfile::tempdir;

#[tokio::test]
async fn opening_a_legacy_ledger_backfills_command_identity() {
    let workspace = tempdir().expect("temporary workspace must be created");
    let database_path = workspace.path().join("legacy.db");
    let command = command();
    let agent = agent();
    let original_run_id = RunId::new();
    let connection = rusqlite::Connection::open(&database_path).expect("legacy ledger must open");
    connection
        .execute_batch(
            "CREATE TABLE runs (
                run_id TEXT PRIMARY KEY,
                command_json TEXT NOT NULL,
                agent_json TEXT NOT NULL,
                status TEXT NOT NULL,
                terminal_json TEXT,
                next_sequence INTEGER NOT NULL,
                created_at_ms INTEGER NOT NULL,
                finished_at_ms INTEGER
            );",
        )
        .expect("legacy schema must be created");
    connection
        .execute(
            "INSERT INTO runs (
                run_id, command_json, agent_json, status, terminal_json,
                next_sequence, created_at_ms, finished_at_ms
             ) VALUES (?1, ?2, ?3, 'open', NULL, 0, 0, NULL)",
            params![
                original_run_id.to_string(),
                serde_json::to_string(&command).expect("command must serialize"),
                serde_json::to_string(&agent).expect("agent must serialize"),
            ],
        )
        .expect("legacy run must be inserted");
    drop(connection);

    let store = SqliteRunStore::open(&database_path).expect("legacy ledger must migrate");
    let retry = store
        .admit_run(command.clone(), agent.clone())
        .await
        .expect("same command must be admitted idempotently");
    assert_eq!(retry, RunAdmission::Existing(original_run_id));

    let mut changed = command;
    changed.input = CommandInput::from_text("changed");
    let conflict = store
        .admit_run(changed, agent)
        .await
        .expect("changed command must produce a typed conflict");
    assert_eq!(conflict, RunAdmission::Conflict(original_run_id));
}

fn command() -> CommandEnvelope {
    CommandEnvelope {
        command_id: CommandId::new(),
        principal_id: PrincipalId::new(),
        surface: SurfaceRef::new("legacy-test"),
        target: TargetRef::new("local:legacy-test"),
        input: CommandInput::from_text("original"),
        origin: None,
    }
}

fn agent() -> ResolvedAgent {
    ResolvedAgent {
        instructions: "Test legacy migration.".to_owned(),
        capability_grants: Vec::new(),
    }
}

#[tokio::test]
async fn open_drops_redundant_run_events_index_enables_wal_and_pools_cleanly() {
    let workspace = tempdir().expect("temporary workspace must be created");
    let database_path = workspace.path().join("run-store.db");

    // Seed a database containing the old redundant index `run_events_run_sequence`.
    let raw = rusqlite::Connection::open(&database_path).expect("open raw db");
    raw.execute_batch(
        "CREATE TABLE runs (
            run_id TEXT PRIMARY KEY,
            command_id TEXT NOT NULL UNIQUE,
            command_json TEXT NOT NULL,
            agent_json TEXT NOT NULL,
            status TEXT NOT NULL,
            terminal_json TEXT,
            next_sequence INTEGER NOT NULL,
            created_at_ms INTEGER NOT NULL,
            finished_at_ms INTEGER
        );
        CREATE TABLE run_events (
            event_id TEXT PRIMARY KEY,
            run_id TEXT NOT NULL REFERENCES runs(run_id),
            sequence INTEGER NOT NULL,
            recorded_at_ms INTEGER NOT NULL,
            kind_json TEXT NOT NULL,
            UNIQUE (run_id, sequence)
        );
        CREATE INDEX run_events_run_sequence ON run_events (run_id, sequence);",
    )
    .expect("seed old schema");
    drop(raw);

    let store = SqliteRunStore::open(&database_path).expect("open store");
    let RunAdmission::Admitted(run_id) = store
        .admit_run(command(), agent())
        .await
        .expect("admit run")
    else {
        panic!("expected Admitted admission");
    };
    let transcript = store
        .load_transcript(run_id)
        .await
        .expect("load transcript");
    assert_eq!(transcript.run.run_id, run_id);
    drop(store);

    let check = rusqlite::Connection::open(&database_path).expect("reopen raw db");
    let redundant: i64 = check
        .query_row(
            "SELECT count(*) FROM sqlite_master
             WHERE type = 'index' AND name = 'run_events_run_sequence'",
            [],
            |row| row.get(0),
        )
        .expect("query index");
    assert_eq!(
        redundant, 0,
        "redundant run_events_run_sequence must be dropped"
    );
    let mode: String = check
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .expect("journal_mode");
    assert!(mode.eq_ignore_ascii_case("wal"), "expected wal, got {mode}");
}
