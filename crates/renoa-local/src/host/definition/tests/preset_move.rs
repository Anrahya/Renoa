use super::*;
use renoa_kernel::AgentId;

use crate::{AgentDefinition, AgentDefinitionError, WorkspaceInstructions, presets};

fn soul_path(directory: &tempfile::TempDir, agent: &AgentDefinition) -> std::path::PathBuf {
    directory
        .path()
        .join("data/agents")
        .join(agent.id.to_string())
        .join("SOUL.md")
}

fn app() -> AgentPresetId {
    AgentPresetId::new(APP_PRESET_ID).expect("preset id")
}

/// A general agent the way the app made it before it had a preset of its own.
async fn general_agent(host: &LocalHost, operation: Uuid) -> AgentDefinition {
    let (creator, origin) = system("test");
    let request = AgentCreateRequest {
        purpose: Some("Count my calories.".to_owned()),
        ..specialist(operation, "Renoa").with_tools(["read_file".to_owned()])
    };
    host.create_agent(creator, origin, request, CancellationToken::new())
        .await
        .expect("create a general agent")
}

#[tokio::test]
async fn a_moved_agent_takes_the_preset_seed_and_keeps_everything_it_owns() {
    let (directory, host) = fixture();
    let operation = Uuid::new_v4();
    let before = general_agent(&host, operation).await;

    let moved = host
        .move_agent_to_preset(before.id, app())
        .await
        .expect("move");
    assert!(moved.changed);
    let after = moved.definition;
    let seed = presets::preset(&app()).expect("preset").seed();
    assert_eq!(after.preset_id, Some(app()));
    assert_eq!(after.operational.instructions, seed.instructions);
    assert_eq!(
        after.operational.job.as_deref(),
        Some(before.operational.instructions.as_str())
    );
    assert_eq!(after.operational.documents, seed.documents);
    assert_eq!(
        after.operational.behavior.workspace_instructions,
        WorkspaceInstructions::Off
    );
    let kept = AgentDefinition {
        preset_id: before.preset_id.clone(),
        operational: crate::AgentOperationalDefinition {
            instructions: before.operational.instructions.clone(),
            job: before.operational.job.clone(),
            behavior: before.operational.behavior,
            documents: before.operational.documents,
            ..after.operational.clone()
        },
        ..after.clone()
    };
    assert_eq!(
        kept, before,
        "only the preset seed and promoted job changed"
    );
    assert_eq!(
        host.agent_definition(before.id).await.expect("read"),
        Some(after.clone())
    );
    assert_eq!(
        fs::read_to_string(soul_path(&directory, &after)).expect("published SOUL.md"),
        seed.soul.expect("default soul")
    );
    let prompt = host
        .resolve_definition(after.id)
        .await
        .expect("resolve")
        .system_prompt(&directory.path().join("workspace"))
        .expect("prompt");
    assert!(prompt.contains("<soul source=\"SOUL.md\""), "{prompt}");

    // The creation record stays: replaying the creation returns what it made.
    let (creator, origin) = system("test");
    let request = AgentCreateRequest {
        purpose: Some("Count my calories.".to_owned()),
        ..specialist(operation, "Renoa").with_tools(["read_file".to_owned()])
    };
    let replayed = host
        .create_agent(creator, origin, request, CancellationToken::new())
        .await
        .expect("replay the creation");
    assert_eq!(replayed, before);
}

#[tokio::test]
async fn an_agent_already_on_the_preset_is_left_untouched() {
    let (directory, host) = fixture();
    let agent = general_agent(&host, Uuid::new_v4()).await;
    let first = host
        .move_agent_to_preset(agent.id, app())
        .await
        .expect("move");
    let soul = soul_path(&directory, &agent);
    fs::write(&soul, "The owner's own words.\n").expect("owner edit");

    let again = host
        .move_agent_to_preset(agent.id, app())
        .await
        .expect("move again");
    assert!(!again.changed);
    assert_eq!(again.definition, first.definition);
    assert_eq!(
        fs::read_to_string(soul).expect("soul"),
        "The owner's own words.\n"
    );
}

