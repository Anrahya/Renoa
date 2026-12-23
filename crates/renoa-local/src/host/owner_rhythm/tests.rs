use jiff::{Timestamp, civil::date, tz::TimeZone};
use renoa_kernel::AgentId;
use serde_json::json;
use uuid::Uuid;

use super::{
    AWAKE_OVERRIDE_MS, AwakeReason, DEFAULT_HEARTBEAT_QUIET, HourWindow, QUIET_WINDOW_HOURS,
    QuietDecision, QuietPolicy, RETENTION_MS, WindowSource, evaluate_for_wakes, infer_quiet_window,
    is_quiet_for_heartbeat, record_activity, record_owner_message, resolve_heartbeat_window,
};
use crate::{
    host::catalog,
    plugins::host::{HostPluginId, settings},
};

fn ist() -> TimeZone {
    TimeZone::get("Asia/Kolkata").expect("Asia/Kolkata")
}

fn at_ist_ms(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> i64 {
    date(year, month, day)
        .at(hour, minute, 0, 0)
        .to_zoned(ist())
        .expect("zoned IST")
        .timestamp()
        .as_millisecond()
}

fn setup_db() -> (tempfile::TempDir, std::path::PathBuf, AgentId) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("host.sqlite3");
    catalog::initialize(&db_path).expect("init catalog");
    let agent = AgentId::new();
    let conn = catalog::open_verified(&db_path).expect("open db");
    crate::test_agents::insert_agent(&db_path, &agent.to_string());
    conn.execute(
        "INSERT INTO host_main_agent(singleton, agent_id, revision) VALUES (1, ?1, 1)",
        [agent.to_string()],
    )
    .expect("set main agent");
    (dir, db_path, agent)
}

#[test]
fn hour_window_validation_containment_and_waking_step() {
    assert!(HourWindow::try_new(24, 8).is_err());
    assert!(HourWindow::try_new(8, 24).is_err());
    assert!(HourWindow::try_new(8, 8).is_err());

    let night = HourWindow::try_new(22, 8).expect("night window");
    assert!(night.contains(22));
    assert!(night.contains(0));
    assert!(night.contains(7));
    assert!(!night.contains(8));
    assert!(!night.contains(21));
    assert_eq!(night.waking_span(), 14);
    assert_eq!(night.waking_hours_with_step(3), vec![8, 11, 14, 17, 20]);
    assert_eq!(night.waking_hours_with_step(6), vec![8, 14, 20]);
    assert_eq!(night.waking_hours_with_step(24), vec![8]);

    let daytime_sleep = HourWindow::try_new(11, 19).expect("daytime sleep");
    assert!(daytime_sleep.contains(11));
    assert!(daytime_sleep.contains(18));
    assert!(!daytime_sleep.contains(10));
    assert!(!daytime_sleep.contains(19));
    assert_eq!(daytime_sleep.waking_span(), 16);
    assert_eq!(
        daytime_sleep.waking_hours_with_step(3),
        vec![1, 4, 7, 10, 19, 22]
    );
    assert_eq!(daytime_sleep.format_range(), "11:00-19:00");
}

#[test]
fn quiet_policy_serde_validates_strictly() {
    let auto: QuietPolicy = serde_json::from_value(json!("auto")).expect("auto");
    assert_eq!(auto, QuietPolicy::Auto);
    assert_eq!(serde_json::to_value(auto).expect("ser"), json!("auto"));

    let off: QuietPolicy = serde_json::from_value(json!("off")).expect("off");
    assert_eq!(off, QuietPolicy::Off);

    let fixed: QuietPolicy =
        serde_json::from_value(json!({"start_hour": 11, "end_hour": 19})).expect("fixed");
    assert_eq!(
        fixed,
        QuietPolicy::Fixed(HourWindow::try_new(11, 19).expect("valid"))
    );
    assert_eq!(
        serde_json::to_value(fixed).expect("ser"),
        json!({"start_hour": 11, "end_hour": 19})
    );

    for bad in [
        json!("sometimes"),
        json!({"start_hour": 8, "end_hour": 8}),
        json!({"start_hour": 25, "end_hour": 8}),
        json!({"start_hour": 11, "end_hour": 19, "extra": true}),
    ] {
        assert!(
            serde_json::from_value::<QuietPolicy>(bad.clone()).is_err(),
            "should reject {bad}"
        );
    }
}

