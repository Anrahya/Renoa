#[allow(
    dead_code,
    unused_imports,
    reason = "the shared node fixture exposes helpers used by the other node suites"
)]
mod support;

use std::{sync::Arc, time::Duration};

use renoa_kernel::AgentId;
use renoa_local::{
    AutomationMutation, AutomationRecord, AutomationSchedule, AutomationSpec, FeedKind, HostFeed,
    HostObserver, LocalHost, RunResult, RunStatus, TurnObservation,
};
use renoa_node::RenoaNode;
use renoa_protocol::{CommandId, ExecutionEventKind, ExecutionTerminal, SurfaceRef};
use renoa_rcp_wire::{TaskEvent, TaskEventKind, TaskId};
use rusqlite::OptionalExtension as _;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use support::{
    HostFixture, TestSystem, attach, attach_after, collect_through_terminal,
    submit_when_node_is_online, wait_for_path,
};

#[tokio::test]
async fn an_automation_created_in_a_conversation_answers_in_that_conversation() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        let shutdown = CancellationToken::new();
        let node = RenoaNode::open(
            system.url.clone(),
            system.enroll_node().await,
            Arc::clone(&host),
        )
        .expect("open execution node")
        .with_automations(system.enroll_surface_as("automations").await)
        .expect("own the automation schedule");
        let node_task = tokio::spawn(node.run(shutdown.clone()));

        let mut surface = system.connect_surface().await;
        attach(&mut surface, system.task_id).await;
        submit_when_node_is_online(
            &mut surface,
            system.task_id,
            CommandId::new(),
            &format!("Schedule for {}: Write the digest.", fixture.agent_id),
        )
        .await;
        collect_through_terminal(&mut surface).await;
        let automation = host
            .list_automations(fixture.agent_id, fixture.agent_id, None)
            .await
            .expect("list automations")
            .remove(0);
        let run = run_now(&host, fixture.agent_id, &automation).await;

        let events = collect_through_terminal(&mut surface).await;
        assert_submitted_by_automations(&events, run, "Write the digest.", &system);
        assert!(answered(&events, "Digest written."));
        assert!(completed(&events));
        let finished = finished_run(&host, fixture.agent_id, run).await;
        assert_eq!(finished.output, "Digest written.");
        assert_eq!(finished.status, RunStatus::Succeeded);
        assert_eq!(finished.failed_tool_calls, Some(0));
        assert_eq!(
            fixture.operation_count(),
            2,
            "the run continued the conversation's Host session"
        );
        assert!(
            feed(&host).await.is_empty(),
            "a result in the conversation is already where the owner reads it"
        );

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("conversation automation test timed out");
}

#[tokio::test]
async fn an_automation_made_outside_a_conversation_runs_in_its_own_task() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        let automation = create(&host, fixture.agent_id, "Write the digest.").await;
        // Admitted before any scheduler runs, like a run due during downtime.
        let run = run_now(&host, fixture.agent_id, &automation).await;

        let shutdown = CancellationToken::new();
        let node = RenoaNode::open(
            system.url.clone(),
            system.enroll_node().await,
            Arc::clone(&host),
        )
        .expect("open execution node")
        .with_automations(system.enroll_surface_as("automations").await)
        .expect("own the automation schedule");
        let node_task = tokio::spawn(node.run(shutdown.clone()));
        assert_eq!(
            result_of(&host, fixture.agent_id, run).await,
            "Digest written."
        );

        let own_task = TaskId::from_uuid(automation.id);
        let mut surface = system.connect_surface().await;
        attach_after(&mut surface, own_task, None).await;
        let events = collect_through_terminal(&mut surface).await;
        assert_submitted_by_automations(&events, run, "Write the digest.", &system);
        assert!(answered(&events, "Digest written."));
        assert_eq!(feed(&host).await, [(FeedKind::Result, run.to_string())]);

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("own-task automation test timed out");
}

#[tokio::test]
async fn a_run_whose_conversation_has_no_task_lands_in_its_own_task_and_the_feed() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        let automation = create(&host, fixture.agent_id, "Write the digest.").await;
        // Created from a conversation that no task executes, so the node
        // falls back to the automation's own task.
        rusqlite::Connection::open(host.home().host_database())
            .expect("catalog")
            .execute(
                "UPDATE host_automations SET origin_session_id = ?2 WHERE id = ?1",
                [automation.id.to_string(), Uuid::new_v4().to_string()],
            )
            .expect("an origin session without a task");
        let run = run_now(&host, fixture.agent_id, &automation).await;
        let (shutdown, node_task) = start_node(Arc::clone(&host), &system).await;
        assert_eq!(
            result_of(&host, fixture.agent_id, run).await,
            "Digest written."
        );
        assert_eq!(feed(&host).await, [(FeedKind::Result, run.to_string())]);

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("fallback automation test timed out");
}