#[tokio::test]
async fn an_unknown_agent_or_preset_changes_nothing() {
    let (directory, host) = fixture();
    let missing = AgentId::new();
    let refused = host.move_agent_to_preset(missing, app()).await;
    assert!(
        matches!(refused, Err(LocalHostError::AgentNotFound(id)) if id == missing),
        "{refused:?}"
    );
    assert!(
        !directory
            .path()
            .join("data/agents")
            .join(missing.to_string())
            .exists()
    );

    let agent = general_agent(&host, Uuid::new_v4()).await;
    let unknown = AgentPresetId::new("renoa.unknown.v1").expect("portable id");
    let refused = host.move_agent_to_preset(agent.id, unknown).await;
    assert!(
        matches!(
            refused,
            Err(LocalHostError::Definition(
                AgentDefinitionError::UnknownPreset { .. }
            ))
        ),
        "{refused:?}"
    );
    assert_eq!(
        host.agent_definition(agent.id).await.expect("read"),
        Some(agent.clone())
    );
    assert!(!soul_path(&directory, &agent).exists());
}

#[tokio::test]
async fn an_existing_soul_is_kept() {
    let (directory, host) = fixture();
    let (creator, origin) = system("test");
    let operator = host
        .create_agent(
            creator,
            origin,
            AgentCreateRequest::from_preset(
                Uuid::new_v4(),
                AgentPresetId::new(ARCEE_PRESET_ID).expect("preset id"),
                "Operator",
            ),
            CancellationToken::new(),
        )
        .await
        .expect("create an agent with a soul");
    let soul = soul_path(&directory, &operator);
    let written = fs::read_to_string(&soul).expect("arcee soul");

    let moved = host
        .move_agent_to_preset(operator.id, app())
        .await
        .expect("move");
    assert!(moved.changed);
    assert_eq!(fs::read_to_string(&soul).expect("soul"), written);
    assert_ne!(
        Some(written.as_str()),
        presets::preset(&app()).expect("preset").seed().soul
    );
}

#[tokio::test]
async fn a_failed_commit_leaves_no_residue_and_the_retry_converges() {
    let (directory, host) = fixture();
    let agent = general_agent(&host, Uuid::new_v4()).await;
    let root = directory
        .path()
        .join("data/agents")
        .join(agent.id.to_string());
    let root_existed = root.exists();

    super::super::commit_fault::arm(agent.id);
    let failed = host.move_agent_to_preset(agent.id, app()).await;
    assert!(
        matches!(failed, Err(LocalHostError::HostCatalog(_))),
        "{failed:?}"
    );
    assert_eq!(
        host.agent_definition(agent.id).await.expect("read"),
        Some(agent.clone()),
        "the row is unchanged"
    );
    assert!(
        !root.join("SOUL.md").exists(),
        "the published soul is withdrawn"
    );
    assert_eq!(root.exists(), root_existed);

    let moved = host
        .move_agent_to_preset(agent.id, app())
        .await
        .expect("the retry converges");
    assert!(moved.changed);
    assert!(root.join("SOUL.md").is_file());
}

/// An agent already on the preset whose SOUL.md went missing, for example
/// after an earlier run as another user was cleaned up, gets it back.
#[tokio::test]
async fn a_repeated_move_restores_a_missing_soul() {
    let (directory, host) = fixture();
    let agent = general_agent(&host, Uuid::new_v4()).await;
    let first = host
        .move_agent_to_preset(agent.id, app())
        .await
        .expect("move");
    let soul = soul_path(&directory, &agent);
    fs::remove_file(&soul).expect("lose SOUL.md");

    let repaired = host
        .move_agent_to_preset(agent.id, app())
        .await
        .expect("repair");
    assert!(repaired.changed, "the restored SOUL.md is a change");
    assert_eq!(repaired.definition, first.definition);
    assert_eq!(
        fs::read_to_string(&soul).expect("restored SOUL.md"),
        presets::preset(&app())
            .expect("preset")
            .seed()
            .soul
            .expect("default soul")
    );
    let again = host
        .move_agent_to_preset(agent.id, app())
        .await
        .expect("no-op");
    assert!(!again.changed);
}

#[tokio::test]
async fn a_caller_that_does_not_own_the_data_directory_is_refused_first() {
    let (directory, host) = fixture();
    let agent = general_agent(&host, Uuid::new_v4()).await;
    let effective = nix::unistd::geteuid().as_raw();
    super::super::preset_move::owner_fault::pretend(
        &directory.path().join("data"),
        effective.wrapping_add(1),
    );

    let refused = host.move_agent_to_preset(agent.id, app()).await;
    assert!(
        matches!(&refused, Err(LocalHostError::InvalidRequest(message))
            if message.contains("owner of the Host data directory")),
        "{refused:?}"
    );
    assert_eq!(
        host.agent_definition(agent.id).await.expect("read"),
        Some(agent.clone())
    );
    assert!(!soul_path(&directory, &agent).exists());
}

