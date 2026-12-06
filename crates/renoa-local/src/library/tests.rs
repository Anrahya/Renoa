use renoa_kernel::AgentId;
use tempfile::TempDir;
use uuid::Uuid;

use super::{
    AddChecklistItem, Block, BlockItemRef, BoardKind, CandlePoint, ChartSeries, ChartType,
    ChecklistItem, FieldPair, LabeledValue, LedgerEntry, Library, LibraryError, LibraryPatch,
    LibraryUpsert, MetricCard, ToggleChecklistItem, Tone, UpdatedBy, UpsertLedgerEntry, list,
};
use crate::host::catalog;

fn temp_library() -> (TempDir, std::path::PathBuf, Library) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("host.sqlite3");
    catalog::initialize(&db).expect("init host catalog");
    let lib = Library::from_database(&db);
    (dir, db, lib)
}

fn seed_agent(db: &std::path::Path) -> AgentId {
    let id = AgentId::new();
    let conn = catalog::open_verified(db).expect("open db");
    conn.execute(
        "INSERT INTO host_agents(agent_id, name, created_at_ms, created_via,
            preset_id, operational_json, creator_kind, creator_component)
         VALUES (?1, 'Renoa', 1, 'provisioning', NULL, '{}', 'system', 'test')",
        [id.to_string()],
    )
    .expect("seed agent");
    id
}

fn sample_ipo_blocks() -> Vec<Block> {
    vec![
        Block::Metrics {
            id: "kpis".into(),
            title: Some("Snapshot".into()),
            items: vec![MetricCard {
                label: "GMP".into(),
                value: "+₹38".into(),
                note: Some("+11.8%".into()),
                status: Tone::Success,
            }],
        },
        Block::Chart {
            id: "gmp".into(),
            title: Some("GMP Trend".into()),
            chart_type: ChartType::Area,
            x: vec!["Dec 1".into(), "Dec 4".into()],
            series: vec![ChartSeries {
                name: "GMP".into(),
                values: vec![31.0, 38.0],
            }],
            items: vec![],
            candles: vec![],
        },
        Block::Chart {
            id: "ohlc".into(),
            title: Some("Price Action".into()),
            chart_type: ChartType::Candlestick,
            x: vec![],
            series: vec![],
            items: vec![],
            candles: vec![CandlePoint {
                label: "D1".into(),
                open: 304.0,
                high: 318.0,
                low: 301.0,
                close: 315.0,
            }],
        },
        Block::Chart {
            id: "mix".into(),
            title: Some("Mix".into()),
            chart_type: ChartType::Pie,
            x: vec![],
            series: vec![],
            items: vec![LabeledValue {
                label: "QIB".into(),
                value: 75.0,
            }],
            candles: vec![],
        },
        Block::Table {
            id: "peers".into(),
            title: Some("Peers".into()),
            columns: vec!["Company".into(), "EV/Sales".into()],
            rows: vec![vec!["Ather".into(), "5.2x".into()]],
        },
        Block::Checklist {
            id: "todo".into(),
            title: Some("Checks".into()),
            currency: Some("₹".into()),
            items: vec![ChecklistItem {
                id: String::new(),
                label: "Read RHP".into(),
                meta: None,
                amount: Some(15000.0),
                checked: false,
            }],
        },
        Block::Entries {
            id: "notes".into(),
            title: Some("Updates".into()),
            items: vec![LedgerEntry {
                id: "day-1".into(),
                title: "Anchor book filled".into(),
                subtitle: None,
                status: Tone::Success,
                status_label: Some("Strong".into()),
                fields: vec![FieldPair {
                    label: "Bid".into(),
                    value: "3.1x".into(),
                }],
                body: Some("Institutional demand solid.".into()),
                date: Some("2026-12-04".into()),
            }],
        },
        Block::Markdown {
            id: String::new(),
            title: Some("Risks".into()),
            body: "Battery pack volatility.".into(),
        },
    ]
}

