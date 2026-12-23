use super::{
    HostCatalogError, cutover, initialize, open_verified, restore_schema_34_automations,
    restore_schema_35, restore_schema_36, restore_schema_37, restore_schema_38, restore_schema_39,
};

#[test]
fn schema_29_removes_retired_mcp_loader_from_stored_selection() {
    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    initialize(&database).expect("initialize current catalog");
    {
        let connection = open_verified(&database).expect("open current catalog");
        super::restore_routine_tables(&connection);
        connection
            .execute_batch(
                "INSERT INTO host_agents(agent_id, name, created_at_ms, created_via,
                preset_id, operational_json, creator_kind, creator_component)
             VALUES ('00000000-0000-0000-0000-000000000001', 'Fixture', 1,
                'provisioning', NULL, '{}', 'system', 'migration-test');
             INSERT INTO host_agent_tool_selections(agent_id, revision, tools_json)
             VALUES ('00000000-0000-0000-0000-000000000001', 1,
                '[\"plugin_search\",\"tool_load\",\"tool_execute\"]');
             UPDATE host_metadata SET schema_version = 29 WHERE singleton = 1;
             PRAGMA user_version = 29;",
            )
            .expect("construct schema-29 selection");
    }
    initialize(&database).expect("migrate schema-29 selection");
    let connection = open_verified(&database).expect("open migrated catalog");
    let (revision, tools): (i64, String) = connection
        .query_row(
            "SELECT revision, tools_json FROM host_agent_tool_selections WHERE agent_id = ?1",
            ["00000000-0000-0000-0000-000000000001"],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read migrated selection");
    assert_eq!(revision, 2);
    assert_eq!(tools, "[]");
}

#[test]
fn schema_28_selections_remove_retired_host_tool_names_once() {
    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    initialize(&database).expect("initialize current catalog");
    {
        let connection = open_verified(&database).expect("open current catalog");
        super::restore_routine_tables(&connection);
        connection
            .execute_batch(
                "INSERT INTO host_agents(agent_id, name, created_at_ms, created_via,
                preset_id, operational_json, creator_kind, creator_component)
             VALUES ('00000000-0000-0000-0000-000000000001', 'Fixture', 1,
                'provisioning', NULL, '{}', 'system', 'migration-test');
             INSERT INTO host_agent_tool_selections(agent_id, revision, tools_json)
             VALUES ('00000000-0000-0000-0000-000000000001', 4,
                '[\"extension_manage\",\"tool_search\",\"tool_load\",\"bash\"]');
             INSERT INTO host_agent_creations(operation_id, agent_id, request_json, result_json)
             VALUES ('00000000-0000-0000-0000-000000000002',
                '00000000-0000-0000-0000-000000000001', '{}',
                '{\"tool_selection\":{\"revision\":1,\"tools\":[\"extension_manage\",\"tool_search\",\"tool_load\"]}}');
             INSERT INTO host_agent_renames(operation_id, agent_id, actor_agent_id, request_json, result_json)
             VALUES ('00000000-0000-0000-0000-000000000003',
                '00000000-0000-0000-0000-000000000001',
                '00000000-0000-0000-0000-000000000001', '{}',
                '{\"tool_selection\":{\"revision\":2,\"tools\":[\"extension_manage\",\"tool_load\"]}}');
             INSERT INTO host_agent_tool_selection_operations(operation_id, request_json, result_json)
             VALUES ('00000000-0000-0000-0000-000000000004', '{}',
                '{\"revision\":3,\"tools\":[\"tool_search\",\"tool_load\"]}');
             UPDATE host_metadata SET schema_version = 28 WHERE singleton = 1;
             PRAGMA user_version = 28;",
            )
            .expect("construct schema-28 selection");
    }
    initialize(&database).expect("migrate schema-28 selections");
    initialize(&database).expect("reopening the current catalog is stable");
    let connection = open_verified(&database).expect("open migrated catalog");
    let (revision, encoded): (i64, String) = connection
        .query_row(
            "SELECT revision, tools_json FROM host_agent_tool_selections WHERE agent_id = ?1",
            ["00000000-0000-0000-0000-000000000001"],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read migrated selection");
    assert_eq!(revision, 5);
    assert_eq!(encoded, r#"["bash"]"#);
    for (table, expected) in [
        ("host_agent_creations", "[]"),
        ("host_agent_renames", "[]"),
        ("host_agent_tool_selection_operations", "[]"),
    ] {
        let path = if table == "host_agent_tool_selection_operations" {
            "$.tools"
        } else {
            "$.tool_selection.tools"
        };
        let selected: String = connection
            .query_row(
                &format!("SELECT json_extract(result_json, '{path}') FROM {table}"),
                [],
                |row| row.get(0),
            )
            .expect("read migrated receipt");
        assert_eq!(
            selected, expected,
            "{table} receipt must contain only machine grants"
        );
    }
}

#[test]
fn schema_ten_adds_an_unbound_shared_registry_cursor() {
    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    initialize(&database).expect("initialize current catalog");
    {
        let connection = open_verified(&database).expect("open current catalog");
        connection
            .execute_batch(
                "INSERT INTO mcp_integrations(
                    integration_id, kind, endpoint, request_headers_json
                 ) VALUES (
                    'retained', 'direct_streamable_http', 'https://example.com/mcp', '{}'
                 );
                 DROP TABLE host_agents;
                 DROP TABLE host_identity;
                 DROP TABLE shared_plugin_registry_state;
                 UPDATE host_metadata SET schema_version = 10 WHERE singleton = 1;
                 PRAGMA user_version = 10;",
            )
            .expect("construct schema-ten fixture");
    }
    let refused = initialize(&database);
    assert!(
        matches!(&refused, Err(HostCatalogError::Invalid(message)) if message.contains("reset")),
        "an earlier data root must be refused until it is reset: {refused:?}"
    );
    cutover(&database).expect("cut over schema ten");
    initialize(&database).expect("open after the cutover");
    let connection = open_verified(&database).expect("open cut-over catalog");
    let rows = connection
        .query_row(
            "SELECT COUNT(*) FROM shared_plugin_registry_state",
            [],
            |row| row.get::<_, u32>(0),
        )
        .expect("read shared registry state");
    assert_eq!(rows, 0);
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM mcp_integrations WHERE integration_id = 'retained'",
                [],
                |row| row.get::<_, u32>(0),
            )
            .expect("retained integration"),
        1
    );
}

#[test]
fn a_creation_receipt_without_a_result_is_refused_and_repaired() {
    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    initialize(&database).expect("initialize current catalog");
    {
        let connection = open_verified(&database).expect("open current catalog");
        super::restore_routine_tables(&connection);
        connection
            .execute_batch(
                "DROP TABLE host_agent_creations;
                 CREATE TABLE host_agent_creations (
                    operation_id TEXT PRIMARY KEY,
                    agent_id TEXT NOT NULL REFERENCES host_agents(agent_id),
                    request_json TEXT NOT NULL CHECK (json_valid(request_json))
                 ) STRICT;
                 UPDATE host_metadata SET schema_version = 27 WHERE singleton = 1;
                 PRAGMA user_version = 27;",
            )
            .expect("construct schema-twenty-seven fixture");
    }
    let refused = initialize(&database);
    assert!(
        matches!(&refused, Err(HostCatalogError::Invalid(message)) if message.contains("reset")),
        "a receipt without a stored result must be refused until it is reset: {refused:?}"
    );
    cutover(&database).expect("cut over schema twenty-seven");
    initialize(&database).expect("open after the cutover");
    let connection = open_verified(&database).expect("open cut-over catalog");
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('host_agent_creations')
                 WHERE name = 'result_json'",
                [],
                |row| row.get::<_, u32>(0),
            )
            .expect("read creation receipt columns"),
        1,
        "the cutover must restore the canonical receipt shape"
    );
}