/// An existing SOUL.md the Host cannot read fails the move closed: neither the
/// row nor the file changes.
#[tokio::test]
async fn an_unreadable_soul_fails_closed() {
    let (directory, host) = fixture();
    let agent = general_agent(&host, Uuid::new_v4()).await;
    let soul = soul_path(&directory, &agent);
    fs::create_dir_all(soul.parent().expect("agent directory")).expect("agent directory");
    fs::write(&soul, [0xff, 0xfe, b'\n']).expect("not UTF-8");

    let refused = host.move_agent_to_preset(agent.id, app()).await;
    assert!(
        matches!(refused, Err(LocalHostError::Definition(_))),
        "{refused:?}"
    );
    assert_eq!(
        host.agent_definition(agent.id).await.expect("read"),
        Some(agent.clone())
    );
    assert_eq!(fs::read(&soul).expect("SOUL.md"), [0xff, 0xfe, b'\n']);
}

/// An agent made from a preset id that a later version retired, whose row
/// still names that id, moves onto the current version: it takes the new seed
/// and keeps the SOUL.md it already has.
#[tokio::test]
async fn an_agent_on_a_retired_preset_id_moves_onto_its_successor() {
    for (retired, current) in [
        ("renoa.app.v1", APP_PRESET_ID),
        ("renoa.app.v2", APP_PRESET_ID),
        ("renoa.app.v3", APP_PRESET_ID),
        ("renoa.app.v4", APP_PRESET_ID),
        ("renoa.app.v5", APP_PRESET_ID),
        ("renoa.app.v6", APP_PRESET_ID),
        ("renoa.app.v7", APP_PRESET_ID),
        ("renoa.app.v8", APP_PRESET_ID),
        ("renoa.personal.arcee.v3", ARCEE_PRESET_ID),
        ("renoa.personal.arcee.v4", ARCEE_PRESET_ID),
        ("renoa.personal.arcee.v5", ARCEE_PRESET_ID),
        ("renoa.personal.arcee.v6", ARCEE_PRESET_ID),
    ] {
        let (directory, host) = fixture();
        let (creator, origin) = system("test");
        let current = AgentPresetId::new(current).expect("preset id");
        let made = host
            .create_agent(
                creator,
                origin,
                AgentCreateRequest::from_preset(Uuid::new_v4(), current.clone(), "Kcal"),
                CancellationToken::new(),
            )
            .await
            .expect("create");
        rusqlite::Connection::open(&host.config.database)
            .expect("catalog")
            .execute(
                "UPDATE host_agents
                 SET preset_id = ?2,
                     operational_json = json_set(operational_json, '$.instructions', ?3)
                 WHERE agent_id = ?1",
                [
                    made.id.to_string(),
                    retired.to_owned(),
                    format!("{retired} instructions"),
                ],
            )
            .expect("the row an older Host wrote");
        let old = host
            .agent_definition(made.id)
            .await
            .expect("read")
            .expect("agent");
        assert_eq!(
            old.preset_id.as_ref().map(AgentPresetId::as_str),
            Some(retired)
        );
        assert_eq!(
            old.operational.instructions,
            format!("{retired} instructions")
        );
        let soul = soul_path(&directory, &made);
        let written = fs::read_to_string(&soul).expect("soul");

        let moved = host
            .move_agent_to_preset(made.id, current.clone())
            .await
            .expect("move");
        assert!(moved.changed, "{retired}");
        assert_eq!(moved.definition.preset_id, Some(current.clone()));
        assert_eq!(
            moved.definition.operational.instructions,
            presets::preset(&current)
                .expect("preset")
                .seed()
                .instructions
        );
        assert_eq!(fs::read_to_string(&soul).expect("soul"), written);
        assert_eq!(
            host.agent_definition(made.id).await.expect("read"),
            Some(moved.definition)
        );
    }
}