/// A run that asks the owner ends on the question, which is its output, and
/// the ask waits in the feed beside the run's result.
#[tokio::test]
async fn a_run_that_asks_the_owner_records_the_question_and_wakes_the_owner() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        let automation = create(&host, fixture.agent_id, "Ask about the digest.").await;
        let run = run_now(&host, fixture.agent_id, &automation).await;
        let (shutdown, node_task) = start_node(Arc::clone(&host), &system).await;
        assert_eq!(
            result_of(&host, fixture.agent_id, run).await,
            "Send the digest now?\n- Yes\n- No"
        );
        let session = fixture.session_for(TaskId::from_uuid(automation.id));
        assert_eq!(
            feed(&host).await,
            [
                (FeedKind::Result, run.to_string()),
                (FeedKind::Ask, session.to_string())
            ]
        );
        // The ask is `soon`, so the node asks the coordinator to wake the
        // owner under the item's id and records the acknowledgement.
        let owner_feed = HostFeed::open(host.home().path()).expect("feed");
        let ask = owner_feed
            .list(None)
            .await
            .expect("list")
            .items
            .into_iter()
            .find(|item| item.kind == FeedKind::Ask)
            .expect("the ask")
            .id;
        while !owner_feed.owed_wakes().await.expect("owed").is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let coordinator = rusqlite::Connection::open(system.files.path().join("control.sqlite"))
            .expect("coordinator database");
        let requested: Vec<String> = coordinator
            .prepare("SELECT wake_id FROM push_wake_requests")
            .expect("prepare")
            .query_map([], |row| row.get(0))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("requested wakes");
        assert_eq!(requested, [ask.to_string()]);
        let rings: i64 = coordinator
            .query_row("SELECT ring_generation FROM push_wakes", [], |row| {
                row.get(0)
            })
            .expect("the owner's wake row");
        assert_eq!(rings, 0, "a `soon` ask does not ring");

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("asking automation test timed out");
}