/// Schema 32 carried the GitHub review tables. Their rows reference each other
/// and an agent while foreign keys are enforced, so children must drop first.
#[test]
fn schema_32_drops_the_retired_review_tables_in_place() {
    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    initialize(&database).expect("initialize current catalog");
    {
        let connection = open_verified(&database).expect("open current catalog");
        super::restore_routine_tables(&connection);
        connection
            .execute_batch(
                "INSERT INTO host_agents(agent_id, name, created_at_ms, created_via,
                    preset_id, operational_json, creator_kind, creator_component)
                 VALUES ('00000000-0000-0000-0000-000000000001', 'Reviewer', 1,
                    'provisioning', NULL, '{}', 'system', 'migration-test');
                 CREATE TABLE host_review_repositories (
                    repository_id INTEGER PRIMARY KEY CHECK(repository_id>0),
                    agent_id TEXT NOT NULL REFERENCES host_agents(agent_id),
                    record_json TEXT NOT NULL CHECK(json_valid(record_json))
                 ) STRICT;
                 CREATE TABLE host_review_operations (
                    operation_id TEXT PRIMARY KEY, request_json TEXT NOT NULL,
                    result_json TEXT NOT NULL
                 ) STRICT;
                 CREATE TABLE host_review_requests (
                    sequence INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
                    repository_id INTEGER NOT NULL
                        REFERENCES host_review_repositories(repository_id)
                 ) STRICT;
                 CREATE TABLE host_review_deliveries (
                    delivery_id TEXT PRIMARY KEY, result_json TEXT NOT NULL
                 ) STRICT;
                 CREATE TABLE host_review_runs (
                    request_id TEXT PRIMARY KEY REFERENCES host_review_requests(id)
                 ) STRICT;
                 CREATE TABLE host_review_jobs (
                    request_id TEXT PRIMARY KEY REFERENCES host_review_requests(id)
                 ) STRICT;
                 CREATE TABLE host_review_publications (
                    request_id TEXT PRIMARY KEY REFERENCES host_review_requests(id)
                 ) STRICT;
                 INSERT INTO host_review_repositories
                 VALUES (7, '00000000-0000-0000-0000-000000000001', '{}');
                 INSERT INTO host_review_operations VALUES ('operation', '{}', '{}');
                 INSERT INTO host_review_requests(id, repository_id) VALUES ('request', 7);
                 INSERT INTO host_review_deliveries VALUES ('delivery', '{}');
                 INSERT INTO host_review_runs VALUES ('request');
                 INSERT INTO host_review_jobs VALUES ('request');
                 INSERT INTO host_review_publications VALUES ('request');
                 UPDATE host_metadata SET schema_version = 32 WHERE singleton = 1;
                 PRAGMA user_version = 32;",
            )
            .expect("construct schema-32 review tables");
    }
    initialize(&database).expect("upgrade schema 32 in place");
    initialize(&database).expect("reopening the upgraded catalog is stable");
    let connection = open_verified(&database).expect("open upgraded catalog");
    let review_tables: u32 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'host\\_review\\_%' ESCAPE '\\'",
            [],
            |row| row.get(0),
        )
        .expect("count review tables");
    assert_eq!(review_tables, 0, "schema 33 must retire every review table");
    let agents: u32 = connection
        .query_row("SELECT COUNT(*) FROM host_agents", [], |row| row.get(0))
        .expect("count agents");
    assert_eq!(agents, 1, "an in-place upgrade keeps agent rows");
}

/// Builds a schema 33 catalog holding one automation with a pending run, a
/// deletion, both receipt kinds, and a disabled `renoa.routines` activation.
fn schema_33_with_routines(database: &std::path::Path) {
    initialize(database).expect("initialize current catalog");
    let connection = open_verified(database).expect("open current catalog");
    connection
        .execute_batch(
            "INSERT INTO host_agents(agent_id, name, created_at_ms, created_via,
                preset_id, operational_json, creator_kind, creator_component)
             VALUES ('00000000-0000-0000-0000-000000000001', 'Scheduler', 1,
                'provisioning', NULL, '{}', 'system', 'migration-test');
             INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json,
                enabled, revision, next_due_ms)
             VALUES ('00000000-0000-0000-0000-00000000000a',
                '00000000-0000-0000-0000-000000000001', 'Morning', 'Summarize.',
                '{\"interval\":{\"hours\":24}}', 1, 2, 100);
             INSERT INTO host_automation_runs(id, automation_id, agent_id,
                due_ms, admitted_at_ms, submission, output)
             VALUES ('00000000-0000-0000-0000-00000000000b',
                '00000000-0000-0000-0000-00000000000a',
                '00000000-0000-0000-0000-000000000001', 100, 101, 'Summarize.', NULL);
             INSERT INTO host_automation_deletions VALUES ('00000000-0000-0000-0000-00000000000a');
             INSERT INTO host_automation_mutations VALUES ('00000000-0000-0000-0000-00000000000c',
                '00000000-0000-0000-0000-000000000001', '{}', '{}');
             INSERT INTO host_automation_owner_mutations VALUES ('00000000-0000-0000-0000-00000000000d',
                'owner', '{}', '{}');
             INSERT INTO host_agent_builtin_plugins
             VALUES ('00000000-0000-0000-0000-000000000001', 'renoa.automations', 0);
             INSERT INTO host_builtin_plugin_operations
             VALUES ('00000000-0000-0000-0000-000000000001', 'operation',
                '{\"plugin_id\":\"renoa.automations\",\"enabled\":false}',
                '{\"plugin_id\":\"renoa.automations\",\"enabled\":false}');",
        )
        .expect("seed automation rows");
    super::restore_routine_tables(&connection);
    connection
        .execute_batch(
            "UPDATE host_metadata SET schema_version = 33 WHERE singleton = 1;
             PRAGMA user_version = 33;",
        )
        .expect("mark schema 33");
}

fn count(connection: &rusqlite::Connection, sql: &str) -> u32 {
    connection
        .query_row(sql, [], |row| row.get(0))
        .expect("count rows")
}

#[test]
fn schema_33_renames_routines_to_automations_in_place() {
    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    schema_33_with_routines(&database);

    initialize(&database).expect("upgrade schema 33 in place");
    initialize(&database).expect("reopening the upgraded catalog is stable");
    let connection = open_verified(&database).expect("open upgraded catalog");
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE '%routine%'"
        ),
        0,
        "no table or index keeps the routine name"
    );
    for (table, rows) in [
        ("host_automations", 1),
        ("host_automation_runs WHERE output IS NULL", 1),
        ("host_automation_deletions", 1),
        ("host_automation_mutations", 1),
        ("host_automation_owner_mutations", 1),
    ] {
        assert_eq!(
            count(&connection, &format!("SELECT COUNT(*) FROM {table}")),
            rows,
            "{table} keeps its rows"
        );
    }
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM host_automation_runs AS run
             JOIN host_automation_deletions AS deletion ON deletion.automation_id = run.automation_id"
        ),
        1,
        "renamed columns still link a run and a deletion to their automation"
    );
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'host_automation_pending'"
        ),
        1
    );
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM host_agent_builtin_plugins
             WHERE plugin_id = 'renoa.automations' AND enabled = 0"
        ),
        1,
        "a disabled plugin stays disabled under its new id"
    );
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM host_builtin_plugin_operations
             WHERE request_json LIKE '%renoa.automations%' AND result_json LIKE '%renoa.automations%'"
        ),
        1
    );
    connection
        .execute(
            "INSERT INTO host_agent_builtin_plugins
             VALUES ('00000000-0000-0000-0000-000000000001', 'renoa.routines', 1)",
            [],
        )
        .expect_err("the old plugin id is no longer allowed");
}

#[test]
fn a_reset_from_schema_33_recreates_the_automation_tables() {
    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    schema_33_with_routines(&database);

    cutover(&database).expect("reset schema 33");
    let connection = open_verified(&database).expect("open reset catalog");
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE '%routine%'"
        ),
        0
    );
    connection
        .execute_batch(
            "INSERT INTO host_agents(agent_id, name, created_at_ms, created_via,
                preset_id, operational_json, creator_kind, creator_component)
             VALUES ('00000000-0000-0000-0000-000000000002', 'Fresh', 1,
                'provisioning', NULL, '{}', 'system', 'migration-test');
             INSERT INTO host_agent_builtin_plugins
             VALUES ('00000000-0000-0000-0000-000000000002', 'renoa.automations', 0);",
        )
        .expect("a reset catalog accepts the automations plugin id");
}

/// Builds a schema 34 catalog holding one automation with a pending run and a
/// finished one, whose runs still record a private Host session.
fn schema_34_with_runs(database: &std::path::Path) {
    initialize(database).expect("initialize current catalog");
    let connection = open_verified(database).expect("open current catalog");
    restore_schema_34_automations(&connection);
    connection
        .execute_batch(
            "INSERT INTO host_agents(agent_id, name, created_at_ms, created_via,
                preset_id, operational_json, creator_kind, creator_component)
             VALUES ('00000000-0000-0000-0000-000000000001', 'Scheduler', 1,
                'provisioning', NULL, '{}', 'system', 'migration-test');
             INSERT INTO host_automations VALUES ('00000000-0000-0000-0000-00000000000a',
                '00000000-0000-0000-0000-000000000001', 'Morning', 'Summarize.',
                '{\"interval\":{\"hours\":24}}', 1, 2, 100);
             INSERT INTO host_automation_runs(id, automation_id, agent_id, session_id,
                due_ms, admitted_at_ms, prompt, output)
             VALUES ('00000000-0000-0000-0000-00000000000b',
                '00000000-0000-0000-0000-00000000000a',
                '00000000-0000-0000-0000-000000000001',
                '00000000-0000-0000-0000-00000000000e', 100, 101, 'Summarize.', 'Done.'),
                ('00000000-0000-0000-0000-00000000000c',
                '00000000-0000-0000-0000-00000000000a',
                '00000000-0000-0000-0000-000000000001',
                '00000000-0000-0000-0000-00000000000e', 200, 201, 'Summarize.', NULL);
             UPDATE host_metadata SET schema_version = 34 WHERE singleton = 1;
             PRAGMA user_version = 34;",
        )
        .expect("seed schema 34 automation rows");
}