#[test]
fn infer_quiet_window_learns_daytime_and_wraparound_sleep_resisting_bursts() {
    let zone = ist();
    let now_ms = at_ist_ms(2026, 12, 23, 21, 0);

    // Owner sleeps 11:00-19:00 IST across 8 days, active 19:00-02:00 and 09:00-10:59.
    // On 2 days there is also a huge burst at 15:00 — distinct-day scoring must
    // still select 11:00-19:00!
    let mut buckets = Vec::new();
    for day in 15..=22 {
        for hour in [0, 1, 9, 10, 19, 20, 21, 22, 23] {
            buckets.push(at_ist_ms(2026, 12, day, hour, 5));
        }
    }
    for day in [16, 17] {
        for min in 0..40 {
            buckets.push(at_ist_ms(2026, 12, day, 15, min));
        }
    }
    let learned = infer_quiet_window(&buckets, &zone, now_ms).expect("learned daytime sleep");
    assert_eq!(learned, HourWindow::try_new(11, 19).expect("11-19"));

    // Midnight wrap-around sleeper (23:00-07:00 quiet).
    let mut night_buckets = Vec::new();
    for day in 15..=21 {
        for hour in 7..23 {
            night_buckets.push(at_ist_ms(2026, 12, day, hour, 10));
        }
    }
    let learned_night =
        infer_quiet_window(&night_buckets, &zone, now_ms).expect("learned night sleep");
    assert_eq!(learned_night, HourWindow::try_new(23, 7).expect("23-07"));

    // Exact 24/7 uniform activity has no contrast and yields None.
    let mut flat = Vec::new();
    for day in 15..=21 {
        for hour in 0..24 {
            flat.push(at_ist_ms(2026, 12, day, hour, 0));
        }
    }
    assert_eq!(infer_quiet_window(&flat, &zone, now_ms), None);

    // Fewer than 4 days or stale buckets outside 14-day window yield None.
    let mut too_few_days = Vec::new();
    for day in 20..=22 {
        for hour in [9, 10, 19, 20, 21, 22] {
            too_few_days.push(at_ist_ms(2026, 12, day, hour, 0));
        }
    }
    assert_eq!(infer_quiet_window(&too_few_days, &zone, now_ms), None);

    let stale: Vec<i64> = buckets.iter().map(|b| b - 15 * 86_400_000).collect();
    assert_eq!(infer_quiet_window(&stale, &zone, now_ms), None);
    assert_eq!(QUIET_WINDOW_HOURS, 8);
}

fn seed_learned_daytime_sleep(db: &rusqlite::Connection, quiet_hour_ms: i64) -> i64 {
    let stale_ms = quiet_hour_ms - RETENTION_MS - 3 * 86_400_000;
    record_activity(db, stale_ms).expect("old row");
    for day in 16..=21 {
        for hour in [0, 1, 9, 10, 19, 20, 21, 22, 23] {
            record_activity(db, at_ist_ms(2026, 12, day, hour, 0)).expect("activity");
        }
    }
    stale_ms
}