#[tokio::test]
async fn moving_an_unmodified_preset_or_one_with_a_job_leaves_job_intact() {
    let (_directory, host) = fixture();
    let (creator, origin) = system("test");
    let stock_general = host
        .create_agent(
            creator.clone(),
            origin,
            AgentCreateRequest::from_preset(
                Uuid::new_v4(),
                AgentPresetId::new(GENERAL_PRESET_ID).expect("preset id"),
                "Stock",
            ),
            CancellationToken::new(),
        )
        .await
        .expect("stock general");
    let moved_stock = host
        .move_agent_to_preset(stock_general.id, app())
        .await
        .expect("move stock");
    assert!(moved_stock.changed);
    assert_eq!(moved_stock.definition.operational.job, None);

    let with_job = host
        .create_agent(
            creator,
            origin,
            AgentCreateRequest::from_preset(
                Uuid::new_v4(),
                AgentPresetId::new(GENERAL_PRESET_ID).expect("preset id"),
                "KeepJob",
            )
            .with_job("Existing job rule."),
            CancellationToken::new(),
        )
        .await
        .expect("existing job");
    let moved_job = host
        .move_agent_to_preset(with_job.id, app())
        .await
        .expect("move with existing job");
    assert_eq!(
        moved_job.definition.operational.job.as_deref(),
        Some("Existing job rule.")
    );
}

#[tokio::test]
async fn moving_oversized_custom_instructions_fails_closed_without_residue() {
    let (directory, host) = fixture();
    let (creator, origin) = system("test");
    let oversized = "x".repeat(crate::agent_definition::MAX_JOB_BYTES + 1);
    let agent = host
        .create_agent(
            creator,
            origin,
            AgentCreateRequest::new(Uuid::new_v4(), "Large", &oversized),
            CancellationToken::new(),
        )
        .await
        .expect("create");
    let refused = host.move_agent_to_preset(agent.id, app()).await;
    assert!(
        matches!(
            &refused,
            Err(LocalHostError::InvalidRequest(msg))
                if msg.contains("current instructions")
                    && msg.contains("`job`")
                    && msg.contains("</job")
                    && msg.contains("Shorten or clean")
        ),
        "{refused:?}"
    );
    assert_eq!(
        host.agent_definition(agent.id).await.expect("read"),
        Some(agent.clone())
    );
    assert!(!soul_path(&directory, &agent).exists());
}

#[tokio::test]
async fn moving_an_alpha_agent_to_app_enables_renoa_time() {
    let (_directory, host) = fixture();
    let (creator, origin) = system("test");
    let alpha_id = AgentPresetId::new(ALPHA_PRESET_ID).expect("preset id");
    let alpha = host
        .create_agent(
            creator,
            origin,
            AgentCreateRequest::from_preset(Uuid::new_v4(), alpha_id, "AlphaAgent"),
            CancellationToken::new(),
        )
        .await
        .expect("create alpha");
    assert!(
        !crate::plugins::host::state::enabled(
            &host.config.database,
            alpha.id,
            crate::plugins::host::HostPluginId::Time,
        )
        .expect("time state before move"),
        "alpha starts with renoa.time disabled"
    );

    let moved = host
        .move_agent_to_preset(alpha.id, app())
        .await
        .expect("move alpha to app");
    assert!(moved.changed);
    assert_eq!(moved.definition.operational.job, None);
    assert!(
        crate::plugins::host::state::enabled(
            &host.config.database,
            alpha.id,
            crate::plugins::host::HostPluginId::Time,
        )
        .expect("time state after move"),
        "moving to renoa.app.v9 must enable renoa.time"
    );
}