#[test]
fn schema_34_runs_drop_their_private_session_and_automations_gain_an_origin() {
    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    schema_34_with_runs(&database);

    initialize(&database).expect("upgrade schema 34 in place");
    initialize(&database).expect("reopening the upgraded catalog is stable");
    let connection = open_verified(&database).expect("open upgraded catalog");
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM pragma_table_info('host_automation_runs')
             WHERE name = 'session_id'"
        ),
        0,
        "a run no longer names a private session"
    );
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM host_automations
             WHERE id = '00000000-0000-0000-0000-00000000000a' AND origin_session_id IS NULL"
        ),
        1,
        "an automation from before schema 35 has no recorded origin"
    );
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM host_automation_runs WHERE output IS NULL"
        ),
        1,
        "the admitted run is still pending"
    );
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM host_automation_runs WHERE output = 'Done.'"
        ),
        1,
        "the finished run keeps its result"
    );
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'host_automation_pending'"
        ),
        1
    );
}

#[test]
fn schema_35_gains_a_record_of_failing_registry_synchronization() {
    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    initialize(&database).expect("initialize current catalog");
    let connection = open_verified(&database).expect("open current catalog");
    restore_schema_35(&connection);
    connection
        .execute_batch(
            "UPDATE host_metadata SET schema_version = 35 WHERE singleton = 1;
             PRAGMA user_version = 35;",
        )
        .expect("mark the catalog as schema 35");
    drop(connection);

    initialize(&database).expect("upgrade schema 35 in place");
    initialize(&database).expect("reopening the upgraded catalog is stable");
    let connection = open_verified(&database).expect("open upgraded catalog");
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM shared_plugin_registry_sync"
        ),
        0,
        "an upgraded Host records no failure until a synchronization fails"
    );
}

#[test]
fn schema_36_runs_gain_a_status_derived_from_their_recorded_result() {
    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    initialize(&database).expect("initialize current catalog");
    let connection = open_verified(&database).expect("open current catalog");
    restore_schema_36(&connection);
    connection
        .execute_batch(
            "INSERT INTO host_agents(agent_id, name, created_at_ms, created_via,
                preset_id, operational_json, creator_kind, creator_component)
             VALUES ('00000000-0000-0000-0000-000000000001', 'Scheduler', 1,
                'provisioning', NULL, '{}', 'system', 'migration-test');
             INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json,
                enabled, revision, next_due_ms)
             VALUES ('00000000-0000-0000-0000-00000000000a',
                '00000000-0000-0000-0000-000000000001', 'Morning', 'Summarize.',
                '{\"kind\":\"once\",\"at\":\"1970-01-01T00:00:00Z\"}', 1, 2, 100);
             INSERT INTO host_automation_runs(id, automation_id, agent_id, due_ms,
                admitted_at_ms, prompt, output)
             VALUES
                ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-00000000000a',
                 '00000000-0000-0000-0000-000000000001', 1, 1, 'Summarize.', 'Done.'),
                ('00000000-0000-0000-0000-0000000000b2', '00000000-0000-0000-0000-00000000000a',
                 '00000000-0000-0000-0000-000000000001', 2, 2, 'Summarize.',
                 'Scheduled run failed: model unavailable'),
                ('00000000-0000-0000-0000-0000000000b3', '00000000-0000-0000-0000-00000000000a',
                 '00000000-0000-0000-0000-000000000001', 3, 3, 'Summarize.',
                 'Scheduled run stopped. If account setup is needed, resolve it interactively.'),
                ('00000000-0000-0000-0000-0000000000b4', '00000000-0000-0000-0000-00000000000a',
                 '00000000-0000-0000-0000-000000000001', 4, 4, 'Summarize.',
                 'Scheduled run could not be sent: node offline'),
                ('00000000-0000-0000-0000-0000000000b5', '00000000-0000-0000-0000-00000000000a',
                 '00000000-0000-0000-0000-000000000001', 5, 5, 'Summarize.',
                 'Scheduled run needs input. Continue with the agent to resolve it.'),
                ('00000000-0000-0000-0000-0000000000b6', '00000000-0000-0000-0000-00000000000a',
                 '00000000-0000-0000-0000-000000000001', 6, 6, 'Summarize.', NULL);
             UPDATE host_metadata SET schema_version = 36 WHERE singleton = 1;
             PRAGMA user_version = 36;",
        )
        .expect("seed schema 36 runs");
    drop(connection);

    initialize(&database).expect("upgrade schema 36 in place");
    initialize(&database).expect("reopening the upgraded catalog is stable");
    let connection = open_verified(&database).expect("open upgraded catalog");
    let mut statement = connection
        .prepare("SELECT status FROM host_automation_runs ORDER BY due_ms")
        .expect("prepare");
    let statuses = statement
        .query_map([], |row| row.get::<_, Option<String>>(0))
        .expect("query")
        .map(|row| row.expect("row"))
        .collect::<Vec<_>>();
    assert_eq!(
        statuses,
        [
            Some("succeeded"),
            Some("failed"),
            Some("failed"),
            Some("failed"),
            Some("failed"),
            None
        ]
        .map(|status| status.map(str::to_owned)),
        "a finished run's status comes from its text; an unfinished run has none"
    );
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM host_automation_runs
             WHERE failed_tool_calls IS NOT NULL OR finished_at_ms IS NOT NULL"
        ),
        0,
        "what an earlier scheduler did not record stays unknown"
    );
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM host_automation_scheduler"
        ),
        0
    );
}

/// A catalog in the schema 37 shape holding one automation with `schedule`
/// and one unfinished run.
fn schema_37_with(database: &std::path::Path, schedule: &str) {
    initialize(database).expect("initialize current catalog");
    let connection = open_verified(database).expect("open current catalog");
    restore_schema_37(&connection);
    connection
        .execute_batch(&format!(
            "INSERT INTO host_agents(agent_id, name, created_at_ms, created_via,
                preset_id, operational_json, creator_kind, creator_component)
             VALUES ('00000000-0000-0000-0000-000000000001', 'Scheduler', 1,
                'provisioning', NULL, '{{}}', 'system', 'migration-test');
             INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json,
                enabled, revision, next_due_ms)
             VALUES ('00000000-0000-0000-0000-00000000000a',
                '00000000-0000-0000-0000-000000000001', 'Morning', 'Summarize.',
                '{schedule}', 1, 1, 100);
             INSERT INTO host_automation_runs(id, automation_id, agent_id, due_ms,
                admitted_at_ms, prompt)
             VALUES ('00000000-0000-0000-0000-0000000000b1',
                '00000000-0000-0000-0000-00000000000a',
                '00000000-0000-0000-0000-000000000001', 1, 1, 'Summarize.');
             UPDATE host_metadata SET schema_version = 37 WHERE singleton = 1;
             PRAGMA user_version = 37;"
        ))
        .expect("seed schema 37");
}

#[test]
fn schema_37_runs_keep_the_task_they_were_sent() {
    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    schema_37_with(
        &database,
        r#"{"kind":"cron","expression":"0 9 * * *","timezone":"Asia/Kolkata"}"#,
    );

    initialize(&database).expect("upgrade schema 37 in place");
    initialize(&database).expect("reopening the upgraded catalog is stable");
    let connection = open_verified(&database).expect("open upgraded catalog");
    assert_eq!(
        connection
            .query_row("SELECT submission FROM host_automation_runs", [], |row| {
                row.get::<_, String>(0)
            })
            .expect("run"),
        "Summarize.",
        "a run admitted before schema 38 was sent its standing task alone"
    );
}

#[test]
fn schema_37_daily_and_interval_schedules_are_refused_without_residue() {
    for schedule in [
        r#"{"kind":"daily","hour":9,"minute":0,"timezone":"Asia/Kolkata"}"#,
        r#"{"kind":"interval","hours":6}"#,
    ] {
        let directory = tempfile::tempdir().expect("temporary Host catalog");
        let database = directory.path().join("host.sqlite3");
        schema_37_with(&database, schedule);

        let error = initialize(&database).expect_err("a legacy schedule has no cron form");
        assert!(
            error.to_string().contains(
                "1 stored automations or automation receipts use daily or interval schedules"
            ),
            "{error}"
        );
        let connection = rusqlite::Connection::open(&database).expect("open refused catalog");
        assert_eq!(
            connection
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .expect("version"),
            37
        );
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM pragma_table_info('host_automation_runs') WHERE name = 'prompt'"
            ),
            1,
            "the refused upgrade changed nothing"
        );
    }

    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    schema_37_with(&database, r#"{"kind":"once","at":"1970-01-01T00:00:00Z"}"#);
    rusqlite::Connection::open(&database)
        .expect("open catalog")
        .execute(
            "INSERT INTO host_automation_mutations VALUES ('00000000-0000-0000-0000-00000000000c',
                '00000000-0000-0000-0000-000000000001', '{}', ?1)",
            [r#"{"spec":{"schedule":{"kind":"interval","hours":6}}}"#],
        )
        .expect("seed a legacy receipt");
    assert!(
        initialize(&database).is_err(),
        "a receipt that replays a legacy schedule is refused too"
    );
}