#[tokio::test]
async fn round_trips_all_six_generic_blocks_and_idempotent_append() {
    let (_dir, db, lib) = temp_library();
    let agent = seed_agent(&db);
    let owner = Uuid::new_v4();

    let created = lib
        .upsert(
            Some(agent),
            Some(owner),
            "ather-energy-ipo",
            LibraryUpsert {
                operation_id: None,
                title: "Ather Energy IPO".into(),
                subtitle: Some("Price band ₹304–₹321".into()),
                kind: Some(BoardKind::Brief),
                pinned: Some(true),
                archived: None,
                expected_revision: Some(String::new()),
                blocks: sample_ipo_blocks(),
            },
        )
        .await
        .expect("create board");

    assert!(created.revision.ends_with(":1"));
    assert_eq!(created.updated_by, UpdatedBy::Agent);
    assert_eq!(created.blocks.len(), 8);

    // Blind upsert on an existing board without expected_revision is refused so
    // an agent cannot wipe out edits.
    let blind_overwrite = lib
        .upsert(
            Some(agent),
            Some(owner),
            "ather-energy-ipo",
            LibraryUpsert {
                operation_id: None,
                title: "Clobbered".into(),
                subtitle: None,
                kind: None,
                pinned: None,
                archived: None,
                expected_revision: None,
                blocks: vec![],
            },
        )
        .await;
    assert!(matches!(
        blind_overwrite,
        Err(LibraryError::RevisionConflict { current: Some(ref cur) }) if cur == &created.revision
    ));

    // Retry upsert_entry with same id updates in place rather than duplicating.
    let updated = lib
        .patch(
            Some(agent),
            Some(owner),
            "ather-energy-ipo",
            LibraryPatch {
                expected_revision: Some(created.revision),
                upsert_entry: Some(UpsertLedgerEntry {
                    block_id: "notes".into(),
                    block_title: None,
                    entry: LedgerEntry {
                        id: "day-1".into(),
                        title: "Anchor book oversubscribed".into(),
                        subtitle: None,
                        status: Tone::Success,
                        status_label: Some("Strong".into()),
                        fields: vec![],
                        body: None,
                        date: None,
                    },
                }),
                ..LibraryPatch::default()
            },
        )
        .await
        .expect("idempotent entry upsert");
    assert!(updated.revision.ends_with(":2"));
    let Block::Entries { items, .. } = &updated.blocks[6] else {
        panic!("expected entries block");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].title, "Anchor book oversubscribed");
    assert_checklist_and_remove_flow(&lib, owner).await;
}

async fn assert_checklist_and_remove_flow(lib: &Library, owner: Uuid) {
    let toggled = lib
        .patch(
            None,
            Some(owner),
            "ather-energy-ipo",
            LibraryPatch {
                toggle_item: Some(ToggleChecklistItem {
                    block_id: "todo".into(),
                    item_id: "read-rhp".into(),
                    checked: true,
                }),
                add_item: Some(AddChecklistItem {
                    block_id: "todo".into(),
                    block_title: None,
                    item: ChecklistItem {
                        id: "apply-upi".into(),
                        label: "Submit UPI mandate".into(),
                        meta: Some("Before 4pm".into()),
                        amount: None,
                        checked: false,
                    },
                }),
                ..LibraryPatch::default()
            },
        )
        .await
        .expect("toggle and add");
    assert!(toggled.revision.ends_with(":3"));
    assert_eq!(toggled.updated_by, UpdatedBy::Owner);

    let cleared = lib
        .patch(
            None,
            Some(owner),
            "ather-energy-ipo",
            LibraryPatch {
                clear_checked: Some("todo".into()),
                ..LibraryPatch::default()
            },
        )
        .await
        .expect("clear checked");
    let Block::Checklist { items, .. } = &cleared.blocks[5] else {
        panic!("expected checklist");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, "apply-upi");

    let trimmed = lib
        .patch(
            None,
            Some(owner),
            "ather-energy-ipo",
            LibraryPatch {
                remove_item: Some(BlockItemRef {
                    block_id: "todo".into(),
                    item_id: "apply-upi".into(),
                }),
                remove_entry: Some(BlockItemRef {
                    block_id: "notes".into(),
                    item_id: "day-1".into(),
                }),
                ..LibraryPatch::default()
            },
        )
        .await
        .expect("remove item and entry");
    assert!(trimmed.revision.ends_with(":5"));
}

