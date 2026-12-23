use jiff::tz::TimeZone;
use renoa_kernel::AgentId;
use rusqlite::{Connection, params};
use uuid::Uuid;

use super::{MAX_RECENT_RUNS, MAX_WATCHES, WatchHealth, WatchKind, for_agent};
use crate::host::catalog;

fn insert_auto(
    db: &Connection,
    agent: AgentId,
    name: &str,
    schedule: &str,
    enabled: bool,
    next_due_ms: i64,
) -> Uuid {
    let id = Uuid::new_v4();
    db.execute(
        "INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json, enabled, revision, next_due_ms)
         VALUES (?1, ?2, ?3, 'task', ?4, ?5, 1, ?6)",
        params![id.to_string(), agent.to_string(), name, schedule, enabled, next_due_ms],
    )
    .expect("insert auto");
    id
}

fn insert_check(
    db: &Connection,
    auto: Uuid,
    failures: i64,
    last_error: Option<&str>,
    last_checked_ms: Option<i64>,
) {
    db.execute(
        "INSERT INTO host_automation_checks(automation_id, script, disarm_on_trigger, cooldown_seconds, consecutive_failures, last_error, last_checked_ms)
         VALUES (?1, 'return False', 0, 0, ?2, ?3, ?4)",
        params![auto.to_string(), failures, last_error, last_checked_ms],
    )
    .expect("insert check");
}

fn seed_fixture() -> (tempfile::TempDir, Connection, AgentId, i64, Uuid, Uuid) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("host.sqlite3");
    catalog::initialize(&db_path).expect("init catalog");
    let agent = AgentId::new();
    crate::test_agents::insert_agent(&db_path, &agent.to_string());
    let db = catalog::open_verified(&db_path).expect("db");
    let now_ms = 1_800_000_000_000_i64;

    let paused = insert_auto(
        &db,
        agent,
        "Paused <IPO> watch",
        r#"{"kind":"interval","every_seconds":10}"#,
        false,
        now_ms + 60_000,
    );
    insert_check(
        &db,
        paused,
        3,
        Some("auth <expired>"),
        Some(now_ms - 120_000),
    );
    let failing = insert_auto(
        &db,
        agent,
        "Failing watch",
        r#"{"kind":"cron","expression":"*/5 * * * *","timezone":"Asia/Kolkata"}"#,
        true,
        now_ms + 60_000,
    );
    insert_check(&db, failing, 1, Some("timeout"), Some(now_ms - 30_000));
    let healthy = insert_auto(
        &db,
        agent,
        "Healthy watch",
        r#"{"kind":"interval","every_seconds":30,"until":"2027-01-01T00:00:00Z"}"#,
        true,
        now_ms + 60_000,
    );
    insert_check(&db, healthy, 0, None, None);
    let follow_up = insert_auto(
        &db,
        agent,
        "Follow-up check",
        r#"{"kind":"once","at":"2027-01-01T00:00:00Z"}"#,
        true,
        now_ms + 60_000,
    );
    db.execute(
        "INSERT INTO host_automation_follow_ups(automation_id) VALUES (?1)",
        [follow_up.to_string()],
    )
    .expect("follow-up");

    let plugin_auto = insert_auto(
        &db,
        agent,
        "Heartbeat",
        r#"{"kind":"cron","expression":"0 8 * * *","timezone":"UTC"}"#,
        true,
        now_ms + 60_000,
    );
    db.execute(
        "INSERT INTO host_plugin_triggers(automation_id, plugin_id) VALUES (?1, 'renoa.owner')",
        [plugin_auto.to_string()],
    )
    .expect("plugin trigger");
    let deleted = insert_auto(
        &db,
        agent,
        "Deleted watch",
        r#"{"kind":"once","at":"2027-01-01T00:00:00Z"}"#,
        true,
        now_ms + 60_000,
    );
    db.execute(
        "INSERT INTO host_automation_deletions(automation_id) VALUES (?1)",
        [deleted.to_string()],
    )
    .expect("deletion");

    for i in 0..MAX_WATCHES {
        insert_auto(
            &db,
            agent,
            &format!("Extra {i}"),
            r#"{"kind":"once","at":"2027-01-01T00:00:00Z"}"#,
            true,
            now_ms + 60_000,
        );
    }
    (dir, db, agent, now_ms, healthy, plugin_auto)
}