#[test]
fn schema_38_indexes_run_history_and_purges_automations_deleted_earlier() {
    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    initialize(&database).expect("initialize current catalog");
    let connection = open_verified(&database).expect("open current catalog");
    restore_schema_38(&connection);
    connection
        .execute_batch(
            r#"INSERT INTO host_agents(agent_id, name, created_at_ms, created_via,
                preset_id, operational_json, creator_kind, creator_component)
             VALUES ('00000000-0000-0000-0000-000000000001', 'Scheduler', 1,
                'provisioning', NULL, '{}', 'system', 'migration-test');
             INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json,
                enabled, revision, next_due_ms)
             VALUES ('00000000-0000-0000-0000-00000000000a',
                '00000000-0000-0000-0000-000000000001', 'Private digest', 'Read my notes.',
                '{"kind":"once","at":"1970-01-01T00:00:00Z"}', 0, 2, 100);
             INSERT INTO host_automation_deletions VALUES ('00000000-0000-0000-0000-00000000000a');
             INSERT INTO host_automation_runs(id, automation_id, agent_id, due_ms,
                admitted_at_ms, submission, output, status)
             VALUES ('00000000-0000-0000-0000-0000000000b1',
                '00000000-0000-0000-0000-00000000000a',
                '00000000-0000-0000-0000-000000000001', 1, 1, 'Read my notes.',
                'The notes say hello.', 'succeeded');
             INSERT INTO host_automation_mutations VALUES ('00000000-0000-0000-0000-00000000000c',
                '00000000-0000-0000-0000-000000000001', '{"action":"create","spec":{"prompt":"Read my notes."}}',
                '{"id":"00000000-0000-0000-0000-00000000000a","spec":{"name":"Private digest","prompt":"Read my notes."}}');
             UPDATE host_metadata SET schema_version = 38 WHERE singleton = 1;
             PRAGMA user_version = 38;"#,
        )
        .expect("seed schema 38");
    drop(connection);

    initialize(&database).expect("upgrade schema 38 in place");
    initialize(&database).expect("reopening the upgraded catalog is stable");
    let connection = open_verified(&database).expect("open upgraded catalog");
    assert_eq!(
        count(&connection, "SELECT COUNT(*) FROM host_automation_runs"),
        0
    );
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index'
             AND name IN ('host_automation_runs_by_automation', 'host_automation_runs_by_agent')"
        ),
        2
    );
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM host_automation_conversation_deletions"
        ),
        1,
        "the purged automation's conversation is left to delete"
    );
    for text in ["Private digest", "Read my notes."] {
        assert_eq!(
            count(
                &connection,
                &format!(
                    "SELECT (SELECT COUNT(*) FROM host_automations WHERE name = '{text}' OR prompt = '{text}')
                          + (SELECT COUNT(*) FROM host_automation_mutations
                             WHERE instr(request_json, '{text}') OR instr(result_json, '{text}'))"
                )
            ),
            0,
            "{text} is gone"
        );
    }
}

#[test]
fn schema_39_records_the_conversations_of_automations_it_already_purged() {
    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    initialize(&database).expect("initialize current catalog");
    let connection = open_verified(&database).expect("open current catalog");
    restore_schema_39(&connection);
    connection
        .execute_batch(
            r#"INSERT INTO host_agents(agent_id, name, created_at_ms, created_via,
                preset_id, operational_json, creator_kind, creator_component)
             VALUES ('00000000-0000-0000-0000-000000000001', 'Scheduler', 1,
                'provisioning', NULL, '{}', 'system', 'migration-test');
             INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json,
                enabled, revision, next_due_ms)
             VALUES ('00000000-0000-0000-0000-00000000000a',
                '00000000-0000-0000-0000-000000000001', '', '',
                '{"kind":"once","at":"1970-01-01T00:00:00Z"}', 0, 2, 100),
                ('00000000-0000-0000-0000-00000000000b',
                '00000000-0000-0000-0000-000000000001', 'Live', 'Keep going.',
                '{"kind":"once","at":"1970-01-01T00:00:00Z"}', 1, 1, 100);
             INSERT INTO host_automation_deletions VALUES ('00000000-0000-0000-0000-00000000000a');
             UPDATE host_metadata SET schema_version = 39 WHERE singleton = 1;
             PRAGMA user_version = 39;"#,
        )
        .expect("seed schema 39");
    drop(connection);

    initialize(&database).expect("upgrade schema 39 in place");
    initialize(&database).expect("reopening the upgraded catalog is stable");
    let connection = open_verified(&database).expect("open upgraded catalog");
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM host_automation_conversation_deletions
             WHERE automation_id = '00000000-0000-0000-0000-00000000000a'"
        ),
        1
    );
    assert_eq!(
        count(
            &connection,
            "SELECT COUNT(*) FROM host_automation_conversation_deletions"
        ),
        1,
        "a live automation keeps its conversation"
    );
}

#[test]
fn only_a_busy_or_locked_catalog_is_busy() {
    use crate::{LocalHostError, host::automations::AutomationError};

    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    initialize(&database).expect("initialize current catalog");
    let holder = open_verified(&database).expect("open the holder");
    let waiting = open_verified(&database).expect("open the waiter");
    holder
        .execute_batch("BEGIN EXCLUSIVE")
        .expect("hold the catalog");
    waiting
        .busy_timeout(std::time::Duration::ZERO)
        .expect("no busy wait");
    let busy = || {
        waiting
            .execute_batch("BEGIN IMMEDIATE")
            .expect_err("the catalog is held")
    };
    let wrapped = [
        LocalHostError::HostCatalog(HostCatalogError::Database(busy())),
        LocalHostError::Automation(AutomationError::Database(busy())),
        LocalHostError::Automation(AutomationError::Catalog(HostCatalogError::Database(busy()))),
        // How the schedule's read of a plugin's trigger fails.
        LocalHostError::from(crate::PluginError::Database(busy())),
    ];
    for error in &wrapped {
        assert!(error.catalog_busy(), "{error:?}");
    }
    let missing = waiting
        .execute_batch("SELECT * FROM no_such_table")
        .expect_err("no such table");
    assert!(!LocalHostError::HostCatalog(HostCatalogError::Database(missing)).catalog_busy());
}

/// A reset from schema 47 reaches the current feed: an item takes an urgency,
/// an ask's choices and the time its wake was sent, and every compiled plugin
/// can be stored.
#[test]
fn a_reset_from_schema_47_gives_the_feed_its_urgency_and_admits_every_plugin() {
    let directory = tempfile::tempdir().expect("temporary Host catalog");
    let database = directory.path().join("host.sqlite3");
    initialize(&database).expect("initialize current catalog");
    let connection = open_verified(&database).expect("open current catalog");
    super::restore_schema_47(&connection);
    connection
        .execute_batch(
            "UPDATE host_metadata SET schema_version = 47 WHERE singleton = 1;
             PRAGMA user_version = 47;",
        )
        .expect("store schema 47");
    drop(connection);

    cutover(&database).expect("reset schema 47");
    let connection = open_verified(&database).expect("open reset catalog");
    connection
        .execute_batch(
            "INSERT INTO host_agents(agent_id, name, created_at_ms, created_via,
                preset_id, operational_json, creator_kind, creator_component)
             VALUES ('00000000-0000-0000-0000-000000000002', 'Fresh', 1,
                'provisioning', NULL, '{}', 'system', 'migration-test');
             INSERT INTO host_feed_items(id, kind, agent_id, title, body, action, subject_id,
                urgency, choices, created_at_ms, wake_sent_at_ms)
             VALUES ('00000000-0000-0000-0000-0000000000f1', 'ask',
                '00000000-0000-0000-0000-000000000002', 'Needs your answer', 'Book it?',
                'reply', 'session', 'now', '[\"Yes\",\"No\"]', 1, 2);",
        )
        .expect("a reset feed takes an urgency and choices");
    for plugin in crate::plugins::host::HostPluginId::ALL {
        connection
            .execute(
                "INSERT INTO host_agent_builtin_plugins
                 VALUES ('00000000-0000-0000-0000-000000000002', ?1, 0)",
                [plugin.id()],
            )
            .unwrap_or_else(|error| panic!("{} is stored: {error}", plugin.id()));
    }
}