/// A heartbeat's run is submitted quiet: one that only says "Nothing to
/// report." leaves no item and wakes no one; one that calls `notify_owner`
/// leaves one item, and the item's wake is the only wake it makes.
#[tokio::test]
async fn a_heartbeat_reaches_the_owner_only_through_its_tools() {
    timeout(Duration::from_secs(30), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        host.set_heartbeat_hours(fixture.agent_id, 1, Uuid::new_v4())
            .await
            .expect("turn the heartbeat on");
        let catalog = rusqlite::Connection::open(host.home().host_database()).expect("catalog");
        assert_eq!(
            catalog
                .execute(
                    "UPDATE host_agent_plugin_settings
                     SET settings_json = '{\"heartbeat_hours\":1,\"quiet_hours\":\"off\"}'
                     WHERE agent_id = ?1 AND plugin_id = 'renoa.owner'",
                    [fixture.agent_id.to_string()],
                )
                .expect("disable quiet hours for deterministic wall-clock test"),
            1
        );
        let now = renoa_local::TurnObservation::now()
            .expect("now")
            .unix_milliseconds();
        host.automation_scheduler()
            .expect("scheduler")
            .next_run(now, false)
            .await
            .expect("converge the heartbeat");
        let heartbeat: String = catalog
            .query_row(
                "SELECT automation_id FROM host_plugin_triggers WHERE plugin_id = 'renoa.owner'",
                [],
                |row| row.get(0),
            )
            .expect("the heartbeat");
        let coordinator = rusqlite::Connection::open(system.files.path().join("control.sqlite"))
            .expect("coordinator database");
        let wakes = || -> i64 {
            coordinator
                .query_row(
                    "SELECT coalesce(sum(generation), 0) FROM push_wakes",
                    [],
                    |row| row.get(0),
                )
                .expect("wakes")
        };
        let owner_feed = HostFeed::open(host.home().path()).expect("feed");

        beat(&catalog, &heartbeat);
        let before = wakes();
        let (shutdown, node_task) = start_node(Arc::clone(&host), &system).await;
        finished(&catalog, &heartbeat, 1).await;
        let coordinator_commands: i64 = coordinator
            .query_row(
                "SELECT count(*) FROM commands WHERE task_id = ?1",
                [&heartbeat],
                |row| row.get(0),
            )
            .expect("coordinator commands");
        assert_eq!(
            coordinator_commands, 0,
            "host-run receipted heartbeat submits no coordinator chat command"
        );
        assert!(feed(&host).await.is_empty(), "nothing to report is no item");
        assert_eq!(wakes(), before, "and wakes no one");

        beat(&catalog, &heartbeat);
        finished(&catalog, &heartbeat, 2).await;
        let told = owner_feed.list(None).await.expect("list").items;
        assert_eq!(
            told.iter()
                .map(|item| (item.kind, item.body.as_str()))
                .collect::<Vec<_>>(),
            [(FeedKind::Update, "The digest failed twice.")]
        );
        while !owner_feed.owed_wakes().await.expect("owed").is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(wakes(), before + 1, "the item's wake and no other");

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("heartbeat test timed out");
}

/// Makes `heartbeat` due now rather than at the next hour.
fn beat(catalog: &rusqlite::Connection, heartbeat: &str) {
    let now = renoa_local::TurnObservation::now()
        .expect("now")
        .unix_milliseconds();
    catalog
        .execute(
            "UPDATE host_automations SET next_due_ms = ?2 WHERE id = ?1",
            rusqlite::params![heartbeat, now],
        )
        .expect("due now");
}

/// Waits until `count` runs of `heartbeat` have their results.
async fn finished(catalog: &rusqlite::Connection, heartbeat: &str, count: i64) {
    loop {
        let done: i64 = catalog
            .query_row(
                "SELECT count(*) FROM host_automation_runs
                 WHERE automation_id = ?1 AND output IS NOT NULL",
                [heartbeat],
                |row| row.get(0),
            )
            .expect("runs");
        if done == count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The owner's feed, newest first: each item's kind and subject.
async fn feed(host: &LocalHost) -> Vec<(FeedKind, String)> {
    HostFeed::open(host.home().path())
        .expect("feed")
        .list(None)
        .await
        .expect("list")
        .items
        .into_iter()
        .map(|item| (item.kind, item.subject_id))
        .collect()
}

#[tokio::test]
async fn deleting_an_automation_deletes_its_own_conversation_everywhere() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        let automation = create(&host, fixture.agent_id, "Write the digest.").await;
        let run = run_now(&host, fixture.agent_id, &automation).await;
        let own_task = TaskId::from_uuid(automation.id);

        let (shutdown, node_task) = start_node(Arc::clone(&host), &system).await;
        assert_eq!(
            result_of(&host, fixture.agent_id, run).await,
            "Digest written."
        );
        let session = fixture
            .data
            .join("sessions")
            .join(fixture.session_for(own_task).to_string());
        assert!(session.is_dir());
        // The coordinator refuses to delete a task until it holds the
        // execution's terminal event.
        let mut surface = system.connect_surface().await;
        attach_after(&mut surface, own_task, None).await;
        collect_through_terminal(&mut surface).await;
        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");

        let revision = host
            .automation(fixture.agent_id, automation.id)
            .await
            .expect("automation")
            .revision;
        host.manage_automation(
            fixture.agent_id,
            Uuid::new_v4(),
            AutomationMutation::Delete {
                id: automation.id,
                expected_revision: revision,
            },
            now_ms(),
            CancellationToken::new(),
        )
        .await
        .expect("delete the automation");
        // A live session beside its own deletion tombstone makes the Host
        // refuse to delete it, after the coordinator already has.
        let tombstone =
            session.with_file_name(format!(".deleting-{}", fixture.session_for(own_task)));
        std::fs::create_dir(&tombstone).expect("block the session deletion");
        let (shutdown, node_task) = start_node(Arc::clone(&host), &system).await;
        while support::coordinator_has_task(&system, own_task).await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        assert!(session.is_dir() && fixture.ledger_has_task(own_task));
        assert_eq!(
            deletion_marks(&fixture),
            1,
            "a deletion that failed part way is retried"
        );

        std::fs::remove_dir(&tombstone).expect("unblock the session deletion");
        let (shutdown, node_task) = start_node(Arc::clone(&host), &system).await;
        while session.exists() || fixture.ledger_has_task(own_task) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!support::coordinator_has_task(&system, own_task).await);
        assert_eq!(
            deletion_marks(&fixture),
            0,
            "the Host no longer waits on the deletion"
        );

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("conversation deletion test timed out");
}

#[tokio::test]
async fn a_node_restart_during_a_run_neither_drops_nor_repeats_it() {
    timeout(Duration::from_secs(30), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        let automation = create(&host, fixture.agent_id, "Crash model.").await;
        let run = run_now(&host, fixture.agent_id, &automation).await;
        let node_credentials = system.enroll_node().await;
        let automation_credentials = system.enroll_surface_as("automations").await;

        let first_shutdown = CancellationToken::new();
        let first = RenoaNode::open(
            system.url.clone(),
            node_credentials.clone(),
            Arc::clone(&host),
        )
        .expect("open first node")
        .with_automations(automation_credentials.clone())
        .expect("own the automation schedule");
        let first_task = tokio::spawn(first.run(first_shutdown.clone()));
        wait_for_path(&fixture.started()).await;
        first_shutdown.cancel();
        first_task
            .await
            .expect("first node task")
            .expect("first node stops cleanly");

        let shutdown = CancellationToken::new();
        let restarted = RenoaNode::open(system.url.clone(), node_credentials, Arc::clone(&host))
            .expect("open restarted node")
            .with_automations(automation_credentials)
            .expect("the stopped node released the schedule");
        let node_task = tokio::spawn(restarted.run(shutdown.clone()));
        let finished = finished_run(&host, fixture.agent_id, run).await;
        assert_eq!(finished.output, "Recovered the same Host turn.");
        assert_eq!(finished.status, RunStatus::Succeeded);
        assert_eq!(fixture.attempts(), "2");

        let own_task = TaskId::from_uuid(automation.id);
        assert_eq!(
            fixture.operation_count_for(own_task),
            1,
            "the restart re-drove the same Host operation"
        );
        let mut surface = system.connect_surface().await;
        attach_after(&mut surface, own_task, None).await;
        let events = collect_through_terminal(&mut surface).await;
        let submitted = events
            .iter()
            .filter(|event| matches!(event.kind, TaskEventKind::CommandSubmitted { .. }))
            .count();
        assert_eq!(submitted, 1, "the resubmitted run is one command");
        assert_eq!(
            host.completed_automation_runs(0)
                .await
                .expect("completed runs")
                .len(),
            1
        );

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("automation restart test timed out");
}

#[tokio::test]
async fn a_run_delivered_again_stays_in_the_conversation_it_executes_in() {
    timeout(Duration::from_secs(30), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        let node_credentials = system.enroll_node().await;
        let automation_credentials = system.enroll_surface_as("automations").await;
        let first_shutdown = CancellationToken::new();
        let first = RenoaNode::open(
            system.url.clone(),
            node_credentials.clone(),
            Arc::clone(&host),
        )
        .expect("open first node")
        .with_automations(automation_credentials.clone())
        .expect("own the automation schedule");
        let first_task = tokio::spawn(first.run(first_shutdown.clone()));
        let mut surface = system.connect_surface().await;
        attach(&mut surface, system.task_id).await;
        submit_when_node_is_online(
            &mut surface,
            system.task_id,
            CommandId::new(),
            &format!("Schedule for {}: Crash model.", fixture.agent_id),
        )
        .await;
        collect_through_terminal(&mut surface).await;
        let automation = host
            .list_automations(fixture.agent_id, fixture.agent_id, None)
            .await
            .expect("list automations")
            .remove(0);
        let run = run_now(&host, fixture.agent_id, &automation).await;
        wait_for_path(&fixture.started()).await;
        first_shutdown.cancel();
        first_task
            .await
            .expect("first node task")
            .expect("first node stops cleanly");
        // The conversation the automation was made in no longer resolves to
        // a task, so a fresh resolution would pick the automation's own.
        rusqlite::Connection::open(host.home().host_database())
            .expect("catalog")
            .execute(
                "UPDATE host_automations SET origin_session_id = ?2 WHERE id = ?1",
                [automation.id.to_string(), Uuid::new_v4().to_string()],
            )
            .expect("an origin session without a task");

        let shutdown = CancellationToken::new();
        let restarted = RenoaNode::open(system.url.clone(), node_credentials, Arc::clone(&host))
            .expect("open restarted node")
            .with_automations(automation_credentials)
            .expect("the stopped node released the schedule");
        let node_task = tokio::spawn(restarted.run(shutdown.clone()));
        let finished = finished_run(&host, fixture.agent_id, run).await;
        assert_eq!(
            (finished.status, finished.output.as_str()),
            (RunStatus::Succeeded, "Recovered the same Host turn.")
        );
        assert!(
            feed(&host).await.is_empty(),
            "the run landed in the conversation, where its result shows"
        );

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("redelivered conversation run test timed out");
}

#[tokio::test]
async fn a_run_that_ended_on_the_node_keeps_its_outcome_when_delivered_again() {
    timeout(Duration::from_secs(30), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        let automation = create(&host, fixture.agent_id, "Write the digest.").await;
        let db = rusqlite::Connection::open(host.home().host_database()).expect("catalog");
        // The Host cannot record the run's result, so the run stays admitted
        // and the schedule delivers it again.
        db.execute_batch(
            "CREATE TRIGGER keep_run_open BEFORE UPDATE OF output ON host_automation_runs
             BEGIN SELECT RAISE(ABORT, 'injected catalog failure'); END;",
        )
        .expect("storage failure boundary");
        let run = run_now(&host, fixture.agent_id, &automation).await;
        let (shutdown, node_task) = start_node(Arc::clone(&host), &system).await;
        let ledger = rusqlite::Connection::open(fixture.data.join("state/node.sqlite3"))
            .expect("node ledger");
        loop {
            let ended: Option<bool> = ledger
                .query_row(
                    "SELECT terminal FROM host_node_executions WHERE command_id = ?1",
                    [run.to_string()],
                    |row| row.get(0),
                )
                .ok();
            if ended == Some(true) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // The coordinator would now refuse the command if it were sent again.
        db.execute(
            "UPDATE host_automation_runs SET submission = 'Changed.' WHERE id = ?1",
            [run.to_string()],
        )
        .expect("a different command under the same identity");
        db.execute_batch("DROP TRIGGER keep_run_open;")
            .expect("storage recovers");
        let finished = finished_run(&host, fixture.agent_id, run).await;
        assert_eq!(
            (finished.status, finished.output.as_str()),
            (RunStatus::Succeeded, "Digest written.")
        );
        assert_eq!(feed(&host).await, [(FeedKind::Result, run.to_string())]);

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("redelivered ended run test timed out");
}

#[tokio::test]
async fn one_node_owns_a_host_schedule_at_a_time() {
    timeout(Duration::from_secs(10), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let credentials = system.enroll_surface_as("automations").await;
        let owner = RenoaNode::open(
            system.url.clone(),
            system.enroll_node().await,
            fixture.host(),
        )
        .expect("open owning node")
        .with_automations(credentials.clone())
        .expect("own the automation schedule");
        let second = RenoaNode::open(
            system.url.clone(),
            system.enroll_node().await,
            fixture.host(),
        )
        .expect("open second node")
        .with_automations(credentials);
        assert!(second.is_err(), "a second scheduler is refused");
        drop(owner);
        system.stop().await;
    })
    .await
    .expect("schedule ownership test timed out");
}

#[tokio::test]
async fn a_failed_run_is_recorded_as_failed_and_shown_in_its_conversation() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        let shutdown = CancellationToken::new();
        let node = RenoaNode::open(
            system.url.clone(),
            system.enroll_node().await,
            Arc::clone(&host),
        )
        .expect("open execution node")
        .with_automations(system.enroll_surface_as("automations").await)
        .expect("own the automation schedule");
        let node_task = tokio::spawn(node.run(shutdown.clone()));

        let mut surface = system.connect_surface().await;
        attach(&mut surface, system.task_id).await;
        submit_when_node_is_online(
            &mut surface,
            system.task_id,
            CommandId::new(),
            &format!("Schedule for {}: Fail the digest.", fixture.agent_id),
        )
        .await;
        collect_through_terminal(&mut surface).await;
        let automation = host
            .list_automations(fixture.agent_id, fixture.agent_id, None)
            .await
            .expect("list automations")
            .remove(0);
        let run = run_now(&host, fixture.agent_id, &automation).await;

        let events = collect_through_terminal(&mut surface).await;
        assert_submitted_by_automations(&events, run, "Fail the digest.", &system);
        assert!(
            matches!(
                events.last().map(|event| &event.kind),
                Some(TaskEventKind::ExecutionEvent { event, .. })
                    if matches!(event.kind, ExecutionEventKind::ExecutionTerminated {
                        terminal: ExecutionTerminal::Failed { .. }
                    })
            ),
            "the conversation shows the run's failure"
        );
        let finished = finished_run(&host, fixture.agent_id, run).await;
        assert_eq!(finished.status, RunStatus::Failed);
        assert!(
            finished.output.starts_with("Scheduled run failed: "),
            "{finished:?}"
        );

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("failed automation test timed out");
}

#[tokio::test]
async fn a_run_whose_tool_call_failed_succeeds_and_counts_the_failure() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        let automation = create(&host, fixture.agent_id, "Read the missing notes.").await;
        let run = run_now(&host, fixture.agent_id, &automation).await;

        let shutdown = CancellationToken::new();
        let node = RenoaNode::open(
            system.url.clone(),
            system.enroll_node().await,
            Arc::clone(&host),
        )
        .expect("open execution node")
        .with_automations(system.enroll_surface_as("automations").await)
        .expect("own the automation schedule");
        let node_task = tokio::spawn(node.run(shutdown.clone()));
        let finished = finished_run(&host, fixture.agent_id, run).await;
        assert_eq!(finished.status, RunStatus::Succeeded);
        assert_eq!(finished.output, "The notes are missing.");
        assert_eq!(finished.failed_tool_calls, Some(1));

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("tool failure automation test timed out");
}

#[tokio::test]
async fn a_run_too_late_for_its_schedule_is_skipped_without_executing() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        // Created ten hours ago to run hourly, so its first run is nine hours
        // late, far beyond the half hour an hourly run may start late.
        let late = armed(
            &host,
            fixture.agent_id,
            "Crash model.",
            now_ms() - 10 * 3_600_000,
        )
        .await;
        let observer = HostObserver::open(&fixture.data).expect("observe Host");

        let shutdown = CancellationToken::new();
        let node = RenoaNode::open(
            system.url.clone(),
            system.enroll_node().await,
            Arc::clone(&host),
        )
        .expect("open execution node")
        .with_automations(system.enroll_surface_as("automations").await)
        .expect("own the automation schedule");
        let node_task = tokio::spawn(node.run(shutdown.clone()));

        let skipped = loop {
            let snapshot = observer.snapshot().await.expect("observe");
            if let Some(last) = snapshot
                .automations
                .iter()
                .find(|automation| automation.id == late.id)
                .and_then(|automation| automation.last_run.as_ref())
            {
                break last.id;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let skipped = finished_run(&host, fixture.agent_id, skipped).await;
        assert_eq!(skipped.status, RunStatus::Skipped);
        // The scheduler moves on: a run queued after the skip executes.
        let automation = create(&host, fixture.agent_id, "Write the digest.").await;
        let run = run_now(&host, fixture.agent_id, &automation).await;
        assert_eq!(
            result_of(&host, fixture.agent_id, run).await,
            "Digest written."
        );
        assert!(
            !fixture.started().exists(),
            "the skipped run never reached the model"
        );
        assert!(
            observer
                .snapshot()
                .await
                .expect("observe")
                .automation_scheduler
                .is_some(),
            "the running scheduler records its heartbeat"
        );

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("skipped automation test timed out");
}

#[tokio::test]
async fn a_catalog_busy_past_its_timeout_delays_the_schedule_without_ending_it() {
    timeout(Duration::from_secs(40), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        let automation = create(&host, fixture.agent_id, "Write the digest.").await;
        let (shutdown, node_task) = start_node(Arc::clone(&host), &system).await;
        // Another writer holds the catalog past the scheduler's five second
        // busy timeout.
        let catalog = fixture.data.join("state/host.sqlite3");
        tokio::task::spawn_blocking(move || {
            let db = rusqlite::Connection::open(catalog).expect("open Host catalog");
            db.execute_batch("BEGIN EXCLUSIVE")
                .expect("hold the catalog");
            std::thread::sleep(Duration::from_secs(7));
            db.execute_batch("COMMIT").expect("let the catalog go");
        })
        .await
        .expect("the other writer");
        assert!(
            !node_task.is_finished(),
            "the scheduler outlives a busy catalog"
        );
        let run = run_now(&host, fixture.agent_id, &automation).await;
        assert_eq!(
            result_of(&host, fixture.agent_id, run).await,
            "Digest written."
        );

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("busy catalog test timed out");
}

#[tokio::test]
async fn a_reminder_whose_conversation_is_not_on_this_node_fails_rather_than_run_elsewhere() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        // The main agent's latest conversation with the person, which no
        // task on this node executes.
        let (person, session) = (Uuid::new_v4(), Uuid::new_v4());
        let catalog = rusqlite::Connection::open(fixture.data.join("state/host.sqlite3"))
            .expect("open Host catalog");
        catalog
            .execute(
                "INSERT INTO host_memory_conversations(session_id, agent_id, principal_id,
                     workspace, last_activity_ms, user_chars, range_since_note)
                 VALUES (?1, ?2, ?3, '', ?4, 0, 0)",
                rusqlite::params![
                    session.to_string(),
                    fixture.agent_id.to_string(),
                    person.to_string(),
                    now_ms()
                ],
            )
            .expect("a conversation of the main agent");
        // A note of theirs with a reminder due this minute, in the Host's
        // zone, which defaults to the system's.
        let zone = jiff::tz::TimeZone::try_system().unwrap_or(jiff::tz::TimeZone::UTC);
        let minute = jiff::Timestamp::now()
            .to_zoned(zone)
            .datetime()
            .round(
                jiff::civil::DateTimeRound::new()
                    .smallest(jiff::Unit::Minute)
                    .mode(jiff::RoundMode::Trunc),
            )
            .expect("this minute");
        let notebook = fixture
            .data
            .join("users")
            .join(person.to_string())
            .join("mnem");
        mnem::memory::Memory::create(&notebook)
            .expect("a notebook")
            .note(
                "Alpha",
                &format!(
                    "[at {}] Call the bank about the card",
                    minute.strftime("%Y-%m-%dT%H:%M")
                ),
                minute - jiff::SignedDuration::from_mins(1),
            )
            .expect("a reminder note");

        let (shutdown, node_task) = start_node(Arc::clone(&host), &system).await;
        let (status, output) = loop {
            let ended = catalog
                .query_row(
                    "SELECT r.status, r.output FROM host_automation_runs r
                     JOIN host_memory_reminders m ON m.automation_id = r.automation_id
                     WHERE r.output IS NOT NULL",
                    [],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()
                .expect("read the reminder's run");
            if let Some(ended) = ended {
                break ended;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(status, "failed", "{output}");
        assert!(
            output.contains("its conversation is not open here"),
            "never sent to a conversation of its own: {output}"
        );

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("reminder delivery test timed out");
}

fn deletion_marks(fixture: &HostFixture) -> i64 {
    rusqlite::Connection::open(fixture.data.join("state/host.sqlite3"))
        .expect("open Host catalog")
        .query_row(
            "SELECT count(*) FROM host_automation_conversation_deletions",
            [],
            |row| row.get(0),
        )
        .expect("read deletion marks")
}

/// Starts a node that owns the automation schedule.
async fn start_node(
    host: Arc<LocalHost>,
    system: &TestSystem,
) -> (
    CancellationToken,
    tokio::task::JoinHandle<Result<(), renoa_node::NodeError>>,
) {
    let shutdown = CancellationToken::new();
    let node = RenoaNode::open(system.url.clone(), system.enroll_node().await, host)
        .expect("open execution node")
        .with_automations(system.enroll_surface_as("automations").await)
        .expect("own the automation schedule");
    (shutdown.clone(), tokio::spawn(node.run(shutdown)))
}

async fn create(host: &LocalHost, agent: AgentId, prompt: &str) -> AutomationRecord {
    host.manage_automation(
        agent,
        Uuid::new_v4(),
        AutomationMutation::Create {
            spec: AutomationSpec {
                agent_id: agent,
                name: "Digest".to_owned(),
                prompt: prompt.to_owned(),
                schedule: AutomationSchedule::Cron {
                    expression: "0 0 * * *".to_owned(),
                    timezone: "UTC".to_owned(),
                },
                enabled: false,
                check: None,
            },
        },
        now_ms(),
        CancellationToken::new(),
    )
    .await
    .expect("create automation")
}

/// Creates an enabled hourly automation as though at `created_at_ms`.
async fn armed(
    host: &LocalHost,
    agent: AgentId,
    prompt: &str,
    created_at_ms: i64,
) -> AutomationRecord {
    host.manage_automation(
        agent,
        Uuid::new_v4(),
        AutomationMutation::Create {
            spec: AutomationSpec {
                agent_id: agent,
                name: "Hourly".to_owned(),
                prompt: prompt.to_owned(),
                schedule: AutomationSchedule::Cron {
                    expression: "0 * * * *".to_owned(),
                    timezone: "UTC".to_owned(),
                },
                enabled: true,
                check: None,
            },
        },
        created_at_ms,
        CancellationToken::new(),
    )
    .await
    .expect("create automation")
}

/// Queues one run of `automation` now. The run's identity is the operation's.
async fn run_now(host: &LocalHost, agent: AgentId, automation: &AutomationRecord) -> Uuid {
    let run = Uuid::new_v4();
    host.manage_automation(
        agent,
        run,
        AutomationMutation::RunNow { id: automation.id },
        now_ms(),
        CancellationToken::new(),
    )
    .await
    .expect("queue a run");
    run
}

fn now_ms() -> i64 {
    TurnObservation::now()
        .expect("clock after the Unix epoch")
        .unix_milliseconds()
}

/// Waits for the scheduler to record the run's result on the Host.
async fn finished_run(host: &LocalHost, agent: AgentId, run: Uuid) -> RunResult {
    loop {
        if let Some(result) = host
            .automation_result(agent, run)
            .await
            .expect("read the run")
            .result
        {
            return result;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn result_of(host: &LocalHost, agent: AgentId, run: Uuid) -> String {
    finished_run(host, agent, run).await.output
}

fn assert_submitted_by_automations(
    events: &[TaskEvent],
    run: Uuid,
    prompt: &str,
    system: &TestSystem,
) {
    let command = events
        .iter()
        .find_map(|event| match &event.kind {
            TaskEventKind::CommandSubmitted { command }
                if command.command_id == CommandId::from_uuid(run) =>
            {
                Some(command)
            }
            _ => None,
        })
        .expect("the run is a command in the task");
    assert_eq!(command.surface, SurfaceRef::new("automations"));
    assert_eq!(command.principal_id, system.principal_id());
    assert_eq!(
        command.input.text(),
        format!("(Requested run of \"Digest\".)\n\n{prompt}")
    );
}

fn answered(events: &[TaskEvent], text: &str) -> bool {
    events.iter().any(|event| {
        matches!(&event.kind, TaskEventKind::ExecutionEvent { event, .. }
            if matches!(&event.kind, ExecutionEventKind::AssistantMessage { text: answer, note: false }
                if answer == text))
    })
}

fn completed(events: &[TaskEvent]) -> bool {
    matches!(
        events.last().map(|event| &event.kind),
        Some(TaskEventKind::ExecutionEvent { event, .. })
            if matches!(event.kind, ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Completed
            })
    )
}

/// The scheduler's heartbeat, read straight from the catalog.
fn heartbeat(catalog: &rusqlite::Connection) -> Option<i64> {
    use rusqlite::OptionalExtension as _;

    catalog
        .query_row(
            "SELECT heartbeat_ms FROM host_automation_scheduler WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .expect("read the heartbeat")
}

#[tokio::test]
async fn a_schedule_that_keeps_failing_stops_its_heartbeat_and_leaves_turns_running() {
    Box::pin(timeout(Duration::from_secs(150), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        let (shutdown, node_task) = start_node(Arc::clone(&host), &system).await;
        let catalog = rusqlite::Connection::open(fixture.data.join("state/host.sqlite3"))
            .expect("open Host catalog");
        while heartbeat(&catalog).is_none() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let mut surface = system.connect_surface().await;
        attach(&mut surface, system.task_id).await;
        let mut sender = system.connect_surface().await;
        submit_when_node_is_online(
            &mut sender,
            system.task_id,
            CommandId::new(),
            "Hold through reconnect.",
        )
        .await;
        wait_for_path(&fixture.started()).await;

        // Every tick of the schedule now fails, and would fail again.
        catalog
            .execute_batch(
                "ALTER TABLE host_automation_deletions RENAME TO host_automation_deletions_gone",
            )
            .expect("break the schedule");
        // Past the fifth failure in a row.
        tokio::time::sleep(Duration::from_secs(8)).await;
        assert!(!node_task.is_finished(), "the node outlives its schedule");
        let failing_since = heartbeat(&catalog);
        fixture.release();
        let events = collect_through_terminal(&mut surface).await;
        assert!(completed(&events), "the turn in flight finished");

        // A heartbeat falls due while the schedule is failing.
        tokio::time::sleep(Duration::from_secs(32)).await;
        assert_eq!(
            heartbeat(&catalog),
            failing_since,
            "a failing schedule writes no heartbeat"
        );
        assert!(!node_task.is_finished(), "the node is still up");

        catalog
            .execute_batch(
                "ALTER TABLE host_automation_deletions_gone RENAME TO host_automation_deletions",
            )
            .expect("mend the schedule");
        while heartbeat(&catalog) == failing_since {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    }))
    .await
    .expect("failing schedule test timed out");
}

#[tokio::test]
async fn an_automation_whose_row_cannot_be_read_does_not_stop_the_others() {
    use rusqlite::OptionalExtension as _;

    timeout(Duration::from_secs(30), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        let now = now_ms();
        let broken = armed(&host, fixture.agent_id, "Broken.", now).await;
        let working = armed(&host, fixture.agent_id, "Write the digest.", now).await;
        // Both are due; the broken one first, and its schedule does not parse.
        let db = rusqlite::Connection::open(fixture.data.join("state/host.sqlite3"))
            .expect("open Host catalog");
        db.execute(
            "UPDATE host_automations SET schedule_json = '{\"kind\":\"nope\"}', next_due_ms = ?2
             WHERE id = ?1",
            rusqlite::params![broken.id.to_string(), now - 2_000],
        )
        .expect("break one automation");
        db.execute(
            "UPDATE host_automations SET next_due_ms = ?2 WHERE id = ?1",
            rusqlite::params![working.id.to_string(), now - 1_000],
        )
        .expect("make the other due");
        // And an admitted run of the broken one whose row does not decode: a
        // status without its output.
        db.execute(
            "INSERT INTO host_automation_runs
             (id, automation_id, agent_id, due_ms, admitted_at_ms, submission, status)
             VALUES (?1, ?2, ?3, ?4, ?4, 'Broken.', 'failed')",
            rusqlite::params![
                Uuid::new_v4().to_string(),
                broken.id.to_string(),
                fixture.agent_id.to_string(),
                now - 3_000,
            ],
        )
        .expect("break one admitted run");
        let (shutdown, node_task) = start_node(Arc::clone(&host), &system).await;
        let output = loop {
            let finished: Option<String> = db
                .query_row(
                    "SELECT output FROM host_automation_runs
                     WHERE automation_id = ?1 AND output IS NOT NULL",
                    [working.id.to_string()],
                    |row| row.get(0),
                )
                .optional()
                .expect("the working one's run");
            if let Some(output) = finished {
                break output;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert_eq!(
            output, "Digest written.",
            "the working automation ran past the broken one"
        );
        let left: i64 = db
            .query_row(
                "SELECT count(*) FROM host_automation_runs WHERE automation_id = ?1",
                [broken.id.to_string()],
                |row| row.get(0),
            )
            .expect("the broken one's runs");
        assert_eq!(left, 1, "the broken one is left as it is");
        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("broken automation test timed out");
}

#[tokio::test]
async fn a_held_agent_run_does_not_block_an_unrelated_due_watch_check() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = HostFixture::install(&mut system).await;
        let host = fixture.host();
        let (shutdown, node_task) = start_node(Arc::clone(&host), &system).await;

        // Start a long-running ordinary automation run that stays held open
        // inside `deliver(...)` until `fixture.release()` is called.
        let held = host
            .manage_automation(
                fixture.agent_id,
                Uuid::new_v4(),
                AutomationMutation::Create {
                    spec: AutomationSpec {
                        agent_id: fixture.agent_id,
                        name: "Slow digest".to_owned(),
                        prompt: "Hold through reconnect.".to_owned(),
                        schedule: AutomationSchedule::Cron {
                            expression: "0 */12 * * *".to_owned(),
                            timezone: "UTC".to_owned(),
                        },
                        enabled: true,
                        check: None,
                    },
                },
                now_ms(),
                CancellationToken::new(),
            )
            .await
            .expect("create held automation");
        let run_id = run_now(&host, fixture.agent_id, &held).await;
        wait_for_path(&fixture.started()).await;

        // While that agent run is blocked in flight, insert an unrelated due
        // checked watch directly into the Host catalog and confirm the
        // independent check loop evaluates and commits it without waiting.
        let watch_id = Uuid::new_v4();
        let db = rusqlite::Connection::open(fixture.data.join("state/host.sqlite3"))
            .expect("open Host catalog");
        db.execute(
            "INSERT INTO host_automations(id, agent_id, name, prompt, schedule_json, enabled, revision, next_due_ms)
             VALUES (?1, ?2, 'Watch', 'Notify.', '{\"kind\":\"cron\",\"expression\":\"* * * * *\",\"timezone\":\"UTC\"}', 1, 1, 1)",
            rusqlite::params![watch_id.to_string(), fixture.agent_id.to_string()],
        )
        .expect("insert watch");
        db.execute(
            "INSERT INTO host_automation_checks(automation_id, script, disarm_on_trigger, state_json)
             VALUES (?1, 'False', 0, '{}')",
            [watch_id.to_string()],
        )
        .expect("insert watch check");

        loop {
            let failures: i64 = db
                .query_row(
                    "SELECT consecutive_failures FROM host_automation_checks WHERE automation_id = ?1",
                    [watch_id.to_string()],
                    |row| row.get(0),
                )
                .expect("read check state");
            if failures >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Release the held agent run and confirm it finishes cleanly afterward.
        fixture.release();
        let finished = finished_run(&host, fixture.agent_id, run_id).await;
        assert_eq!(finished.status, RunStatus::Succeeded);

        shutdown.cancel();
        node_task
            .await
            .expect("node task")
            .expect("node shuts down cleanly");
        system.stop().await;
    })
    .await
    .expect("concurrent watch check test timed out");
}
