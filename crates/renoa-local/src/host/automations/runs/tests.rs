use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use renoa_home::RenoaHome;
use rusqlite::{TransactionBehavior, ffi, types::Type};
use uuid::Uuid;

use super::{AutomationError, next, of_its_row};
use crate::{host::catalog, plugins::host::triggers::TriggerContext};

#[test]
fn every_value_its_column_cannot_be_read_as_is_its_rows_and_a_catalog_failure_is_not() {
    let invalid = vec![0xff_u8];
    let utf8 = std::str::from_utf8(&invalid).expect_err("not UTF-8");
    let of_a_row = [
        rusqlite::Error::FromSqlConversionFailure(0, Type::Text, "bad".into()),
        rusqlite::Error::InvalidColumnType(0, "name".to_owned(), Type::Blob),
        rusqlite::Error::IntegralValueOutOfRange(0, i64::MAX),
        rusqlite::Error::from(utf8),
    ];
    for error in of_a_row {
        assert!(of_its_row(&AutomationError::Database(error)));
    }
    let busy = rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_BUSY), None);
    assert!(!of_its_row(&AutomationError::Database(busy)));
    assert!(!of_its_row(&AutomationError::Database(
        rusqlite::Error::QueryReturnedNoRows
    )));
}

#[test]
fn idle_next_run_takes_no_write_lock_while_still_admitting_due_runs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = RenoaHome::at(dir.path().join("home")).expect("home");
    home.initialize().expect("init home");
    let database = home.host_database();
    catalog::initialize(&database).expect("init catalog");
    let agent = Uuid::new_v4().to_string();
    crate::test_agents::insert_agent(&database, &agent);

    let reader = catalog::CachedReader::default();
    let context = TriggerContext::new(home.path().to_path_buf());
    let now_ms = 1_000_000_i64;
    // Settle any initial plugin trigger convergence before holding the write lock.
    assert!(
        next(&database, &reader, &context, now_ms, false)
            .expect("warmup idle next")
            .is_none()
    );

    // Hold a BEGIN IMMEDIATE write transaction on another connection until
    // released (or 2s fail-safe timeout if the idle path erroneously blocks).
    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let lock_db = database.clone();
    let holder = thread::spawn(move || {
        let mut conn = catalog::open_verified(&lock_db).expect("holder open");
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .expect("holder begin immediate");
        locked_tx.send(()).expect("signal lock held");
        let _ = release_rx.recv_timeout(Duration::from_secs(2));
        tx.commit().expect("holder commit");
    });
    locked_rx.recv().expect("wait for write lock");

    let start = Instant::now();
    let idle = next(&database, &reader, &context, now_ms, false)
        .expect("idle next_run must succeed without waiting for writer");
    let elapsed = start.elapsed();
    let _ = release_tx.send(());
    holder.join().expect("join lock holder");

    assert!(idle.is_none());
    assert!(
        elapsed < Duration::from_secs(1),
        "idle next_run blocked on concurrent writer for {elapsed:?}"
    );

    // Once an automation becomes due, `next` must still take the write path and admit it.
    let auto_id = Uuid::new_v4().to_string();
    {
        let conn = catalog::open_verified(&database).expect("open writer");
        conn.execute(
            "INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json, enabled, revision, next_due_ms)
             VALUES (?1, ?2, 'Due', 'Run now.', '{\"kind\":\"once\",\"at\":\"1970-01-01T00:16:39Z\"}', 1, 1, 999000)",
            rusqlite::params![auto_id, agent],
        )
        .expect("insert due automation");
    }
    let admitted = next(&database, &reader, &context, now_ms, false)
        .expect("due next_run")
        .expect("due run must be admitted");
    assert_eq!(admitted.automation_id.to_string(), auto_id);
}

#[test]
fn idle_next_run_stays_read_only_for_retired_reminder_with_kept_run() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = RenoaHome::at(dir.path().join("home")).expect("home");
    home.initialize().expect("init home");
    let database = home.host_database();
    catalog::initialize(&database).expect("init catalog");
    let agent = Uuid::new_v4().to_string();
    crate::test_agents::insert_agent(&database, &agent);

    let reminder_id = Uuid::new_v4().to_string();
    let run_id = Uuid::new_v4().to_string();
    let principal = Uuid::new_v4().to_string();
    {
        let conn = catalog::open_verified(&database).expect("open writer");
        conn.execute(
            "INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json, enabled, revision, next_due_ms)
             VALUES (?1, ?2, 'renoa.memory reminder', 'p', '{\"kind\":\"once\",\"at\":\"1970-01-01T00:16:39Z\"}', 0, 2, 999000)",
            rusqlite::params![reminder_id, agent],
        )
        .expect("insert disabled reminder automation");
        conn.execute(
            "INSERT INTO host_plugin_triggers(automation_id, plugin_id) VALUES (?1, 'renoa.memory')",
            [&reminder_id],
        )
        .expect("insert plugin trigger");
        conn.execute(
            "INSERT INTO host_memory_reminders(automation_id, principal_id, item_id, due, attempt, outcome)
             VALUES (?1, ?2, 'r1', '1970-01-01T00:16:39', 0, 'fired')",
            rusqlite::params![reminder_id, principal],
        )
        .expect("insert settled reminder row");
        conn.execute(
            "INSERT INTO host_automation_runs(id, automation_id, agent_id, due_ms, admitted_at_ms, submission, output, status, finished_at_ms)
             VALUES (?1, ?2, ?3, 999000, 999000, 'msg', 'done', 'succeeded', 999100)",
            rusqlite::params![run_id, reminder_id, agent],
        )
        .expect("insert kept finished run");
    }

    let reader = catalog::CachedReader::default();
    let context = TriggerContext::new(home.path().to_path_buf());
    let now_ms = 1_000_000_i64;

    // While the finished run is kept, `retire_trigger` is a no-op, so idle
    // `runs::next` must stay on the read-only fast path without waiting for a
    // concurrent writer.
    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let lock_db = database.clone();
    let holder = thread::spawn(move || {
        let mut conn = catalog::open_verified(&lock_db).expect("holder open");
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .expect("holder begin immediate");
        locked_tx.send(()).expect("signal lock");
        let _ = release_rx.recv_timeout(Duration::from_secs(2));
        tx.commit().expect("holder commit");
    });
    locked_rx.recv().expect("wait for lock");

    let start = Instant::now();
    let idle = next(&database, &reader, &context, now_ms, false)
        .expect("idle next_run with retired reminder keeping a run");
    let elapsed = start.elapsed();
    let _ = release_tx.send(());
    holder.join().expect("join holder");

    assert!(idle.is_none());
    assert!(
        elapsed < Duration::from_secs(1),
        "idle next_run blocked behind writer for retired reminder: {elapsed:?}"
    );

    // Once the kept run expires/is removed, `needs_convergence` must wake up
    // and let `retire_trigger` mark and purge the retired reminder.
    {
        let conn = catalog::open_verified(&database).expect("open writer");
        conn.execute("DELETE FROM host_automation_runs WHERE id = ?1", [&run_id])
            .expect("delete kept run");
    }
    assert!(
        next(&database, &reader, &context, now_ms, false)
            .expect("next_run retires reminder")
            .is_none()
    );
    let retired_marked: bool = catalog::open_read_only(&database)
        .expect("open reader")
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM host_automation_deletions WHERE automation_id = ?1)",
            [&reminder_id],
            |r| r.get(0),
        )
        .expect("check deletion marked");
    assert!(
        retired_marked,
        "retired reminder must be purged once no runs remain"
    );
}