#[test]
fn schema_56_upgrades_in_place_preserving_http_plugins_and_enabling_stdio() {
    use crate::plugins::manager::integration_id;

    const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const AGENT: &str = "00000000-0000-0000-0000-000000000001";

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("host.sqlite3");
    initialize(&path).expect("initialize current catalog");
    crate::test_agents::insert_agent(&path, AGENT);
    let integration = integration_id(DIGEST, "main");
    let connection = rusqlite::Connection::open(&path).expect("open catalog");
    connection
        .execute_batch("PRAGMA foreign_keys = ON;")
        .unwrap();
    connection
        .execute(
            "INSERT INTO installed_plugins(plugin_digest, name) VALUES (?1, 'fixture')",
            [DIGEST],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO plugin_mcp_servers(plugin_digest, server_id, integration_id, transport, endpoint, request_headers_json)
             VALUES (?1, 'main', ?2, 'streamable_http', 'https://service.example/mcp', '{}')",
            rusqlite::params![DIGEST, integration],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO mcp_integrations(integration_id, kind, endpoint, request_headers_json)
             VALUES (?1, 'direct_streamable_http', 'https://service.example/mcp', '{}')",
            [&integration],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO mcp_connections(connection_id, integration_id, auth_kind)
             VALUES ('account', ?1, 'none')",
            [&integration],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO host_agent_mcp_connections(agent_id, connection_id) VALUES (?1, 'account')",
            [AGENT],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO host_plugin_admissions(package_digest) VALUES (?1)",
            [DIGEST],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO host_agent_plugins(agent_id, plugin_id, package_digest, enabled)
             VALUES (?1, ?2, ?2, 1)",
            rusqlite::params![AGENT, DIGEST],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO host_agent_plugin_revisions(agent_id, plugin_id, package_digest)
             VALUES (?1, ?2, ?2)",
            rusqlite::params![AGENT, DIGEST],
        )
        .unwrap();
    super::restore_schema_56(&connection);
    connection
        .execute_batch(
            "UPDATE host_metadata SET schema_version = 56 WHERE singleton = 1;
             PRAGMA user_version = 56;",
        )
        .unwrap();
    drop(connection);

    initialize(&path).expect("upgrade schema 56 to 57");
    let upgraded = open_verified(&path).expect("open verified schema 57");
    let enabled: Vec<String> = upgraded
        .prepare("SELECT connection_id FROM host_agent_enabled_mcp_connections WHERE agent_id = ?1")
        .unwrap()
        .query_map([AGENT], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(enabled, vec!["account"]);
    assert_stdio_check_constraints(&upgraded, DIGEST);
}

fn assert_stdio_check_constraints(upgraded: &rusqlite::Connection, digest: &str) {
    const STDIO_ENDPOINT: &str =
        "stdio:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    for (sql, reason) in [
        (
            "INSERT INTO mcp_integrations(integration_id, kind, endpoint, request_headers_json, stdio_config_json)
             VALUES ('bad-null', 'direct_stdio', 'stdio:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', '{}', NULL)",
            "direct_stdio must require stdio_config_json",
        ),
        (
            "INSERT INTO mcp_integrations(integration_id, kind, endpoint, request_headers_json, stdio_config_json)
             VALUES ('bad-short', 'direct_stdio', 'stdio:abc', '{}', '{\"command\":\"browse\"}')",
            "direct_stdio must require a 70-char stdio:<sha256> endpoint",
        ),
        (
            "INSERT INTO mcp_integrations(integration_id, kind, endpoint, request_headers_json, stdio_config_json)
             VALUES ('bad-headers', 'direct_stdio', 'stdio:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', '{\"x-a\":\"1\"}', '{\"command\":\"browse\"}')",
            "direct_stdio must require empty request_headers_json",
        ),
        (
            "INSERT INTO plugin_mcp_servers(plugin_digest, server_id, integration_id, transport, endpoint, request_headers_json, stdio_config_json)
             VALUES ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'bad-null', 'int-null', 'stdio', 'stdio:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', '{}', NULL)",
            "plugin_mcp_servers stdio must require stdio_config_json",
        ),
        (
            "INSERT INTO plugin_mcp_servers(plugin_digest, server_id, integration_id, transport, endpoint, request_headers_json, stdio_config_json)
             VALUES ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'bad-short', 'int-short', 'stdio', 'stdio:abc', '{}', '{\"command\":\"browse\"}')",
            "plugin_mcp_servers stdio must require a 70-char stdio:<sha256> endpoint",
        ),
        (
            "INSERT INTO plugin_mcp_servers(plugin_digest, server_id, integration_id, transport, endpoint, request_headers_json, stdio_config_json)
             VALUES ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'bad-headers', 'int-headers', 'stdio', 'stdio:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', '{\"x-a\":\"1\"}', '{\"command\":\"browse\"}')",
            "plugin_mcp_servers stdio must require empty request_headers_json",
        ),
    ] {
        assert!(upgraded.execute(sql, []).is_err(), "{reason}");
    }
    upgraded
        .execute(
            "INSERT INTO mcp_integrations(integration_id, kind, endpoint, request_headers_json, stdio_config_json)
             VALUES ('ok-stdio', 'direct_stdio', ?1, '{}', '{\"command\":\"browse\"}')",
            [STDIO_ENDPOINT],
        )
        .expect("valid direct_stdio row");
    upgraded
        .execute(
            "INSERT INTO plugin_mcp_servers(plugin_digest, server_id, integration_id, transport, endpoint, request_headers_json, stdio_config_json)
             VALUES (?1, 'browse', 'int-browse', 'stdio', ?2, '{}', '{\"command\":\"browse\"}')",
            rusqlite::params![digest, STDIO_ENDPOINT],
        )
        .expect("valid plugin_mcp_servers stdio row");
}