#[tokio::test]
async fn enforces_validation_and_zero_residue() {
    let (_dir, db, lib) = temp_library();
    let agent = seed_agent(&db);
    let alice = Uuid::new_v4();

    let bad = lib
        .upsert(
            Some(agent),
            Some(alice),
            "bad-candle",
            LibraryUpsert {
                operation_id: None,
                title: "Bad".into(),
                subtitle: None,
                kind: None,
                pinned: None,
                archived: None,
                expected_revision: None,
                blocks: vec![Block::Chart {
                    id: "c".into(),
                    title: None,
                    chart_type: ChartType::Candlestick,
                    x: vec![],
                    series: vec![],
                    items: vec![],
                    candles: vec![CandlePoint {
                        label: "D1".into(),
                        open: 100.0,
                        high: 110.0,
                        low: 105.0,
                        close: 108.0,
                    }],
                }],
            },
        )
        .await;
    assert!(matches!(bad, Err(LibraryError::Invalid(_))));
    assert!(
        lib.list(Some(alice), true, None)
            .await
            .unwrap()
            .items
            .is_empty()
    );

    let smuggled = lib
        .upsert(
            Some(agent),
            Some(alice),
            "smuggled-nan",
            LibraryUpsert {
                operation_id: None,
                title: "Bad Chart".into(),
                subtitle: None,
                kind: None,
                pinned: None,
                archived: None,
                expected_revision: None,
                blocks: vec![Block::Chart {
                    id: "c".into(),
                    title: None,
                    chart_type: ChartType::Line,
                    x: vec!["D1".into(), "D2".into()],
                    series: vec![ChartSeries {
                        name: "A".into(),
                        values: vec![1.0, 2.0],
                    }],
                    items: vec![LabeledValue {
                        label: "smuggled".into(),
                        value: f64::NAN,
                    }],
                    candles: vec![],
                }],
            },
        )
        .await;
    assert!(matches!(smuggled, Err(LibraryError::Invalid(_))));
    assert!(
        lib.list(Some(alice), true, None)
            .await
            .unwrap()
            .items
            .is_empty()
    );
}

#[tokio::test]
async fn enforces_concurrency_principal_isolation_and_agent_delete() {
    let (_dir, db, lib) = temp_library();
    let agent = seed_agent(&db);
    let alice = Uuid::new_v4();
    let bob = Uuid::new_v4();

    let saved = lib
        .upsert(
            Some(agent),
            Some(alice),
            "food-safety",
            LibraryUpsert {
                operation_id: None,
                title: "Food Safety".into(),
                subtitle: None,
                kind: Some(BoardKind::Living),
                pinned: Some(true),
                archived: None,
                expected_revision: None,
                blocks: vec![],
            },
        )
        .await
        .expect("create");
    assert!(saved.revision.ends_with(":1"));

    assert!(matches!(
        lib.get(Some(bob), "food-safety").await,
        Err(LibraryError::PermissionDenied)
    ));
    assert!(
        !lib.delete(Some(bob), "food-safety", None, None)
            .await
            .expect("non-owner delete")
    );
    assert!(lib.get(Some(alice), "food-safety").await.is_ok());
    assert!(
        lib.list(Some(bob), true, None)
            .await
            .unwrap()
            .items
            .is_empty()
    );

    let empty_patch = lib
        .patch(None, Some(alice), "food-safety", LibraryPatch::default())
        .await;
    assert!(matches!(empty_patch, Err(LibraryError::Invalid(_))));

    let conflict = lib
        .patch(
            None,
            Some(alice),
            "food-safety",
            LibraryPatch {
                expected_revision: Some("00000000-0000-0000-0000-000000000000:1".into()),
                pinned: Some(false),
                ..LibraryPatch::default()
            },
        )
        .await;
    assert!(matches!(
        conflict,
        Err(LibraryError::RevisionConflict { current: Some(ref cur) }) if cur == &saved.revision
    ));
    assert_archive_and_agent_delete_survival(&lib, &db, agent, alice).await;
}