#[test]
fn digest_classifies_orders_bounds_and_excludes_plugins_and_deletions() {
    let (_dir, db, agent, now_ms, healthy, plugin_auto) = seed_fixture();
    let insert_run = |auto: Uuid, status: &str, finished_at_ms: i64, output: &str| {
        db.execute(
            "INSERT INTO host_automation_runs(id, automation_id, agent_id, due_ms, admitted_at_ms, submission, output, status, finished_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?4, 'sub', ?5, ?6, ?4)",
            params![Uuid::new_v4().to_string(), auto.to_string(), agent.to_string(), finished_at_ms, output, status],
        )
        .expect("insert run");
    };
    insert_run(plugin_auto, "failed", now_ms - 1_000, "plugin error");
    insert_run(healthy, "succeeded", now_ms - 25 * 3_600_000, "too old");
    insert_run(healthy, "failed", now_ms - 60_000, "boom <bad>");
    for i in 0..MAX_RECENT_RUNS {
        insert_run(
            healthy,
            "succeeded",
            now_ms - 10_000 - i64::try_from(i).expect("i") * 1_000,
            "ok",
        );
    }

    let digest = for_agent(&db, agent, now_ms).expect("digest");
    assert_eq!(digest.watches.len(), MAX_WATCHES);
    assert_eq!(digest.omitted_watches, 4);
    assert_eq!(digest.watches[0].name, "Paused <IPO> watch");
    assert!(matches!(
        digest.watches[0].health,
        WatchHealth::PausedWithError { .. }
    ));
    assert_eq!(digest.watches[0].kind, WatchKind::CheckedWatch);
    assert_eq!(digest.watches[1].name, "Failing watch");
    assert!(matches!(
        digest.watches[1].health,
        WatchHealth::Failing {
            consecutive_failures: 1,
            ..
        }
    ));
    assert_eq!(digest.watches[2].name, "Healthy watch");
    assert_eq!(digest.watches[3].kind, WatchKind::FollowUp);
    assert!(
        digest
            .watches
            .iter()
            .all(|w| w.name != "Heartbeat" && w.name != "Deleted watch")
    );
    assert_eq!(digest.recent_runs.len(), MAX_RECENT_RUNS);
    assert_eq!(digest.recent_runs[0].excerpt, "boom <bad>");
    assert!(
        digest
            .recent_runs
            .iter()
            .all(|r| r.excerpt != "too old" && r.excerpt != "plugin error")
    );

    let xml = digest.render_xml(&TimeZone::UTC, now_ms).expect("xml");
    assert!(xml.contains("<active_watches>"));
    assert!(xml.contains("Paused &lt;IPO&gt; watch"));
    assert!(xml.contains("auth &lt;expired&gt;"));
    assert!(xml.contains("boom &lt;bad&gt;"));
    assert!(xml.contains("4 more;"));
}

#[test]
fn digest_skips_corrupt_schedules_and_excludes_runs_of_deleted_automations() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("host.sqlite3");
    catalog::initialize(&db_path).expect("init catalog");
    let agent = AgentId::new();
    crate::test_agents::insert_agent(&db_path, &agent.to_string());
    let db = catalog::open_verified(&db_path).expect("db");
    let now_ms = 1_800_000_000_000_i64;

    insert_auto(
        &db,
        agent,
        "Bad schedule",
        r#"{"kind":"bogus"}"#,
        true,
        now_ms + 60_000,
    );
    let good = insert_auto(
        &db,
        agent,
        "Good watch",
        r#"{"kind":"once","at":"2027-01-01T00:00:00Z"}"#,
        true,
        now_ms + 60_000,
    );
    let pending_del = insert_auto(
        &db,
        agent,
        "Pending deletion",
        r#"{"kind":"once","at":"2027-01-01T00:00:00Z"}"#,
        false,
        now_ms + 60_000,
    );
    db.execute(
        "INSERT INTO host_automation_deletions(automation_id) VALUES (?1)",
        [pending_del.to_string()],
    )
    .expect("mark deleted");
    for (auto, output) in [(good, "live output"), (pending_del, "stale deleted")] {
        db.execute(
            "INSERT INTO host_automation_runs(id, automation_id, agent_id, due_ms, admitted_at_ms, submission, output, status, finished_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?4, 'sub', ?5, 'succeeded', ?4)",
            params![Uuid::new_v4().to_string(), auto.to_string(), agent.to_string(), now_ms - 1_000, output],
        )
        .expect("insert run");
    }

    let digest = for_agent(&db, agent, now_ms).expect("digest tolerates corrupt schedule");
    assert_eq!(digest.watches.len(), 1);
    assert_eq!(digest.watches[0].name, "Good watch");
    assert_eq!(digest.recent_runs.len(), 1);
    assert_eq!(digest.recent_runs[0].excerpt, "live output");
}