#[test]
fn schema_57_upgrades_to_58_with_library_table() {
    use crate::plugins::manager::integration_id;
    const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const STDIO_ENDPOINT: &str =
        "stdio:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("host.sqlite3");
    initialize(&path).expect("initialize current catalog");
    {
        let connection = open_verified(&path).expect("open current catalog");
        crate::library::restore_schema_57(&connection);
        connection
            .execute_batch(
                "UPDATE host_metadata SET schema_version = 57 WHERE singleton = 1;
                 PRAGMA user_version = 57;",
            )
            .expect("set schema 57");
    }
    initialize(&path).expect("upgrade schema 57 to 58");
    let upgraded = open_verified(&path).expect("open verified schema 58");
    let count: i64 = upgraded
        .query_row("SELECT COUNT(*) FROM host_library_items", [], |r| r.get(0))
        .expect("query host_library_items");
    assert_eq!(count, 0);
    // Schema 58 enforces that a board cannot be both pinned and archived.
    assert!(
        upgraded
            .execute(
                "INSERT INTO host_library_items(slug, board_id, title, kind, pinned, archived, blocks_json, updated_by, created_at_ms, updated_at_ms)
                 VALUES ('bad', '00000000-0000-0000-0000-000000000001', 'Bad', 'living', 1, 1, '[]', 'owner', 1, 1)",
                [],
            )
            .is_err(),
        "archived + pinned row must be rejected by CHECK constraint"
    );

    // Schema 57 cutover preserves existing stdio MCP integrations and creates
    // both `host_library_items` and `host_library_operations`.
    let pkg_integration = integration_id(DIGEST, "browse");
    let cutover_path = dir.path().join("cutover.sqlite3");
    initialize(&cutover_path).expect("initialize cutover fixture");
    {
        let connection = open_verified(&cutover_path).expect("open cutover fixture");
        connection
            .execute(
                "INSERT INTO installed_plugins(plugin_digest, name) VALUES (?1, 'fixture')",
                [DIGEST],
            )
            .expect("seed installed plugin");
        connection
            .execute(
                "INSERT INTO mcp_integrations(integration_id, kind, endpoint, request_headers_json, stdio_config_json)
                 VALUES ('direct-stdio', 'direct_stdio', ?1, '{}', '{\"command\":\"browse\"}')",
                [STDIO_ENDPOINT],
            )
            .expect("seed direct_stdio integration");
        connection
            .execute(
                "INSERT INTO plugin_mcp_servers(plugin_digest, server_id, integration_id, transport, endpoint, request_headers_json, stdio_config_json)
                 VALUES (?1, 'browse', ?2, 'stdio', ?3, '{}', '{\"command\":\"browse\"}')",
                rusqlite::params![DIGEST, &pkg_integration, STDIO_ENDPOINT],
            )
            .expect("seed plugin stdio server");
        crate::library::restore_schema_57(&connection);
        connection
            .execute_batch(
                "UPDATE host_metadata SET schema_version = 57 WHERE singleton = 1;
                 PRAGMA user_version = 57;",
            )
            .expect("set cutover schema 57");
    }
    super::cutover(&cutover_path).expect("cutover schema 57 to 58 with stdio integrations");
    let cut = open_verified(&cutover_path).expect("open cutover schema 58");
    let cut_count: i64 = cut
        .query_row("SELECT COUNT(*) FROM host_library_items", [], |r| r.get(0))
        .expect("query cutover host_library_items");
    assert_eq!(cut_count, 0);
    let op_count: i64 = cut
        .query_row("SELECT COUNT(*) FROM host_library_operations", [], |r| {
            r.get(0)
        })
        .expect("query cutover host_library_operations");
    assert_eq!(op_count, 0);
    let direct_cfg: String = cut
        .query_row(
            "SELECT stdio_config_json FROM mcp_integrations WHERE integration_id = 'direct-stdio'",
            [],
            |r| r.get(0),
        )
        .expect("direct_stdio survives cutover");
    assert_eq!(direct_cfg, r#"{"command":"browse"}"#);
    let pkg_cfg: String = cut
        .query_row(
            "SELECT stdio_config_json FROM plugin_mcp_servers WHERE integration_id = ?1",
            [&pkg_integration],
            |r| r.get(0),
        )
        .expect("plugin stdio server survives cutover");
    assert_eq!(pkg_cfg, r#"{"command":"browse"}"#);
}

#[test]
fn schema_58_upgrades_and_cuts_over_to_schema_59_preserving_mcp_tools_and_enforcing_check_constraints()
 {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("host.sqlite3");
    initialize(&path).expect("initialize schema 59");
    {
        let connection = open_verified(&path).expect("open schema 59");
        // Seed one mcp_catalog + mcp_tools row before downgrading to schema 58.
        connection
            .execute_batch(
                "INSERT INTO mcp_integrations(integration_id, kind, endpoint, request_headers_json)
                 VALUES ('int-1', 'direct_streamable_http', 'https://example.com/mcp', '{}');
                 INSERT INTO mcp_connections(connection_id, integration_id, auth_kind)
                 VALUES ('conn-1', 'int-1', 'none');
                 INSERT INTO mcp_catalogs(connection_id, endpoint, request_headers_json, protocol_version, adapter_revision, catalog_digest)
                 VALUES ('conn-1', 'https://example.com/mcp', '{}', '2026-07-28', 'mcp-client-node-v0.11.0', '0000000000000000000000000000000000000000000000000000000000000000');
                 INSERT INTO mcp_tools(connection_id, name, description, input_schema_json, model_input_schema_json)
                 VALUES ('conn-1', 'search', 'Search', '{}', '{}');",
            )
            .expect("seed mcp_tools");
        super::restore_schema_58(&connection);
        connection
            .execute_batch(
                "UPDATE host_metadata SET schema_version = 58 WHERE singleton = 1;
                 PRAGMA user_version = 58;",
            )
            .expect("set schema 58");
    }
    initialize(&path).expect("upgrade schema 58 to 59");
    let upgraded = open_verified(&path).expect("open verified schema 59");
    let read_only: i64 = upgraded
        .query_row(
            "SELECT read_only FROM mcp_tools WHERE connection_id = 'conn-1' AND name = 'search'",
            [],
            |r| r.get(0),
        )
        .expect("existing mcp_tools row gets default read_only = 0");
    assert_eq!(read_only, 0);
    let check_count: i64 = upgraded
        .query_row("SELECT COUNT(*) FROM host_automation_checks", [], |r| {
            r.get(0)
        })
        .expect("query host_automation_checks");
    assert_eq!(check_count, 0);
    // Schema 59 enforces non-empty script and object state_json.
    crate::test_agents::insert_agent(&path, "00000000-0000-0000-0000-000000000001");
    upgraded
        .execute(
            "INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json, enabled, revision, next_due_ms)
             VALUES ('00000000-0000-0000-0000-000000000002', '00000000-0000-0000-0000-000000000001', 'Watch', 'p', '{\"kind\":\"cron\",\"expression\":\"* * * * *\",\"timezone\":\"UTC\"}', 1, 1, 100)",
            [],
        )
        .expect("seed automation");
    assert!(
        upgraded
            .execute(
                "INSERT INTO host_automation_checks(automation_id, script, disarm_on_trigger, state_json)
                 VALUES ('00000000-0000-0000-0000-000000000002', '', 0, '{}')",
                [],
            )
            .is_err(),
        "empty script must be rejected by CHECK constraint"
    );
    assert!(
        upgraded
            .execute(
                "INSERT INTO host_automation_checks(automation_id, script, disarm_on_trigger, state_json)
                 VALUES ('00000000-0000-0000-0000-000000000002', 'False', 0, '[]')",
                [],
            )
            .is_err(),
        "non-object state_json must be rejected by CHECK constraint"
    );

    // Schema 58 cutover also succeeds cleanly.
    let cutover_path = dir.path().join("cutover58.sqlite3");
    initialize(&cutover_path).expect("init cutover");
    {
        let connection = open_verified(&cutover_path).expect("open cutover");
        super::restore_schema_58(&connection);
        connection
            .execute_batch(
                "UPDATE host_metadata SET schema_version = 58 WHERE singleton = 1;
                 PRAGMA user_version = 58;",
            )
            .expect("set cutover schema 58");
    }
    super::cutover(&cutover_path).expect("cutover schema 58 to 59");
    let cut = open_verified(&cutover_path).expect("open verified cutover");
    let cut_checks: i64 = cut
        .query_row("SELECT COUNT(*) FROM host_automation_checks", [], |r| {
            r.get(0)
        })
        .expect("cutover host_automation_checks");
    assert_eq!(cut_checks, 0);
}

#[test]
#[allow(clippy::too_many_lines)]
fn schema_59_upgrades_and_cuts_over_to_schema_60_admitting_upstox_plugin() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("host.sqlite3");
    initialize(&path).expect("initialize schema 60");
    let agent = "00000000-0000-0000-0000-000000000060";
    let auto_id = "00000000-0000-0000-0000-000000000061";
    let upstox_auto_id = "00000000-0000-0000-0000-000000000062";
    crate::test_agents::insert_agent(&path, agent);
    {
        let connection = open_verified(&path).expect("open schema 60");
        connection
            .execute_batch(&format!(
                "INSERT INTO host_agent_builtin_plugins(agent_id, plugin_id, enabled)
                 VALUES ('{agent}', 'renoa.git', 0);
                 INSERT INTO host_agent_plugin_settings(agent_id, plugin_id, settings_json)
                 VALUES ('{agent}', 'renoa.time', '{{\"timezone\":\"Asia/Kolkata\"}}');
                 INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json, enabled, revision, next_due_ms)
                 VALUES ('{auto_id}', '{agent}', 'Reminder', 'p', '{{\"kind\":\"once\",\"at_ms\":1000}}', 1, 1, 1000);
                 INSERT INTO host_plugin_triggers(automation_id, plugin_id)
                 VALUES ('{auto_id}', 'renoa.memory');
                 INSERT INTO host_memory_reminders(automation_id, principal_id, item_id, due, attempt)
                 VALUES ('{auto_id}', 'owner', 'rem-1', '2026-12-15T09:15:00', 0);"
            ))
            .expect("seed existing plugin rows");
        super::restore_schema_59(&connection);
        connection
            .execute_batch(
                "UPDATE host_metadata SET schema_version = 59 WHERE singleton = 1;
                 PRAGMA user_version = 59;",
            )
            .expect("set schema 59");
        // Verify FK enforcement was restored by restore_schema_59.
        let fk_on: i64 = connection
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .expect("pragma foreign_keys");
        assert_eq!(fk_on, 1);
        // Schema 59 rejects renoa.upstox before upgrade.
        assert!(
            connection
                .execute(
                    "INSERT INTO host_agent_builtin_plugins(agent_id, plugin_id, enabled)
                     VALUES (?1, 'renoa.upstox', 0)",
                    [agent],
                )
                .is_err()
        );
    }
    initialize(&path).expect("upgrade schema 59 to 60");
    let upgraded = open_verified(&path).expect("open verified schema 60");
    let git_enabled: i64 = upgraded
        .query_row(
            "SELECT enabled FROM host_agent_builtin_plugins WHERE agent_id = ?1 AND plugin_id = 'renoa.git'",
            [agent],
            |r| r.get(0),
        )
        .expect("existing activation preserved");
    assert_eq!(git_enabled, 0);
    let time_settings: String = upgraded
        .query_row(
            "SELECT settings_json FROM host_agent_plugin_settings WHERE agent_id = ?1 AND plugin_id = 'renoa.time'",
            [agent],
            |r| r.get(0),
        )
        .expect("existing plugin settings preserved");
    assert_eq!(time_settings, "{\"timezone\":\"Asia/Kolkata\"}");
    let rem_item: String = upgraded
        .query_row(
            "SELECT item_id FROM host_memory_reminders WHERE automation_id = ?1",
            [auto_id],
            |r| r.get(0),
        )
        .expect("existing memory reminder preserved across trigger rebuild");
    assert_eq!(rem_item, "rem-1");
    upgraded
        .execute(
            "INSERT INTO host_agent_builtin_plugins(agent_id, plugin_id, enabled)
             VALUES (?1, 'renoa.upstox', 1)",
            [agent],
        )
        .expect("schema 60 admits renoa.upstox activation");
    upgraded
        .execute(
            "INSERT INTO host_agent_plugin_settings(agent_id, plugin_id, settings_json)
             VALUES (?1, 'renoa.upstox', '{}')",
            [agent],
        )
        .expect("schema 60 admits renoa.upstox settings");
    upgraded
        .execute_batch(&format!(
            "INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json, enabled, revision, next_due_ms)
             VALUES ('{upstox_auto_id}', '{agent}', 'Upstox', 'p', '{{\"kind\":\"once\",\"at_ms\":2000}}', 1, 1, 2000);
             INSERT INTO host_plugin_triggers(automation_id, plugin_id)
             VALUES ('{upstox_auto_id}', 'renoa.upstox');"
        ))
        .expect("schema 60 admits renoa.upstox trigger");

    // Schema 59 cutover also upgrades cleanly to schema 60.
    let cutover_path = dir.path().join("cutover59.sqlite3");
    initialize(&cutover_path).expect("init cutover");
    {
        let connection = open_verified(&cutover_path).expect("open cutover");
        super::restore_schema_59(&connection);
        connection
            .execute_batch(
                "UPDATE host_metadata SET schema_version = 59 WHERE singleton = 1;
                 PRAGMA user_version = 59;",
            )
            .expect("set cutover schema 59");
    }
    super::cutover(&cutover_path).expect("cutover schema 59 to 61");
    let cut = open_verified(&cutover_path).expect("open verified cutover");
    crate::test_agents::insert_agent(&cutover_path, agent);
    cut.execute(
        "INSERT INTO host_agent_builtin_plugins(agent_id, plugin_id, enabled)
         VALUES (?1, 'renoa.upstox', 1)",
        [agent],
    )
    .expect("cutover schema 61 admits renoa.upstox");
    let check_auto_id = "00000000-0000-4000-8000-000000000059";
    cut.execute_batch(&format!(
        "INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json, enabled, revision, next_due_ms)
         VALUES ('{check_auto_id}', '{agent}', 'Cutover59', 'p', '{{\"kind\":\"cron\",\"expression\":\"* * * * *\",\"timezone\":\"UTC\"}}', 1, 1, 60000);
         INSERT INTO host_automation_checks(automation_id, script, disarm_on_trigger)
         VALUES ('{check_auto_id}', 'False', 0);"
    ))
    .expect("cutover schema 59->61 has host_automation_checks");
    let cut59_cooldown: i64 = cut
        .query_row(
            "SELECT cooldown_seconds FROM host_automation_checks WHERE automation_id = ?1",
            [check_auto_id],
            |row| row.get(0),
        )
        .expect("cutover schema 59->61 includes cooldown_seconds");
    assert_eq!(cut59_cooldown, 0);
}