#[tokio::test]
async fn moving_preserves_agent_plugin_choices() {
    use crate::plugins::host::{HostPluginId, state};

    let (_directory, host) = fixture();
    let (creator, origin) = system("test");
    let app_agent = host
        .create_agent(
            creator,
            origin,
            AgentCreateRequest::from_preset(Uuid::new_v4(), app(), "AppWithMemoryOff"),
            CancellationToken::new(),
        )
        .await
        .expect("create app agent");
    state::change(
        &host.config.database,
        app_agent.id,
        HostPluginId::Memory,
        false,
        "turn-off-memory",
    )
    .expect("disable memory plugin");
    assert!(
        !state::enabled(&host.config.database, app_agent.id, HostPluginId::Memory)
            .expect("memory off before move"),
        "memory must start disabled"
    );

    let alpha_id = AgentPresetId::new(ALPHA_PRESET_ID).expect("alpha id");
    let moved = host
        .move_agent_to_preset(app_agent.id, alpha_id)
        .await
        .expect("move app to alpha");
    assert!(moved.changed);
    assert!(
        !state::enabled(&host.config.database, app_agent.id, HostPluginId::Memory)
            .expect("memory state after move to alpha"),
        "agent choice disabling renoa.memory must survive move to another preset"
    );
    assert!(
        !state::enabled(&host.config.database, app_agent.id, HostPluginId::Time)
            .expect("time state after move to alpha"),
        "target preset off-list still turns renoa.time off"
    );

    // Simulate an unknown/retired source preset on the moved agent, with an extra user-disabled
    // plugin (`Skills`), then move back to `app`: target defaults apply without touching `Memory`
    // or `Skills`, and retired-source `Time` stays as its row unless turned off by target.
    state::change(
        &host.config.database,
        app_agent.id,
        HostPluginId::Skills,
        false,
        "turn-off-skills",
    )
    .expect("disable skills plugin");
    rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .execute(
            "UPDATE host_agents SET preset_id = 'renoa.coding.alpha.v2' WHERE agent_id = ?1",
            rusqlite::params![app_agent.id.to_string()],
        )
        .expect("rewrite retired preset id");

    let moved_back = host
        .move_agent_to_preset(app_agent.id, app())
        .await
        .expect("move retired source back to app");
    assert!(moved_back.changed);
    assert!(
        !state::enabled(&host.config.database, app_agent.id, HostPluginId::Memory)
            .expect("memory stays off after retired-source move"),
    );
    assert!(
        !state::enabled(&host.config.database, app_agent.id, HostPluginId::Skills)
            .expect("skills stays off after retired-source move"),
    );
    assert!(
        !state::enabled(&host.config.database, app_agent.id, HostPluginId::Time)
            .expect("retired/unknown source does not re-enable previously off plugins"),
    );
}

#[tokio::test]
async fn moving_with_job_and_custom_instructions_refuses_without_loss() {
    let (directory, host) = fixture();
    let (creator, origin) = system("test");
    let custom = AgentCreateRequest::new(
        Uuid::new_v4(),
        "BothSet",
        "Custom base instructions that must not be dropped.",
    )
    .with_job("Existing job rule.");
    let agent = host
        .create_agent(creator, origin, custom, CancellationToken::new())
        .await
        .expect("create agent with both custom instructions and job");

    let refused = host.move_agent_to_preset(agent.id, app()).await;
    assert!(
        matches!(
            &refused,
            Err(LocalHostError::InvalidRequest(msg))
                if msg.contains("job") && msg.contains("instructions")
        ),
        "refusal must name both job and instructions: {refused:?}"
    );
    assert_eq!(
        host.agent_definition(agent.id).await.expect("read"),
        Some(agent.clone()),
        "custom instructions and job must both survive untouched"
    );
    assert!(!soul_path(&directory, &agent).exists());
}

#[tokio::test]
async fn moving_from_a_retired_preset_distinguishes_stock_seed_from_custom_instructions() {
    let (_directory, host) = fixture();
    let (creator, origin) = system("test");
    let stock_v6 = host
        .create_agent(
            creator.clone(),
            origin,
            AgentCreateRequest::from_preset(Uuid::new_v4(), app(), "StockV6"),
            CancellationToken::new(),
        )
        .await
        .expect("create stock");
    let custom_v6 = host
        .create_agent(
            creator,
            origin,
            AgentCreateRequest::from_preset(Uuid::new_v4(), app(), "CustomV6")
                .with_instructions("Track flights and hotels."),
            CancellationToken::new(),
        )
        .await
        .expect("create custom");

    rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .execute(
            "UPDATE host_agents SET preset_id = 'renoa.app.v6' WHERE agent_id IN (?1, ?2)",
            rusqlite::params![stock_v6.id.to_string(), custom_v6.id.to_string()],
        )
        .expect("rewrite retired preset id");

    let moved_stock = host
        .move_agent_to_preset(stock_v6.id, app())
        .await
        .expect("move stock v6");
    assert!(moved_stock.changed);
    assert_eq!(
        moved_stock.definition.operational.job, None,
        "unmodified retired preset instructions must not become a duplicate <job>"
    );

    let moved_custom = host
        .move_agent_to_preset(custom_v6.id, app())
        .await
        .expect("move custom v6");
    assert!(moved_custom.changed);
    assert_eq!(
        moved_custom.definition.operational.job.as_deref(),
        Some("Track flights and hotels."),
        "customized instructions on a retired preset still move into <job>"
    );
}
