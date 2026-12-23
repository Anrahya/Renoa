use jiff::civil::DateTime;
use mnem::mind::{Nudge, When};
use renoa_kernel::CommandId;
use uuid::Uuid;

use super::{
    DAILY_BUDGET, ExpiryReason, MAX_AGE_MS, MAX_SURFACED_DAYS, RETURN_LIMIT, observe_and_prune,
    plan, record_surfaced,
};
use crate::host::catalog;

fn next_session(id: &str, notify: bool, until: Option<&str>) -> Nudge {
    Nudge {
        id: id.to_owned(),
        when: When::NextSession,
        until: until.map(|u| u.parse::<DateTime>().expect("datetime")),
        action: format!("Handle {id}"),
        why: "Note (#0)".to_owned(),
        notify,
    }
}

#[test]
fn budget_caps_per_return_and_day_rotates_fairly_and_is_command_idempotent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("host.sqlite3");
    catalog::initialize(&db_path).expect("catalog");
    let db = catalog::open_verified(&db_path).expect("db");
    let principal = Uuid::new_v4();
    let t0 = 1_800_000_000_000_i64;
    let nudges = vec![
        next_session("a", true, None),
        next_session("b", true, None),
        next_session("quiet", false, None),
    ];

    // First return picks "a" (respects RETURN_LIMIT = 1 and ignores quiet).
    let p1 = plan(&db, principal, &nudges, "2026-12-23", t0, RETURN_LIMIT).expect("p1");
    assert_eq!(p1.selected, vec!["a"]);
    assert_eq!(p1.budget_remaining, DAILY_BUDGET);
    let cmd1 = CommandId::new();
    record_surfaced(&db, principal, "a", "2026-12-23", cmd1, t0).expect("rec1");
    // Exact command replay must not double-count today's budget.
    record_surfaced(&db, principal, "a", "2026-12-23", cmd1, t0).expect("replay1");

    // Second return rotates to "b" because "b" has 0 surfaced days vs "a"'s 1.
    let p2 = plan(
        &db,
        principal,
        &nudges,
        "2026-12-23",
        t0 + 3_600_000,
        RETURN_LIMIT,
    )
    .expect("p2");
    assert_eq!(p2.selected, vec!["b"]);
    assert_eq!(p2.budget_remaining, 1);
    record_surfaced(
        &db,
        principal,
        "b",
        "2026-12-23",
        CommandId::new(),
        t0 + 3_600_000,
    )
    .expect("rec2");

    // Daily budget exhausted -> nothing else surfaces today, even if "b" is dismissed mid-day!
    observe_and_prune(
        &db,
        principal,
        &["a".to_owned()],
        &["a".to_owned()],
        "2026-12-23",
        t0 + 4_000_000,
    )
    .expect("prune same day");
    let p3 = plan(
        &db,
        principal,
        &nudges[..1],
        "2026-12-23",
        t0 + 7_200_000,
        RETURN_LIMIT,
    )
    .expect("p3");
    assert!(
        p3.selected.is_empty(),
        "dismissing a nudge mid-day must not refund today's budget"
    );
    assert_eq!(p3.budget_remaining, 0);

    // Next local day resets budget and prunes dismissed "b".
    observe_and_prune(
        &db,
        principal,
        &["a".to_owned()],
        &["a".to_owned()],
        "2026-12-24",
        t0 + 86_400_000,
    )
    .expect("prune next day");
    let b_left: i64 = db
        .query_row(
            "SELECT count(*) FROM host_memory_nudge_state WHERE principal_id = ?1 AND nudge_id = 'b'",
            [principal.to_string()],
            |r| r.get(0),
        )
        .expect("b count");
    assert_eq!(b_left, 0);
}

#[test]
fn decay_expires_old_or_ignored_untimed_nudges_without_touching_explicit_until() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("host.sqlite3");
    catalog::initialize(&db_path).expect("catalog");
    let db = catalog::open_verified(&db_path).expect("db");
    let principal = Uuid::new_v4();
    let t0 = 1_800_000_000_000_i64;

    let nudges = vec![
        next_session("too-old", true, None),
        next_session("ignored", true, None),
        next_session("explicit-until", true, Some("2027-02-01T09:00")),
    ];
    observe_and_prune(
        &db,
        principal,
        &["too-old".to_owned(), "explicit-until".to_owned()],
        &[
            "too-old".to_owned(),
            "ignored".to_owned(),
            "explicit-until".to_owned(),
        ],
        "2026-12-01",
        t0,
    )
    .expect("seed first_seen");

    for d in 0..MAX_SURFACED_DAYS {
        let day_ms = t0 + MAX_AGE_MS - (i64::from(MAX_SURFACED_DAYS - d) + 1) * 86_400_000;
        record_surfaced(
            &db,
            principal,
            "ignored",
            &format!("2026-12-{:02}", 10 + d),
            CommandId::new(),
            day_ms,
        )
        .expect("surface ignored");
    }

    let planned = plan(&db, principal, &nudges, "2026-12-20", t0 + MAX_AGE_MS, 5).expect("plan");
    assert_eq!(planned.selected, vec!["explicit-until"]);
    assert_eq!(
        planned.expired,
        vec![
            ("too-old".to_owned(), ExpiryReason::TooOld),
            ("ignored".to_owned(), ExpiryReason::IgnoredTooOften),
        ]
    );
    assert_eq!(planned.observed, vec!["explicit-until"]);
}

#[test]
fn observe_and_prune_preserves_newer_day_rows_across_midnight() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("host.sqlite3");
    catalog::initialize(&db_path).expect("catalog");
    let db = catalog::open_verified(&db_path).expect("db");
    let principal = Uuid::new_v4();
    let t0 = 1_800_000_000_000_i64;

    record_surfaced(
        &db,
        principal,
        "next-day-nudge",
        "2026-12-24",
        CommandId::new(),
        t0 + 86_400_000,
    )
    .expect("surface after midnight");
    record_surfaced(
        &db,
        principal,
        "older-stale",
        "2026-12-22",
        CommandId::new(),
        t0 - 86_400_000,
    )
    .expect("surface before yesterday");

    observe_and_prune(&db, principal, &[], &[], "2026-12-23", t0).expect("prune old pin");
    let kept: Vec<String> = db
        .prepare("SELECT nudge_id FROM host_memory_nudge_state WHERE principal_id = ?1 ORDER BY nudge_id")
        .expect("prep")
        .query_map([principal.to_string()], |r| r.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("ids");
    assert_eq!(kept, vec!["next-day-nudge"]);
}