#[test]
fn upgrades_schema_60_check_table_with_default_zero_cooldown() {
    let dir = tempfile::tempdir().expect("tempdir");
    let database = dir.path().join("schema60.sqlite3");
    initialize(&database).expect("init fresh");
    let agent = "00000000-0000-4000-8000-000000000060";
    let auto_id = "00000000-0000-4000-8000-000000000061";
    crate::test_agents::insert_agent(&database, agent);
    {
        let conn = open_verified(&database).expect("open verified");
        conn.execute_batch(&format!(
            "INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json, enabled, revision, next_due_ms)
             VALUES ('{auto_id}', '{agent}', 'Watch', 'p', '{{\"kind\":\"cron\",\"expression\":\"* * * * *\",\"timezone\":\"UTC\"}}', 1, 1, 60000);
             INSERT INTO host_automation_checks(automation_id, script, disarm_on_trigger)
             VALUES ('{auto_id}', 'False', 0);"
        ))
        .expect("insert checked automation");
        super::restore_schema_60(&conn);
        conn.execute_batch(
            "UPDATE host_metadata SET schema_version = 60 WHERE singleton = 1;
             PRAGMA user_version = 60;",
        )
        .expect("set schema 60");
    }

    initialize(&database).expect("upgrade schema 60 to 61");
    let upgraded = open_verified(&database).expect("open upgraded");
    let cooldown: i64 = upgraded
        .query_row(
            "SELECT cooldown_seconds FROM host_automation_checks WHERE automation_id = ?1",
            [auto_id],
            |row| row.get(0),
        )
        .expect("read migrated cooldown_seconds");
    assert_eq!(cooldown, 0);

    // Schema 60 cutover (renoa-host reset path) also upgrades cleanly to schema 61.
    let cutover_path = dir.path().join("cutover60.sqlite3");
    initialize(&cutover_path).expect("init cutover 60");
    crate::test_agents::insert_agent(&cutover_path, agent);
    {
        let conn = open_verified(&cutover_path).expect("open cutover 60");
        conn.execute_batch(&format!(
            "INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json, enabled, revision, next_due_ms)
             VALUES ('{auto_id}', '{agent}', 'Watch', 'p', '{{\"kind\":\"cron\",\"expression\":\"* * * * *\",\"timezone\":\"UTC\"}}', 1, 1, 60000);
             INSERT INTO host_automation_checks(automation_id, script, disarm_on_trigger)
             VALUES ('{auto_id}', 'False', 0);"
        ))
        .expect("insert cutover 60 row");
        super::restore_schema_60(&conn);
        conn.execute_batch(
            "UPDATE host_metadata SET schema_version = 60 WHERE singleton = 1;
             PRAGMA user_version = 60;",
        )
        .expect("set cutover schema 60");
    }
    super::cutover(&cutover_path).expect("cutover schema 60 to 61");
    let cut60 = open_verified(&cutover_path).expect("open cutover 61");
    let cut60_cooldown: i64 = cut60
        .query_row(
            "SELECT cooldown_seconds FROM host_automation_checks WHERE automation_id = ?1",
            [auto_id],
            |row| row.get(0),
        )
        .expect("read cutover 60->61 cooldown_seconds");
    assert_eq!(cut60_cooldown, 0);
}

#[test]
fn initialize_enables_wal_leaves_no_residue_on_rejected_schema_and_catches_fk_corruption() {
    let dir = tempfile::tempdir().expect("tempdir");
    let database = dir.path().join("host.sqlite3");
    initialize(&database).expect("initialize catalog");

    let mode: String = open_verified(&database)
        .expect("open verified")
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .expect("read journal_mode");
    assert!(
        mode.eq_ignore_ascii_case("wal"),
        "expected WAL mode, got {mode}"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode_bits = std::fs::metadata(&database)
            .expect("stat database")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode_bits, 0o600);
    }

    // Corrupt a foreign key while foreign_keys are disabled; startup
    // `initialize` must still catch and reject it via `verify_full`.
    {
        let raw = rusqlite::Connection::open(&database).expect("open raw");
        raw.execute_batch(
            "PRAGMA foreign_keys = OFF;
             INSERT INTO host_agent_builtin_plugins(agent_id, plugin_id, enabled)
             VALUES ('missing-agent-id', 'renoa.time', 1);",
        )
        .expect("insert orphan FK row");
    }
    let fk_err = initialize(&database).expect_err("startup initialize must reject FK corruption");
    assert!(
        matches!(fk_err, HostCatalogError::Invalid(ref msg) if msg.contains("foreign-key")),
        "unexpected FK error: {fk_err:?}"
    );

    // Steady-state `open_verified` and `open_read_only` still reject schema drift.
    let drifted = dir.path().join("drifted.sqlite3");
    initialize(&drifted).expect("init drifted");
    {
        let raw = rusqlite::Connection::open(&drifted).expect("open drifted raw");
        raw.pragma_update(None, "user_version", super::SCHEMA_VERSION + 1)
            .expect("bump user_version");
    }
    assert!(matches!(
        open_verified(&drifted),
        Err(HostCatalogError::Invalid(_))
    ));
    assert!(matches!(
        super::open_read_only(&drifted),
        Err(HostCatalogError::Invalid(_))
    ));

    // A rejected old schema must remain untouched (no journal_mode mutation residue).
    let old_path = dir.path().join("old.sqlite3");
    {
        let raw = rusqlite::Connection::open(&old_path).expect("create old db");
        raw.execute_batch(
            "PRAGMA journal_mode = DELETE;
             CREATE TABLE host_metadata (singleton INTEGER PRIMARY KEY, schema_version INTEGER NOT NULL);
             INSERT INTO host_metadata(singleton, schema_version) VALUES (1, 10);
             PRAGMA user_version = 10;",
        )
        .expect("seed old schema");
    }
    assert!(initialize(&old_path).is_err());
    let old_mode: String = rusqlite::Connection::open(&old_path)
        .expect("reopen old db")
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .expect("read old journal_mode");
    assert!(
        old_mode.eq_ignore_ascii_case("delete"),
        "rejected schema must not be mutated to WAL (got {old_mode})"
    );
}

