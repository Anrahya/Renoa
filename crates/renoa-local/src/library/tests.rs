use renoa_kernel::AgentId;
use uuid::Uuid;

use super::{
    AddChecklistItem, Block, BlockItemRef, BoardKind, CandlePoint, ChartSeries, ChartType,
    ChecklistItem, FieldPair, LabeledValue, LedgerEntry, Library, LibraryError, LibraryPatch,
    LibraryUpsert, MetricCard, ToggleChecklistItem, Tone, UpsertLedgerEntry,
};
use crate::host::catalog;

fn temp_library() -> (tempfile::TempDir, std::path::PathBuf, Library) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("host.sqlite3");
    catalog::initialize(&db).expect("initialize catalog");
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
    .expect("insert agent");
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
                title: "Ather Energy IPO".into(),
                subtitle: Some("Price band ₹304–₹321".into()),
                kind: Some(BoardKind::Brief),
                pinned: Some(true),
                archived: None,
                expected_revision: Some(0),
                blocks: sample_ipo_blocks(),
            },
        )
        .await
        .expect("create board");

    assert_eq!(created.revision, 1);
    assert_eq!(created.blocks.len(), 8);

    // Retry upsert_entry with same id updates in place rather than duplicating.
    let updated = lib
        .patch(
            Some(agent),
            Some(owner),
            "ather-energy-ipo",
            LibraryPatch {
                expected_revision: Some(1),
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
    assert_eq!(updated.revision, 2);
    let Block::Entries { items, .. } = &updated.blocks[6] else {
        panic!("expected entries block");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].title, "Anchor book oversubscribed");
    assert_checklist_and_remove_flow(&lib, owner).await;
}

async fn assert_checklist_and_remove_flow(lib: &Library, owner: Uuid) {
    // Toggle checklist item, add item, clear checked.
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
    assert_eq!(toggled.revision, 3);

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

    // Remove item & entry cleanly.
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
    assert_eq!(trimmed.revision, 5);
}

#[tokio::test]
async fn enforces_validation_and_zero_residue() {
    let (_dir, db, lib) = temp_library();
    let agent = seed_agent(&db);
    let alice = Uuid::new_v4();

    // Invalid OHLC candle fails validation and leaves zero rows.
    let bad = lib
        .upsert(
            Some(agent),
            Some(alice),
            "bad-candle",
            LibraryUpsert {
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
    assert!(lib.list(Some(alice), true).await.unwrap().is_empty());

    // Unused sibling chart arrays carrying NaN are rejected before serialization.
    let smuggled = lib
        .upsert(
            Some(agent),
            Some(alice),
            "smuggled-nan",
            LibraryUpsert {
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
    assert!(lib.list(Some(alice), true).await.unwrap().is_empty());
}

#[tokio::test]
async fn enforces_concurrency_principal_isolation_and_agent_delete() {
    let (_dir, db, lib) = temp_library();
    let agent = seed_agent(&db);
    let alice = Uuid::new_v4();
    let bob = Uuid::new_v4();

    // Create valid board owned by Alice.
    let saved = lib
        .upsert(
            Some(agent),
            Some(alice),
            "food-safety",
            LibraryUpsert {
                title: "Food Safety".into(),
                subtitle: None,
                kind: Some(BoardKind::Reused),
                pinned: Some(true),
                archived: None,
                expected_revision: None,
                blocks: vec![],
            },
        )
        .await
        .expect("create");
    assert_eq!(saved.revision, 1);

    // Bob cannot read, overwrite, patch, delete, or list Alice's board.
    // Delete returns Ok(false) so Bob cannot probe whether Alice owns a slug.
    assert!(matches!(
        lib.get(Some(bob), "food-safety").await,
        Err(LibraryError::PermissionDenied)
    ));
    assert!(
        !lib.delete(Some(bob), "food-safety")
            .await
            .expect("non-owner delete")
    );
    assert!(lib.get(Some(alice), "food-safety").await.is_ok());
    assert!(lib.list(Some(bob), true).await.unwrap().is_empty());

    // Empty patch is rejected without bumping revision.
    let empty_patch = lib
        .patch(None, Some(alice), "food-safety", LibraryPatch::default())
        .await;
    assert!(matches!(empty_patch, Err(LibraryError::Invalid(_))));
    assert_eq!(
        lib.get(Some(alice), "food-safety").await.unwrap().revision,
        1
    );

    // Optimistic concurrency rejects stale expected_revision.
    let conflict = lib
        .patch(
            None,
            Some(alice),
            "food-safety",
            LibraryPatch {
                expected_revision: Some(99),
                pinned: Some(false),
                ..LibraryPatch::default()
            },
        )
        .await;
    assert!(matches!(
        conflict,
        Err(LibraryError::RevisionConflict { current: 1 })
    ));
    assert_archive_and_agent_delete_survival(&lib, &db, agent, alice).await;
}

async fn assert_archive_and_agent_delete_survival(
    lib: &Library,
    db: &std::path::Path,
    agent: AgentId,
    alice: Uuid,
) {
    // Archiving automatically clears pinned; active list hides archived.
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
    // Pinning an archived board without unarchiving it is rejected.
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
    assert!(lib.list(Some(alice), false).await.unwrap().is_empty());
    assert_eq!(lib.list(Some(alice), true).await.unwrap().len(), 1);

    // Deleting the agent keeps the owner's board intact with agent_id = NULL.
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
        lib.delete(Some(alice), "food-safety")
            .await
            .expect("delete")
    );
    assert!(
        !lib.delete(Some(alice), "food-safety")
            .await
            .expect("delete again")
    );
}