async fn assert_archive_and_agent_delete_survival(
    lib: &Library,
    db: &std::path::Path,
    agent: AgentId,
    alice: Uuid,
) {
    let archived = lib
        .patch(
            None,
            Some(alice),
            "food-safety",
            LibraryPatch {
                archived: Some(true),
                ..LibraryPatch::default()
            },
        )
        .await
        .expect("archive");
    assert!(archived.archived);
    assert!(!archived.pinned);
    let bad_pin = lib
        .patch(
            None,
            Some(alice),
            "food-safety",
            LibraryPatch {
                pinned: Some(true),
                ..LibraryPatch::default()
            },
        )
        .await;
    assert!(matches!(bad_pin, Err(LibraryError::Invalid(_))));
    assert!(
        lib.list(Some(alice), false, None)
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(
        lib.list(Some(alice), true, None).await.unwrap().items.len(),
        1
    );

    {
        let conn = catalog::open_verified(db).expect("open db");
        conn.execute(
            "DELETE FROM host_agents WHERE agent_id = ?1",
            [agent.to_string()],
        )
        .expect("delete agent");
    }
    let survivor = lib
        .get(Some(alice), "food-safety")
        .await
        .expect("board survives agent deletion");
    assert_eq!(survivor.agent_id, None);
    assert!(
        lib.delete(Some(alice), "food-safety", None, None)
            .await
            .expect("delete")
    );
    assert!(
        !lib.delete(Some(alice), "food-safety", None, None)
            .await
            .expect("delete again")
    );
}

#[tokio::test]
async fn rejects_stale_writes_after_delete_and_recreate_and_replays_operation_id() {
    let (_dir, _db, lib) = temp_library();
    let owner = Uuid::new_v4();

    let first = lib
        .upsert(
            None,
            Some(owner),
            "cart",
            LibraryUpsert {
                operation_id: Some(Uuid::new_v4()),
                title: "Cart V1".into(),
                subtitle: None,
                kind: Some(BoardKind::Living),
                pinned: None,
                archived: None,
                expected_revision: Some(String::new()),
                blocks: vec![],
            },
        )
        .await
        .expect("create v1");

    // Idempotent retry under operation_id without item.id does not duplicate items.
    let add_op = Uuid::new_v4();
    let patch = LibraryPatch {
        operation_id: Some(add_op),
        add_item: Some(AddChecklistItem {
            block_id: "items".into(),
            block_title: Some("To buy".into()),
            item: ChecklistItem {
                id: String::new(),
                label: "Milk".into(),
                meta: None,
                amount: None,
                checked: false,
            },
        }),
        ..LibraryPatch::default()
    };
    let once = lib
        .patch(None, Some(owner), "cart", patch.clone())
        .await
        .expect("first add");
    let twice = lib
        .patch(None, Some(owner), "cart", patch)
        .await
        .expect("replayed add");
    assert_eq!(once, twice);
    let Block::Checklist { items, .. } = &twice.blocks[0] else {
        panic!("checklist");
    };
    assert_eq!(items.len(), 1);

    // Reusing the same operation_id for a different write is rejected.
    let reused = lib
        .patch(
            None,
            Some(owner),
            "cart",
            LibraryPatch {
                operation_id: Some(add_op),
                pinned: Some(true),
                ..LibraryPatch::default()
            },
        )
        .await;
    assert!(matches!(reused, Err(LibraryError::OperationReused(id)) if id == add_op));
    assert_stale_writes_after_delete_and_recreate(&lib, owner, first.revision).await;
}

async fn assert_stale_writes_after_delete_and_recreate(
    lib: &Library,
    owner: Uuid,
    first_revision: String,
) {
    // Deleting and recreating the slug produces a distinct incarnation revision.
    assert!(
        lib.delete(Some(owner), "cart", Some(Uuid::new_v4()), None)
            .await
            .expect("delete")
    );
    let second = lib
        .upsert(
            None,
            Some(owner),
            "cart",
            LibraryUpsert {
                operation_id: Some(Uuid::new_v4()),
                title: "Cart V2".into(),
                subtitle: None,
                kind: Some(BoardKind::Living),
                pinned: None,
                archived: None,
                expected_revision: Some(String::new()),
                blocks: vec![],
            },
        )
        .await
        .expect("create v2");
    assert_ne!(first_revision, second.revision);

    // Both conditional PUT and PATCH carrying the deleted board's revision fail.
    let stale_put = lib
        .upsert(
            None,
            Some(owner),
            "cart",
            LibraryUpsert {
                operation_id: Some(Uuid::new_v4()),
                title: "Stale".into(),
                subtitle: None,
                kind: None,
                pinned: None,
                archived: None,
                expected_revision: Some(first_revision.clone()),
                blocks: vec![],
            },
        )
        .await;
    assert!(matches!(
        stale_put,
        Err(LibraryError::RevisionConflict { .. })
    ));

    let stale_patch = lib
        .patch(
            None,
            Some(owner),
            "cart",
            LibraryPatch {
                operation_id: Some(Uuid::new_v4()),
                expected_revision: Some(first_revision.clone()),
                pinned: Some(true),
                ..LibraryPatch::default()
            },
        )
        .await;
    assert!(matches!(
        stale_patch,
        Err(LibraryError::RevisionConflict { .. })
    ));

    // Conditional DELETE carrying the deleted incarnation's revision fails and preserves V2.
    let stale_delete = lib
        .delete(
            Some(owner),
            "cart",
            Some(Uuid::new_v4()),
            Some(&first_revision),
        )
        .await;
    assert!(matches!(
        stale_delete,
        Err(LibraryError::RevisionConflict { .. })
    ));
    assert_eq!(
        lib.get(Some(owner), "cart").await.expect("v2 intact").title,
        "Cart V2"
    );
    assert!(
        lib.delete(
            Some(owner),
            "cart",
            Some(Uuid::new_v4()),
            Some(&second.revision),
        )
        .await
        .expect("matching revision deletes")
    );
}

#[tokio::test]
async fn paginates_across_active_and_archived_boards_deterministically() {
    let (_dir, db, lib) = temp_library();
    let owner = Uuid::new_v4();

    for (slug, pinned, archived) in [
        ("alpha", true, false),
        ("beta", false, false),
        ("gamma", false, false),
        ("old-recipe", false, true),
    ] {
        lib.upsert(
            None,
            Some(owner),
            slug,
            LibraryUpsert {
                operation_id: None,
                title: slug.to_owned(),
                subtitle: None,
                kind: Some(BoardKind::Living),
                pinned: Some(pinned),
                archived: Some(archived),
                expected_revision: None,
                blocks: vec![],
            },
        )
        .await
        .expect("seed board");
    }

    let mut collected = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let page =
            list::list_sync(&db, Some(owner), true, cursor.as_deref(), Some(2)).expect("list page");
        collected.extend(page.items.into_iter().map(|s| s.slug));
        if page.next_cursor.is_none() {
            break;
        }
        cursor = page.next_cursor;
    }
    assert_eq!(collected.len(), 4);
    assert_eq!(collected[0], "alpha");
    assert_eq!(collected[3], "old-recipe");
    assert!(matches!(
        list::list_sync(&db, Some(owner), true, Some("bad-cursor"), Some(2)),
        Err(LibraryError::Invalid(_))
    ));
}