#[test]
fn cutover_enables_wal_and_leaves_no_residue_on_rejected_schema() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cutover_ok = dir.path().join("cutover-ok.sqlite3");
    initialize(&cutover_ok).expect("init cutover-ok");
    {
        let raw = rusqlite::Connection::open(&cutover_ok).expect("open cutover-ok raw");
        raw.execute_batch("PRAGMA journal_mode = DELETE;")
            .expect("switch to delete");
    }
    cutover(&cutover_ok).expect("cutover ok");
    let cutover_mode: String = open_verified(&cutover_ok)
        .expect("open cutover-ok")
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .expect("read cutover journal_mode");
    assert!(
        cutover_mode.eq_ignore_ascii_case("wal"),
        "expected cutover to enable WAL (got {cutover_mode})"
    );

    let cutover_bad = dir.path().join("cutover-bad.sqlite3");
    {
        let raw = rusqlite::Connection::open(&cutover_bad).expect("create cutover-bad");
        raw.execute_batch("PRAGMA journal_mode = DELETE; PRAGMA user_version = 0;")
            .expect("seed bad schema");
    }
    assert!(cutover(&cutover_bad).is_err());
    let cutover_bad_mode: String = rusqlite::Connection::open(&cutover_bad)
        .expect("reopen cutover-bad")
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .expect("read cutover-bad journal_mode");
    assert!(
        cutover_bad_mode.eq_ignore_ascii_case("delete"),
        "rejected cutover must not enable WAL (got {cutover_bad_mode})"
    );
}

#[test]
fn cached_reader_detects_in_place_host_id_update_file_replacement_and_deletion() {
    let dir = tempfile::tempdir().expect("tempdir");
    let database = dir.path().join("host.sqlite3");
    initialize(&database).expect("initialize catalog");

    let reader = super::CachedReader::default();
    let initial = reader.host_id(&database).expect("first host_id");
    assert_eq!(reader.host_id(&database).expect("cached host_id"), initial);

    // Direct in-place UPDATE (as in host-replacement checks) must invalidate immediately.
    let updated = uuid::Uuid::new_v4();
    {
        let writer = open_verified(&database).expect("open writer");
        writer
            .execute(
                "UPDATE host_identity SET host_id = ?1 WHERE singleton = 1",
                [updated.to_string()],
            )
            .expect("update host_id");
    }
    assert_eq!(
        reader.host_id(&database).expect("refreshed host_id"),
        updated
    );

    // An intervening `query()` after an external commit must not leave a stale
    // `host_id` cached for the subsequent `host_id()` call.
    let third = uuid::Uuid::new_v4();
    {
        let writer = open_verified(&database).expect("open writer 2");
        writer
            .execute(
                "UPDATE host_identity SET host_id = ?1 WHERE singleton = 1",
                [third.to_string()],
            )
            .expect("update host_id 2");
    }
    let count: i64 = reader
        .query(&database, |conn| {
            conn.query_row("SELECT COUNT(*) FROM host_identity", [], |r| r.get(0))
                .map_err(HostCatalogError::from)
        })
        .expect("intervening query");
    assert_eq!(count, 1);
    assert_eq!(
        reader
            .host_id(&database)
            .expect("host_id after intervening query"),
        third
    );

    // Replacing the catalog file at the same path (new inode) must reopen and
    // observe the replacement Host identity.
    let replacement = dir.path().join("replacement.sqlite3");
    initialize(&replacement).expect("initialize replacement");
    let replacement_id: String = open_verified(&replacement)
        .expect("open replacement")
        .query_row(
            "SELECT host_id FROM host_identity WHERE singleton = 1",
            [],
            |r| r.get(0),
        )
        .expect("read replacement id");
    let replacement_uuid = uuid::Uuid::parse_str(&replacement_id).expect("parse replacement uuid");
    // Remove the old database's WAL sidecars alongside replacing the main file;
    // leaving an unrelated `-wal` beside a replaced WAL database causes SQLite
    // to replay old frames onto the new file.
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = database.as_os_str().to_os_string();
        sidecar.push(suffix);
        let _ = std::fs::remove_file(sidecar);
    }
    std::fs::rename(&replacement, &database).expect("replace catalog file");
    assert_eq!(
        reader.host_id(&database).expect("replaced host_id"),
        replacement_uuid
    );

    // Deleting the catalog file must fail closed rather than returning a cached UUID.
    std::fs::remove_file(&database).expect("remove catalog");
    assert!(reader.host_id(&database).is_err());
}

#[test]
fn cached_reader_recovers_from_panicking_or_non_autocommit_op_and_detects_schema_drift() {
    let dir = tempfile::tempdir().expect("tempdir");
    let database = dir.path().join("host.sqlite3");
    initialize(&database).expect("initialize catalog");

    let reader = super::CachedReader::default();
    let _ = reader.host_id(&database).expect("warm reader");

    // 1. A closure leaving the connection inside an open transaction must be
    // evicted instead of reused on the next call.
    reader
        .query(&database, |conn| {
            conn.execute_batch("BEGIN").map_err(HostCatalogError::from)
        })
        .expect("begin inside op");
    let autocommit_after = reader
        .query(&database, |conn| {
            Ok::<_, HostCatalogError>(conn.is_autocommit())
        })
        .expect("subsequent query after non-autocommit op");
    assert!(autocommit_after);

    // 2. A closure that starts a read transaction and panics must not poison
    // the reader into reusing a stale WAL snapshot.
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = reader.query(&database, |conn| -> Result<(), HostCatalogError> {
            let _ = conn.execute_batch("BEGIN");
            panic!("simulated query panic");
        });
    }));
    assert!(panicked.is_err());

    let updated = uuid::Uuid::new_v4();
    {
        let writer = open_verified(&database).expect("open writer");
        writer
            .execute(
                "UPDATE host_identity SET host_id = ?1 WHERE singleton = 1",
                [updated.to_string()],
            )
            .expect("update host_id after panic");
    }
    assert_eq!(
        reader.host_id(&database).expect("host_id after panic"),
        updated
    );

    // 3. Schema drift committed by another connection must be rejected via
    // `PRAGMA data_version` on the very next cached `query()`.
    {
        let raw = rusqlite::Connection::open(&database).expect("open raw");
        raw.pragma_update(None, "user_version", super::SCHEMA_VERSION + 1)
            .expect("bump user_version");
    }
    let drift_err = reader.query(&database, |conn| {
        conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
            .map_err(HostCatalogError::from)
    });
    assert!(matches!(drift_err, Err(HostCatalogError::Invalid(_))));
}

#[test]
fn schema_62_upgrades_from_61_and_supports_cutover_idempotently() {
    let dir = tempfile::tempdir().expect("tempdir");
    let database = dir.path().join("host.sqlite3");
    initialize(&database).expect("init schema 62");
    {
        let conn = open_verified(&database).expect("open 62");
        super::restore_schema_61(&conn);
        conn.execute_batch(
            "UPDATE host_metadata SET schema_version = 61 WHERE singleton = 1;
             PRAGMA user_version = 61;",
        )
        .expect("mark schema 61");
    }
    initialize(&database).expect("upgrade 61 -> 62");
    initialize(&database).expect("reopen 62");
    let conn = open_verified(&database).expect("verify 62");
    for table in ["host_owner_activity", "host_memory_nudge_state"] {
        let count: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .expect("table exists");
        assert_eq!(count, 0, "{table} starts empty");
    }
    drop(conn);

    // Also prove cutover path upgrades 61 -> 62 cleanly.
    {
        let conn = rusqlite::Connection::open(&database).expect("open raw");
        super::restore_schema_61(&conn);
        conn.execute_batch(
            "UPDATE host_metadata SET schema_version = 61 WHERE singleton = 1;
             PRAGMA user_version = 61;",
        )
        .expect("mark schema 61 for cutover");
    }
    cutover(&database).expect("cutover 61 -> 62");
    let conn = open_verified(&database).expect("verify after cutover");
    for table in ["host_owner_activity", "host_memory_nudge_state"] {
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                [table],
                |r| r.get(0),
            )
            .expect("table exists after cutover");
        assert!(exists, "{table} exists after cutover");
    }
}