#[test]
fn wake_and_heartbeat_decisions_respect_cold_start_policy_and_live_awake_override() {
    let (_dir, db_path, agent) = setup_db();
    let db = catalog::open_verified(&db_path).expect("db");
    settings::configure(
        &db_path,
        agent,
        HostPluginId::Time,
        json!({"timezone": "Asia/Kolkata"}),
        "tz",
    )
    .expect("set tz");

    let quiet_hour_ms = at_ist_ms(2026, 12, 23, 14, 0);
    assert_eq!(
        evaluate_for_wakes(&db, quiet_hour_ms).expect("eval"),
        QuietDecision::Awake {
            reason: AwakeReason::InsufficientHistory,
            window: None
        }
    );
    assert_eq!(
        resolve_heartbeat_window(&db, agent, quiet_hour_ms).expect("hb window"),
        Some((DEFAULT_HEARTBEAT_QUIET, WindowSource::DefaultFallback))
    );

    let stale_ms = seed_learned_daytime_sleep(&db, quiet_hour_ms);
    let old_count: i64 = db
        .query_row(
            "SELECT count(*) FROM host_owner_activity WHERE bucket_ms <= ?1",
            [stale_ms],
            |r| r.get(0),
        )
        .expect("old pruned");
    assert_eq!(old_count, 0, "activity older than 21 days must be pruned");
    assert!(
        evaluate_for_wakes(&db, quiet_hour_ms)
            .expect("eval")
            .is_quiet()
    );
    assert!(
        is_quiet_for_heartbeat(&db, agent, quiet_hour_ms)
            .expect("hb quiet")
            .is_quiet()
    );

    let active_ms = quiet_hour_ms - (AWAKE_OVERRIDE_MS - 60_000);
    record_owner_message(&db, agent, Uuid::new_v4(), active_ms).expect("msg");
    assert_eq!(
        evaluate_for_wakes(&db, quiet_hour_ms).expect("awake override"),
        QuietDecision::Awake {
            reason: AwakeReason::RecentActivity,
            window: Some((
                HourWindow::try_new(11, 19).expect("11-19"),
                WindowSource::Learned
            ))
        }
    );
    assert!(
        !is_quiet_for_heartbeat(&db, agent, quiet_hour_ms)
            .expect("hb awake override")
            .is_quiet()
    );
    assert!(
        evaluate_for_wakes(&db, active_ms + AWAKE_OVERRIDE_MS)
            .expect("override expired")
            .is_quiet()
    );

    let other = AgentId::new();
    crate::test_agents::insert_agent(&db_path, &other.to_string());
    let before: i64 = db
        .query_row("SELECT max(bucket_ms) FROM host_owner_activity", [], |r| {
            r.get(0)
        })
        .expect("max");
    record_owner_message(
        &db,
        other,
        Uuid::new_v4(),
        Timestamp::now().as_millisecond(),
    )
    .expect("other");
    let after: i64 = db
        .query_row("SELECT max(bucket_ms) FROM host_owner_activity", [], |r| {
            r.get(0)
        })
        .expect("max after");
    assert_eq!(after, before);
}

#[test]
fn explicit_quiet_policies_override_learned_window() {
    let (_dir, db_path, agent) = setup_db();
    let db = catalog::open_verified(&db_path).expect("db");
    settings::configure(
        &db_path,
        agent,
        HostPluginId::Time,
        json!({"timezone": "Asia/Kolkata"}),
        "tz",
    )
    .expect("tz");
    let quiet_hour_ms = at_ist_ms(2026, 12, 23, 14, 0);
    seed_learned_daytime_sleep(&db, quiet_hour_ms);

    settings::configure(
        &db_path,
        agent,
        HostPluginId::Owner,
        json!({"quiet_hours": "off"}),
        "off",
    )
    .expect("quiet off");
    assert_eq!(
        evaluate_for_wakes(&db, quiet_hour_ms).expect("policy off"),
        QuietDecision::Awake {
            reason: AwakeReason::PolicyOff,
            window: None
        }
    );
    assert_eq!(
        resolve_heartbeat_window(&db, agent, quiet_hour_ms).expect("hb off"),
        None
    );
    assert_eq!(
        is_quiet_for_heartbeat(&db, agent, quiet_hour_ms).expect("hb off decision"),
        QuietDecision::Awake {
            reason: AwakeReason::PolicyOff,
            window: None
        }
    );

    // Future skewed bucket must not disable live-awake override.
    record_activity(&db, quiet_hour_ms + 30 * 86_400_000).expect("future bucket");
    settings::configure(
        &db_path,
        agent,
        HostPluginId::Owner,
        json!({"quiet_hours": {"start_hour": 11, "end_hour": 19}}),
        "fixed-future",
    )
    .expect("fixed");
    record_activity(&db, quiet_hour_ms - 60_000).expect("recent real bucket");
    assert_eq!(
        evaluate_for_wakes(&db, quiet_hour_ms).expect("future ignored"),
        QuietDecision::Awake {
            reason: AwakeReason::RecentActivity,
            window: Some((
                HourWindow::try_new(11, 19).expect("11-19"),
                WindowSource::Configured
            ))
        }
    );

    settings::configure(
        &db_path,
        agent,
        HostPluginId::Owner,
        json!({"quiet_hours": {"start_hour": 2, "end_hour": 6}}),
        "fixed",
    )
    .expect("fixed");
    assert_eq!(
        resolve_heartbeat_window(&db, agent, quiet_hour_ms).expect("hb fixed"),
        Some((
            HourWindow::try_new(2, 6).expect("2-6"),
            WindowSource::Configured
        ))
    );
    assert!(
        !evaluate_for_wakes(&db, quiet_hour_ms)
            .expect("14:00 outside 02-06")
            .is_quiet()
    );
}
