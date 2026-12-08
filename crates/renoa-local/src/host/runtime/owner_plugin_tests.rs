//! `renoa.owner` through real agent sessions: an ask ends the turn and the
//! owner's next message answers it, an update leaves the turn going, and the
//! feed holds one item for each call.

use std::{fs, path::Path, sync::Arc};

use renoa_agent::{AgentEvent, AgentEventSink, BoxFuture, ContentBlock, ToolCall};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    AgentCreateRequest, AgentCreationOrigin, AgentCreator, AgentPresetId, AgentSession, FeedItem,
    FeedKind, HostFeed, LocalTurnOutcome, ModelProvider, Speaker, TurnObservation, Urgency,
    host::{HostInitialization, LocalHost},
    plugins::host::{HostPluginId, state},
};

/// `ask` calls `ask_owner` twice in one response; `tell` calls
/// `notify_owner` and `today` calls `set_today`, each answering with its
/// result, prefixed `error: ` when it failed. `Yes` answers with the conversation the model received, one
/// `role: text` per message, each after a line holding `§`; any other prompt
/// answers `Noted.`.
const MODEL: &str = r#"
import { createHash } from "node:crypto";
const spec = JSON.stringify({id:"fixture"});
if (process.env.RENOA_MODEL_ACTION === "catalog") {
  console.log(JSON.stringify({ok:true,response:{models:[{id:"fixture",name:"Fixture",reasoning_levels:["high"],context_window_tokens:500000,model_spec:{id:"fixture"}}]}}));
} else if (process.env.RENOA_MODEL_ACTION === "describe") {
  console.log(JSON.stringify({ok:true,response:{context_window_tokens:500000,max_output_tokens:32768,model_spec:spec,model_binding_id:createHash("sha256").update(spec).digest("hex"),reasoning_level:"high"}}));
} else {
  let input=""; for await (const part of process.stdin) input+=part;
  const request=JSON.parse(input);
  const complete=(content,stop_reason="stop")=>console.log(JSON.stringify({event:"completed",response:{content,stop_reason,usage:{input:10,output:1,cache_read:0,cache_write:0},metadata:{api:"fixture",provider:"xai",model:"fixture"}}}));
  const say=text=>complete([{type:"text",text}]);
  const index=request.messages.findLastIndex(message=>message.role==="user");
  const prompt=request.messages[index].content[0].text;
  const results=request.messages.slice(index+1).filter(message=>message.role==="tool").map(message=>message.result);
  const ask={question:"Book the 6pm table?",choices:["Yes","No"],urgency:"soon"};
  if (prompt==="ask") complete([
    {type:"tool_call",id:"first",name:"ask_owner",arguments:ask},
    {type:"tool_call",id:"second",name:"ask_owner",arguments:{...ask,question:"And a cake?"}},
  ],"tool_use");
  else if (prompt==="tell") {
    const last=results.at(-1);
    if (!last) complete([{type:"tool_call",id:"tell",name:"notify_owner",arguments:{message:"The build failed twice.",urgency:"soon"}}],"tool_use");
    else say((last.is_error?"error: ":"")+last.content[0].text);
  } else if (prompt==="today") {
    const last=results.at(-1);
    if (!last) complete([{type:"tool_call",id:"today",name:"set_today",arguments:{sentence:"Your 3pm call moved to 4."}}],"tool_use");
    else say((last.is_error?"error: ":"")+last.content[0].text);
  } else if (prompt.startsWith("This is your background heartbeat")) {
    const fs=await import("node:fs");
    fs.writeFileSync(new URL("./last_heartbeat.json", import.meta.url), JSON.stringify(request));
    const last=results.at(-1);
    if (prompt.includes("fail-tool-nudge") && !last) {
      complete([{type:"tool_call",id:"hb-bad",name:"set_today",arguments:{sentence:""}}],"tool_use");
    } else if (prompt.includes("ask-owner-nudge") && !last) {
      complete([{type:"tool_call",id:"hb-ask",name:"ask_owner",arguments:ask}],"tool_use");
    } else if (prompt.includes("gmtest") && !last) {
      complete([{type:"tool_call",id:"hb-today",name:"set_today",arguments:{sentence:"Checked Gmail MCP; Illume demo still open."}}],"tool_use");
    } else {
      say("");
    }
  } else if (prompt!=="Yes") say("Noted.");
  else say(request.messages.map(message=>message.role+": "+(
    message.role==="tool" ? message.result.content[0].text
    : message.role==="user" ? message.content[0].text
    : message.content.map(part=>part.type==="text"?part.text:part.type==="tool_call"?part.name:"").join("|")
  )).join("\n§\n"));
}
"#;

const QUESTION: &str = "Book the 6pm table?\n- Yes\n- No";
const NOT_RUN: &str =
    "Not run: your turn ended when you asked the owner. Put everything you need into one question.";

struct Quiet;

impl AgentEventSink for Quiet {
    fn emit(&self, _: AgentEvent) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

fn host(root: &Path) -> LocalHost {
    fs::write(root.join("model.mjs"), MODEL).expect("model");
    fs::write(root.join("auth.sqlite"), "").expect("auth boundary");
    LocalHost::assemble(HostInitialization {
        data_directory: root.join("data"),
        bridge: root.join("model.mjs"),
        providers: vec![ModelProvider::Xai],
        initial_provider: ModelProvider::Xai,
        initial_model: "fixture".to_owned(),
        initial_reasoning: None,
        credential_store: root.join("auth.sqlite"),
        mcp_adapter: None,
        mcp_registry_adapter: None,
        shared_plugin_registry: None,
        global_skill_source: None,
        oauth_relay: None,
        code_mode: None,
        site_origin: None,
    })
    .expect("host")
}

async fn renoa(host: &LocalHost, root: &Path) -> (renoa_kernel::AgentId, Arc<AgentSession>) {
    let agent = host
        .create_agent(
            AgentCreator::System {
                component: "owner-fixture".to_owned(),
            },
            AgentCreationOrigin::Provisioning,
            AgentCreateRequest::from_preset(
                Uuid::new_v4(),
                AgentPresetId::new(crate::presets::APP_PRESET_ID).expect("preset"),
                "Renoa",
            )
            .with_instructions("Answer."),
            CancellationToken::new(),
        )
        .await
        .expect("agent")
        .id;
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let session = host
        .ensure_agent_session(agent, &workspace, Uuid::new_v4())
        .await
        .expect("session");
    (agent, session)
}

/// Admits a run now of an ordinary automation of `agent`, as of `at_ms`.
async fn ordinary_run(host: &LocalHost, agent: renoa_kernel::AgentId, at_ms: i64) -> Uuid {
    let digest = host
        .manage_automation(
            agent,
            Uuid::new_v4(),
            crate::AutomationMutation::Create {
                spec: crate::AutomationSpec {
                    agent_id: agent,
                    name: "Digest".to_owned(),
                    prompt: "Write the digest.".to_owned(),
                    schedule: crate::AutomationSchedule::Cron {
                        expression: "0 0 * * *".to_owned(),
                        timezone: "UTC".to_owned(),
                    },
                    enabled: false,
                    check: None,
                },
            },
            at_ms,
            CancellationToken::new(),
        )
        .await
        .expect("an ordinary automation");
    let run = Uuid::new_v4();
    host.manage_automation(
        agent,
        run,
        crate::AutomationMutation::RunNow { id: digest.id },
        at_ms,
        CancellationToken::new(),
    )
    .await
    .expect("its run");
    run
}

/// A second agent of the Host, Scout, and a session of its own.
async fn scout(host: &LocalHost, root: &Path) -> (Arc<AgentSession>, renoa_kernel::AgentId) {
    let agent = host
        .create_agent(
            AgentCreator::System {
                component: "owner-fixture".to_owned(),
            },
            AgentCreationOrigin::Provisioning,
            AgentCreateRequest::from_preset(
                Uuid::new_v4(),
                AgentPresetId::new(crate::presets::APP_PRESET_ID).expect("preset"),
                "Scout",
            )
            .with_instructions("Answer."),
            CancellationToken::new(),
        )
        .await
        .expect("agent")
        .id;
    let workspace = root.join("scout-workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let session = host
        .ensure_agent_session(agent, &workspace, Uuid::new_v4())
        .await
        .expect("session");
    (session, agent)
}

async fn turn(session: &AgentSession, speaker: Speaker, prompt: &str) -> LocalTurnOutcome {
    turn_as(session, Uuid::new_v4(), speaker, prompt).await
}

/// A turn under `command`, as a scheduled run's turn has the run's id.
async fn turn_as(
    session: &AgentSession,
    command: Uuid,
    speaker: Speaker,
    prompt: &str,
) -> LocalTurnOutcome {
    session
        .execute_turn_observed_with_cancellation(
            command,
            vec![ContentBlock::text(prompt)],
            TurnObservation::now().expect("observation"),
            Arc::new(Quiet),
            CancellationToken::new(),
            speaker,
        )
        .await
        .unwrap_or_else(|error| panic!("{prompt} failed: {error}"))
}

async fn say(session: &AgentSession, speaker: Speaker, prompt: &str) -> String {
    match turn(session, speaker, prompt).await {
        LocalTurnOutcome::Completed { output, .. } => output,
        other => panic!("{prompt} did not complete: {other:?}"),
    }
}

async fn items(root: &Path) -> Vec<FeedItem> {
    HostFeed::open(&root.join("data"))
        .expect("feed")
        .list(None)
        .await
        .expect("list")
        .items
}

#[tokio::test]
async fn an_ask_ends_the_turn_and_the_owners_next_message_answers_it() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let (_, session) = renoa(&host, root).await;
    let owner_id = Uuid::new_v4();
    let owner = Speaker::Principal(owner_id);

    assert_eq!(
        turn(&session, owner, "ask").await,
        LocalTurnOutcome::WaitingForInput {
            output: QUESTION.to_owned()
        }
    );
    let [asked] = items(root).await.try_into().expect("one item");
    assert_eq!(
        (asked.kind, asked.urgency, asked.done, asked.body.as_str()),
        (FeedKind::Ask, Urgency::Soon, false, "Book the 6pm table?")
    );
    assert_eq!(asked.choices, Some(vec!["Yes".to_owned(), "No".to_owned()]));
    assert_eq!(asked.subject_id, session.id().to_string());

    say(&session, Speaker::Guest, "Maybe later").await;
    say(&session, Speaker::Unidentified, "From unidentified surface").await;
    say(
        &session,
        Speaker::PeerAgent {
            principal: owner_id,
        },
        "Reply from another agent",
    )
    .await;
    assert!(
        !items(root).await[0].done,
        "a guest's or another agent's message is no answer"
    );

    let seen = say(&session, owner, "Yes").await;
    let messages: Vec<&str> = seen.split("\n§\n").collect();
    let call = messages
        .iter()
        .position(|message| *message == "assistant: ask_owner|ask_owner")
        .unwrap_or_else(|| panic!("the call is in history: {seen}"));
    assert_eq!(
        messages[call..call + 4],
        [
            "assistant: ask_owner|ask_owner",
            "tool: The owner has your question. Their answer comes as a new message.",
            &format!("tool: {NOT_RUN}"),
            &format!("assistant: {QUESTION}"),
        ],
        "{seen}"
    );
    assert_eq!(messages.last(), Some(&"user: Yes"));
    assert!(items(root).await[0].done, "the owner's message answers it");
}

#[tokio::test]
async fn an_update_reaches_the_feed_and_the_turn_goes_on() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let (_, session) = renoa(&host, root).await;

    assert_eq!(
        say(&session, Speaker::Principal(Uuid::new_v4()), "tell").await,
        "The owner will see this in their feed."
    );
    let [told] = items(root).await.try_into().expect("one item");
    assert_eq!(
        (told.kind, told.urgency, told.choices, told.body.as_str()),
        (
            FeedKind::Update,
            Urgency::Soon,
            None,
            "The build failed twice."
        )
    );
    assert_eq!(told.subject_id, session.id().to_string());
}

#[tokio::test]
async fn the_owner_tools_refuse_while_turned_off_and_for_a_guest() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let (agent, session) = renoa(&host, root).await;

    let guest = say(&session, Speaker::Guest, "tell").await;
    assert!(
        guest.starts_with("error: ") && guest.contains("guest"),
        "{guest}"
    );
    state::change(
        &host.config.database,
        agent,
        HostPluginId::Owner,
        false,
        "owner-off",
    )
    .expect("off");
    assert_eq!(
        say(&session, Speaker::Principal(Uuid::new_v4()), "tell").await,
        "error: notify_owner is turned off for this agent, so nothing was sent. Say it in your reply instead."
    );
    assert!(items(root).await.is_empty(), "nothing was sent");
}

/// A replayed call rewrites its item, and a failed write is an error the
/// model can act on, with nothing written.
#[tokio::test]
async fn a_replay_keeps_one_item_and_an_unsaved_ask_lets_the_turn_go_on() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let (agent, session) = renoa(&host, root).await;
    let bindings = |database: &Path| {
        crate::plugins::host::owner::bindings(crate::plugins::host::owner::OwnerTurn {
            database: database.to_path_buf(),
            agent,
            session: renoa_kernel::SessionId::from_uuid(session.id()),
            command: Some(renoa_kernel::CommandId::new()),
            workspace: root.to_path_buf(),
            principal: None,
            site_origin: None,
        })
    };
    let ask = |binding: &renoa_agent_loop::AgentToolBinding| {
        let tool = binding.tool();
        async move {
            renoa_agent::invoke_tool(
                Some(tool.as_ref()),
                ToolCall {
                    id: "call".to_owned(),
                    name: "ask_owner".to_owned(),
                    arguments: json!({"question": "Book it?", "urgency": "whenever"}),
                    namespace: None,
                    thought_signature: None,
                },
                CancellationToken::new(),
                None,
            )
            .await
            .expect("definite result")
        }
    };
    let [asking, ..] = bindings(&host.config.database);
    let first = ask(&asking).await;
    let second = ask(&asking).await;
    assert_eq!(first, second);
    assert!(!first.is_error);
    assert_eq!(items(root).await.len(), 1, "a replay writes no second item");

    let [unsaved, ..] = bindings(&root.join("missing.sqlite3"));
    let failed = ask(&unsaved).await;
    assert!(failed.is_error && failed.closing.is_none());
    assert_eq!(
        failed.content,
        vec![ContentBlock::text(
            "The question could not be saved, so nothing was sent and your turn continues. Try once more; if it fails again, tell the owner in your reply."
        )]
    );
}

/// Schema 48 admits `renoa.owner` and gives stored items an urgency.
#[tokio::test]
async fn schema_48_admits_the_owner_plugin_into_a_schema_47_catalog() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let (agent, session) = renoa(&host, root).await;
    let database = host.config.database.clone();
    let connection = rusqlite::Connection::open(&database).expect("catalog");
    crate::host::catalog::restore_schema_47(&connection);
    connection
        .execute_batch(
            "UPDATE host_metadata SET schema_version = 47 WHERE singleton = 1;
             PRAGMA user_version = 47;",
        )
        .expect("store schema 47");
    let refused = connection.execute(
        "INSERT INTO host_agent_builtin_plugins VALUES (?1, 'renoa.owner', 0)",
        [agent.to_string()],
    );
    assert!(refused.is_err(), "schema 47 knows no renoa.owner");
    connection
        .execute(
            "INSERT INTO host_feed_items(id, kind, agent_id, title, body, action, subject_id, created_at_ms)
             VALUES (?1, 'ability', ?2, 'Turned on Git', '', 'turn_off', 'renoa.git', 1)",
            [Uuid::new_v4().to_string(), agent.to_string()],
        )
        .expect("a schema 47 item");
    drop(connection);
    crate::host::catalog::initialize(&database).expect("upgrade schema 47");
    crate::host::catalog::initialize(&database).expect("reopen the upgraded catalog");

    state::change(&database, agent, HostPluginId::Owner, false, "owner-off").expect("off");
    state::change(&database, agent, HostPluginId::Owner, true, "owner-on").expect("on");
    say(&session, Speaker::Principal(Uuid::new_v4()), "tell").await;
    let [told, turned_on, stored] = items(root).await.try_into().expect("three items");
    assert_eq!(turned_on.kind, FeedKind::Ability);
    assert_eq!(
        (told.urgency, stored.urgency, stored.choices),
        (Urgency::Soon, Urgency::Whenever, None),
        "an upgrade leaves a stored item quiet"
    );
}

/// Deleting a conversation removes the asks and updates made in it: nothing
/// can answer them, and an open ask would wait forever.
#[tokio::test]
async fn deleting_a_conversation_removes_its_asks() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let (agent, session) = renoa(&host, root).await;
    let owner = Speaker::Principal(Uuid::new_v4());
    turn(&session, owner, "ask").await;
    say(&session, owner, "tell").await;
    assert_eq!(items(root).await.len(), 2);

    let id = session.id();
    drop(session);
    host.delete_session(agent, id).await.expect("deleted");
    assert!(items(root).await.is_empty(), "{:?}", items(root).await);
}

const HOUR_MS: i64 = 3_600_000;
const NOT_A_HEARTBEAT: &str = "set_today only works during your heartbeat, and this turn is not one. To tell the owner something now, use notify_owner.";

fn now_ms() -> i64 {
    TurnObservation::now().expect("now").unix_milliseconds()
}

/// The heartbeat trigger of `agent` as stored: its schedule and whether it
/// is on, or `None` while it has none.
fn heartbeat(host: &LocalHost, agent: renoa_kernel::AgentId) -> Option<(serde_json::Value, bool)> {
    let id = crate::plugins::host::triggers::automation_id(HostPluginId::Owner, agent);
    let db = rusqlite::Connection::open(&host.config.database).expect("catalog");
    rusqlite::OptionalExtension::optional(db.query_row(
        "SELECT schedule_json, enabled FROM host_automations WHERE id = ?1
         AND id IN (SELECT automation_id FROM host_plugin_triggers WHERE plugin_id = 'renoa.owner')",
        [id.to_string()],
        |row| {
            Ok((
                serde_json::from_str(&row.get::<_, String>(0)?).expect("schedule"),
                row.get(1)?,
            ))
        },
    ))
    .expect("trigger")
}

fn every(hours: u8) -> serde_json::Value {
    let zone = jiff::tz::TimeZone::try_system().unwrap_or(jiff::tz::TimeZone::UTC);
    json!({
        "kind": "cron",
        "expression": format!("0 8-22/{hours} * * *"),
        "timezone": zone.iana_name().unwrap_or("UTC"),
    })
}

/// No agent checks in until its setting says how often, in the hours of the
/// waking day, and none while `renoa.owner` is off for it. The scheduler
/// converges each change before it next admits a run.
#[tokio::test]
async fn a_heartbeat_follows_its_agents_setting_and_switch() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let (main, _) = renoa(&host, root).await;
    let (_, other) = scout(&host, root).await;
    let scheduler = host.automation_scheduler().expect("scheduler");
    let converge = || async { scheduler.next_run(now_ms(), false).await.expect("tick") };

    converge().await;
    assert_eq!(
        host.heartbeat_hours(main).await.expect("read"),
        Some(3),
        "main agent defaults to 3h heartbeat"
    );
    assert_eq!(
        heartbeat(&host, main),
        Some((every(3), true)),
        "main agent heartbeat is on by default"
    );
    assert_eq!(
        host.heartbeat_hours(other).await.expect("read other"),
        Some(0),
        "non-main agents default off"
    );
    assert_eq!(heartbeat(&host, other), None, "other off until set");

    let set = |agent, hours, operation| host.set_heartbeat_hours(agent, hours, operation);
    assert_eq!(set(main, 3, Uuid::new_v4()).await.expect("set"), Some(3));
    converge().await;
    assert_eq!(heartbeat(&host, main), Some((every(3), true)));
    assert_eq!(set(other, 6, Uuid::new_v4()).await.expect("set"), Some(6));
    let off = Uuid::new_v4();
    assert_eq!(set(main, 0, off).await.expect("off"), Some(0));
    assert_eq!(set(main, 0, off).await.expect("replay"), Some(0));
    assert!(matches!(
        set(main, 2, off).await,
        Err(crate::LocalHostError::Plugin(crate::PluginError::Conflict(
            _
        )))
    ));
    assert!(matches!(
        set(main, 25, Uuid::new_v4()).await,
        Err(crate::LocalHostError::Plugin(crate::PluginError::Invalid(
            _
        )))
    ));
    converge().await;
    assert_eq!(heartbeat(&host, main), Some((every(3), false)), "kept off");
    assert_eq!(heartbeat(&host, other), Some((every(6), true)));

    set(main, 2, Uuid::new_v4()).await.expect("on");
    state::change(
        &host.config.database,
        other,
        HostPluginId::Owner,
        false,
        "off",
    )
    .expect("switch off");
    converge().await;
    assert_eq!(heartbeat(&host, main), Some((every(2), true)));
    assert_eq!(heartbeat(&host, other), Some((every(6), false)));
    assert_eq!(
        host.heartbeat_hours(renoa_kernel::AgentId::new())
            .await
            .expect("read"),
        None
    );
}

/// A heartbeat's run goes to its agent, quiet, on a task of its own, with
/// the standing task; `set_today` refuses in any other turn, a run of the
/// agent's other automations and another agent's turn under the run's id
/// included, and sets the Today line in that one. `renoa.memory` is off, so
/// no nightly run is due before the heartbeat.
#[tokio::test]
async fn set_today_works_only_in_a_run_of_the_agents_heartbeat() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let (agent, session) = renoa(&host, root).await;
    let owner = Speaker::Principal(Uuid::new_v4());
    let today = || async {
        HostFeed::open(&root.join("data"))
            .expect("feed")
            .list(None)
            .await
            .expect("list")
            .today
    };

    assert_eq!(
        say(&session, owner, "today").await,
        format!("error: {NOT_A_HEARTBEAT}")
    );
    assert_eq!(today().await, "All quiet.");

    host.set_heartbeat_hours(agent, 1, Uuid::new_v4())
        .await
        .expect("turn the heartbeat on");
    state::change(
        &host.config.database,
        agent,
        HostPluginId::Memory,
        false,
        "memory-off",
    )
    .expect("no nightly run");
    let scheduler = host.automation_scheduler().expect("scheduler");
    let now = now_ms();
    scheduler.next_run(now, false).await.expect("converge");
    let id = crate::plugins::host::triggers::automation_id(HostPluginId::Owner, agent);
    let due_ms: i64 = rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .query_row(
            "SELECT next_due_ms FROM host_automations WHERE id = ?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .expect("the heartbeat is scheduled");
    assert!(due_ms > now && due_ms <= now + 11 * HOUR_MS, "{due_ms}");
    let due = scheduler
        .next_run(due_ms, false)
        .await
        .expect("tick")
        .expect("the heartbeat is due");
    assert_eq!(
        (
            due.run.automation_id,
            due.plugin,
            due.quiet,
            due.origin_session_id,
            due.origin_required
        ),
        (id, Some("renoa.owner"), true, None, false)
    );
    assert!(
        due.run.submission.contains("heartbeat"),
        "{}",
        due.run.submission
    );

    let digest_run = ordinary_run(&host, agent, due_ms).await;
    let refused = format!("error: {NOT_A_HEARTBEAT}");
    for (session, command, what) in [
        (&session, digest_run, "another automation's run"),
        (
            &scout(&host, root).await.0,
            due.run.id,
            "another agent under the run's id",
        ),
    ] {
        let LocalTurnOutcome::Completed { output, .. } =
            turn_as(session, command, owner, "today").await
        else {
            panic!("{what}: the turn completes");
        };
        assert_eq!(output, refused, "{what}");
    }
    assert_eq!(today().await, "All quiet.");

    let LocalTurnOutcome::Completed { output, .. } =
        turn_as(&session, due.run.id, owner, "today").await
    else {
        panic!("the heartbeat's turn completes");
    };
    assert_eq!(output, "The owner's home shows this line now.");
    assert_eq!(today().await, "Your 3pm call moved to 4.");
}

/// Schema 50 lets `renoa.owner` keep settings and triggers, and keeps every
/// stored setting, trigger and the reminder that refers to its trigger.
#[tokio::test]
async fn schema_50_lets_the_owner_plugin_keep_settings_and_triggers() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let (agent, _) = renoa(&host, root).await;
    host.set_heartbeat_hours(agent, 3, Uuid::new_v4())
        .await
        .expect("turn the heartbeat on");
    host.automation_scheduler()
        .expect("scheduler")
        .next_run(now_ms(), false)
        .await
        .expect("converge the nightly trigger and the heartbeat");
    assert!(heartbeat(&host, agent).is_some());
    let database = host.config.database.clone();
    let connection = rusqlite::Connection::open(&database).expect("catalog");
    let nightly = crate::plugins::host::triggers::automation_id(HostPluginId::Memory, agent);
    connection
        .execute(
            "INSERT INTO host_memory_reminders(automation_id, principal_id, item_id, due, attempt)
             VALUES (?1, ?2, 'item', '2026-11-03T09:00', 0)",
            [nightly.to_string(), Uuid::new_v4().to_string()],
        )
        .expect("a reminder that refers to a trigger");
    connection
        .execute(
            "INSERT INTO host_agent_plugin_settings VALUES (?1, 'renoa.time', '{\"timezone\":\"Asia/Seoul\"}')",
            [agent.to_string()],
        )
        .expect("a time setting");
    crate::host::catalog::restore_schema_49(&connection);
    connection
        .execute_batch(
            "UPDATE host_metadata SET schema_version = 49 WHERE singleton = 1;
             PRAGMA user_version = 49;",
        )
        .expect("store schema 49");
    let refused = connection.execute(
        "INSERT INTO host_agent_plugin_settings VALUES (?1, 'renoa.owner', '{}')",
        [agent.to_string()],
    );
    assert!(refused.is_err(), "schema 49 keeps no renoa.owner settings");
    assert_eq!(heartbeat(&host, agent), None);
    drop(connection);

    crate::host::catalog::initialize(&database).expect("upgrade schema 49");
    crate::host::catalog::initialize(&database).expect("reopen the upgraded catalog");
    let connection = rusqlite::Connection::open(&database).expect("catalog");
    let kept: (String, String, i64) = connection
        .query_row(
            "SELECT (SELECT settings_json FROM host_agent_plugin_settings WHERE plugin_id = 'renoa.time'),
                    (SELECT plugin_id FROM host_plugin_triggers WHERE automation_id = ?1),
                    (SELECT count(*) FROM host_memory_reminders WHERE automation_id = ?1)",
            [nightly.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("kept rows");
    assert_eq!(
        kept,
        (
            "{\"timezone\":\"Asia/Seoul\"}".to_owned(),
            "renoa.memory".to_owned(),
            1
        )
    );
    drop(connection);
    assert_eq!(
        host.set_heartbeat_hours(agent, 4, Uuid::new_v4())
            .await
            .expect("set"),
        Some(4)
    );
    host.automation_scheduler()
        .expect("scheduler")
        .next_run(now_ms(), false)
        .await
        .expect("converge");
    assert!(heartbeat(&host, agent).is_some_and(|(_, on)| on));
}

/// After 30 minutes of owner silence in the main chat, the one-shot idle
/// heartbeat arms, runs receipted inside that live chat (hidden from visible
/// chat history), receives live chat context + quiet/pending nudges + upcoming
/// reminders + Home feed state, marks quiet nudges fired on clean completion,
/// keeps deferred notify nudges live, and disarms until the owner chats again.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end idle heartbeat lifecycle: arm -> run receipted -> verify Mnem/feed/UI -> disarm -> re-arm"
)]
async fn idle_heartbeat_runs_receipted_in_main_chat_and_fires_quiet_nudges() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let (agent, session) = renoa(&host, root).await;
    let chat_ms = now_ms();
    // Pick a deterministic timezone where `chat_ms .. chat_ms + 30m` never
    // crosses a 3h waking steady heartbeat slot (08, 11, 14, 17, 20 local).
    let utc_hour = jiff::Timestamp::from_millisecond(chat_ms)
        .expect("ts")
        .to_zoned(jiff::tz::TimeZone::UTC)
        .hour();
    let tz_name = if matches!(utc_hour, 7 | 10 | 13 | 16 | 19) {
        "Etc/GMT-2"
    } else {
        "UTC"
    };
    crate::plugins::host::settings::configure(
        &host.config.database,
        agent,
        HostPluginId::Time,
        json!({"timezone": tz_name}),
        "tz-deterministic",
    )
    .expect("zone");
    let owner = Uuid::new_v4();
    let speaker = Speaker::Principal(owner);

    // Seed notebook with a quiet nudge (`gmtest`), a notify nudge (`illume-demo`),
    // and an upcoming timed reminder 4 hours from now.
    let zone = jiff::tz::TimeZone::get(tz_name).expect("zone");
    let local = |ms: i64| {
        jiff::Timestamp::from_millisecond(ms)
            .expect("ts")
            .to_zoned(zone.clone())
            .datetime()
    };
    let reminder_at = local(chat_ms + 4 * 3_600_000)
        .strftime("%Y-%m-%dT%H:%M")
        .to_string();
    let note_at = local(chat_ms - 2 * 3_600_000);
    let dream_at = local(chat_ms - 3_600_000);
    let notebook = crate::plugins::host::memory::fixtures::notebook(&root.join("data"), owner);
    let memory = mnem::memory::Memory::create(&notebook).expect("notebook");
    memory
        .note("Renoa", "Self-hosted Gmail MCP live", note_at)
        .expect("note 0");
    memory
        .note("Renoa", "Illume demo due soon", note_at)
        .expect("note 1");
    memory
        .note(
            "Renoa",
            &format!("Call dentist [at {reminder_at}]"),
            note_at,
        )
        .expect("note 2");
    let job = memory
        .dream_job(mnem::dream::Trigger::Compact, None, dream_at)
        .expect("dream job")
        .expect("due");
    memory
        .apply_dream(
            &job.id,
            mnem::model::Answer::Reply(
                "<reflection>Queue nudges.</reflection>\n<mind>\n## Durable\n## Active\n\
                    - Illume demo (#1)\n## Hunches\n## Nudges\n\
                    - gmtest | next session | - | Quietly verify Gmail MCP | MCP live (#0) | quiet\n\
                    - illume-demo | next session | - | Ask about demo | Demo due (#1) | notify\n</mind>\n"
                    .to_owned(),
            ),
            dream_at,
        )
        .expect("apply dream");

    // Owner chats now.
    let outcome = session
        .execute_turn_observed_with_cancellation(
            Uuid::new_v4(),
            vec![ContentBlock::text("Working on Illume backend right now")],
            TurnObservation::from_unix_milliseconds(chat_ms).expect("observation"),
            Arc::new(Quiet),
            CancellationToken::new(),
            speaker,
        )
        .await
        .expect("owner turn");
    assert!(matches!(outcome, LocalTurnOutcome::Completed { .. }));

    let last_activity_ms: i64 = rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .query_row(
            "SELECT max(last_activity_ms) FROM host_memory_conversations WHERE agent_id = ?1",
            [agent.to_string()],
            |row| row.get(0),
        )
        .expect("last_activity_ms");
    let scheduler = host.automation_scheduler().expect("scheduler");
    let idle_due_ms = last_activity_ms + 30 * 60_000;
    scheduler
        .next_run(last_activity_ms + 60_000, false)
        .await
        .expect("converge idle trigger");
    let idle_id = crate::plugins::host::owner::heartbeat::idle_id(agent);
    let stored_due: i64 = rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .query_row(
            "SELECT next_due_ms FROM host_automations WHERE id = ?1 AND enabled = 1",
            [idle_id.to_string()],
            |row| row.get(0),
        )
        .expect("idle check trigger is armed");
    assert_eq!(
        stored_due, idle_due_ms,
        "armed 30m after last owner message"
    );

    // Advance to idle_due_ms and drain until our idle heartbeat run is admitted.
    let mut idle_run = None;
    for _ in 0..5 {
        let Some(due) = scheduler.next_run(idle_due_ms, false).await.expect("tick") else {
            break;
        };
        if due.run.automation_id == idle_id {
            idle_run = Some(due);
            break;
        }
        let finished = scheduler
            .run_for_plugin(&host, &due, idle_due_ms)
            .await
            .expect("run earlier plugin trigger");
        scheduler
            .finish_plugin_run(finished, idle_due_ms)
            .await
            .expect("finish earlier plugin trigger");
    }
    let due = idle_run.expect("idle heartbeat admitted at +30m");
    assert_eq!(due.plugin, Some("renoa.owner"));

    // Run the heartbeat on the Host itself.
    let finished = scheduler
        .run_for_plugin(&host, &due, idle_due_ms)
        .await
        .expect("run heartbeat");
    assert_eq!(finished.status(), crate::RunStatus::Succeeded);
    scheduler
        .finish_plugin_run(finished, idle_due_ms)
        .await
        .expect("finish heartbeat");

    // 1. Heartbeat saw the live conversation, quiet nudge, pending notify nudge,
    //    upcoming reminder, and Home feed state.
    let recorded = fs::read_to_string(root.join("last_heartbeat.json")).expect("heartbeat request");
    assert!(
        recorded.contains("Working on Illume backend right now"),
        "heartbeat sees live main chat"
    );
    assert!(recorded.contains("<quiet_nudges>") && recorded.contains("gmtest"));
    assert!(recorded.contains("<pending_next_session_nudges>") && recorded.contains("illume-demo"));
    assert!(recorded.contains("<upcoming_timed_reminders>") && recorded.contains("Call dentist"));
    assert!(recorded.contains("<owner_feed_state>"));

    // 2. Heartbeat updated Home's Today line and stayed invisible in visible chat messages.
    let today = HostFeed::open(&root.join("data"))
        .expect("feed")
        .list(None)
        .await
        .expect("list")
        .today;
    assert_eq!(today, "Checked Gmail MCP; Illume demo still open.");
    let visible = session.history().expect("visible messages");
    assert!(
        !visible
            .iter()
            .any(|entry| format!("{:?}", entry.message).contains("background heartbeat")),
        "heartbeat must remain invisible in chat UI"
    );

    // 3. `gmtest` (quiet) was marked fired in Mnem; `illume-demo` (notify) stays live.
    let agenda = mnem::memory::Memory::open_read_only(&notebook)
        .expect("open")
        .agenda(local(idle_due_ms))
        .expect("agenda");
    assert!(
        !agenda.next_session.iter().any(|item| item.id == "gmtest"),
        "quiet nudge marked fired after clean heartbeat"
    );
    assert!(
        agenda
            .next_session
            .iter()
            .any(|item| item.id == "illume-demo"),
        "deferred notify nudge remains live"
    );

    // 4. Idle trigger disarms after running until a new owner message arrives.
    scheduler
        .next_run(idle_due_ms + 60_000, false)
        .await
        .expect("re-converge");
    let enabled: i64 = rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .query_row(
            "SELECT enabled FROM host_automations WHERE id = ?1",
            [idle_id.to_string()],
            |row| row.get(0),
        )
        .expect("idle row");
    assert_eq!(enabled, 0, "idle trigger disarms once checked");

    // 5. Next owner message re-arms the idle trigger 30m later.
    let next_chat_ms = idle_due_ms + 5 * 60_000;
    session
        .execute_turn_observed_with_cancellation(
            Uuid::new_v4(),
            vec![ContentBlock::text("Back at desk")],
            TurnObservation::from_unix_milliseconds(next_chat_ms).expect("observation"),
            Arc::new(Quiet),
            CancellationToken::new(),
            speaker,
        )
        .await
        .expect("second turn");
    let next_activity_ms: i64 = rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .query_row(
            "SELECT max(last_activity_ms) FROM host_memory_conversations WHERE agent_id = ?1",
            [agent.to_string()],
            |row| row.get(0),
        )
        .expect("next_activity_ms");
    scheduler
        .next_run(next_activity_ms + 60_000, false)
        .await
        .expect("re-arm idle");
    let rearmed: (i64, i64) = rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .query_row(
            "SELECT enabled, next_due_ms FROM host_automations WHERE id = ?1",
            [idle_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("re-armed row");
    assert_eq!(rearmed, (1, next_activity_ms + 30 * 60_000));

    // 6. A skipped steady heartbeat after `next_activity_ms` does NOT suppress the idle check.
    let steady_id = crate::plugins::host::owner::heartbeat::steady_id(agent);
    rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .execute(
            "INSERT INTO host_automation_runs(id, automation_id, agent_id, due_ms, admitted_at_ms, submission, output, status, finished_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?4, 'steady', 'Owner was active recently; skipped.', 'skipped', ?4)",
            rusqlite::params![
                Uuid::new_v4().to_string(),
                steady_id.to_string(),
                agent.to_string(),
                next_activity_ms + 5 * 60_000,
            ],
        )
        .expect("insert skipped steady run");
    scheduler
        .next_run(next_activity_ms + 6 * 60_000, false)
        .await
        .expect("re-converge after skipped steady");
    let still_armed: i64 = rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .query_row(
            "SELECT enabled FROM host_automations WHERE id = ?1",
            [idle_id.to_string()],
            |row| row.get(0),
        )
        .expect("idle stays armed");
    assert_eq!(
        still_armed, 1,
        "skipped steady heartbeat must not suppress idle check"
    );

    // 7. Changing heartbeat_hours via set_heartbeat_hours preserves custom
    //    idle_check_minutes AND replays idempotently under the same operation
    //    id even after idle_check_minutes changes again.
    crate::plugins::host::settings::configure(
        &host.config.database,
        agent,
        HostPluginId::Owner,
        json!({"heartbeat_hours": 3, "idle_check_minutes": 45}),
        "custom-idle",
    )
    .expect("set custom idle");
    let hours_op = Uuid::new_v4();
    host.set_heartbeat_hours(agent, 6, hours_op)
        .await
        .expect("update hours");
    let idle_after = crate::plugins::host::owner::heartbeat::idle_minutes(
        &rusqlite::Connection::open(&host.config.database).expect("db"),
        agent,
    )
    .expect("idle minutes");
    assert_eq!(
        idle_after, 45,
        "set_heartbeat_hours preserves idle_check_minutes"
    );
    crate::plugins::host::settings::configure(
        &host.config.database,
        agent,
        HostPluginId::Owner,
        json!({"heartbeat_hours": 6, "idle_check_minutes": 20}),
        "custom-idle-2",
    )
    .expect("update idle independently");
    assert_eq!(
        host.set_heartbeat_hours(agent, 6, hours_op)
            .await
            .expect("replay set_heartbeat_hours after idle change"),
        Some(6)
    );

    // 8. A second principal in `host_memory_conversations` disables the idle
    //    check so owner heartbeats never target another person's chat.
    rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .execute(
            "INSERT INTO host_memory_conversations
             (session_id, agent_id, principal_id, workspace, last_activity_ms, user_chars, range_since_ms, range_since_note)
             VALUES (?1, ?2, ?3, ?4, ?5, 10, NULL, 0)",
            rusqlite::params![
                Uuid::new_v4().to_string(),
                agent.to_string(),
                Uuid::new_v4().to_string(),
                root.join("workspace").display().to_string(),
                next_activity_ms + 10 * 60_000,
            ],
        )
        .expect("insert second principal row");
    scheduler
        .next_run(next_activity_ms + 11 * 60_000, false)
        .await
        .expect("re-converge multi-principal");
    let multi_enabled: i64 = rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .query_row(
            "SELECT enabled FROM host_automations WHERE id = ?1",
            [idle_id.to_string()],
            |row| row.get(0),
        )
        .expect("idle row");
    assert_eq!(
        multi_enabled, 0,
        "multi-principal host must not arm owner idle heartbeat"
    );
}

/// If a heartbeat froze its pin and was admitted before a simulated crash,
/// `close_stale` settles it cleanly with the frozen prompt and principal so
/// the owner's next message is never wedged by `CommandConflict` or
/// `UnfinishedOperation`, and retrying the run replays honestly without
/// re-running the model.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end crash pin lifecycle: freeze -> close_stale -> retry -> finish_plugin_run cleanup"
)]
async fn crashed_heartbeat_pin_closes_cleanly_before_next_user_turn_and_replays_on_retry() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let (agent, session) = renoa(&host, root).await;
    let owner = Uuid::new_v4();
    let speaker = Speaker::Principal(owner);

    let chat_ms = now_ms();
    session
        .execute_turn_observed_with_cancellation(
            Uuid::new_v4(),
            vec![ContentBlock::text("Hello")],
            TurnObservation::from_unix_milliseconds(chat_ms).expect("obs"),
            Arc::new(Quiet),
            CancellationToken::new(),
            speaker,
        )
        .await
        .expect("initial turn");

    // Simulate a heartbeat that froze its pin, ran to completion in the kernel,
    // and crashed before `finish_plugin_run` / pin removal.
    let run_id = Uuid::new_v4();
    let steady_id = crate::plugins::host::owner::heartbeat::steady_id(agent);
    // Admit the matching automation run row before freezing the pin (as the
    // scheduler always does in production), plus a second stale pin whose run
    // row was already pruned by retention.
    let scheduler = host.automation_scheduler().expect("scheduler");
    scheduler
        .next_run(chat_ms, false)
        .await
        .expect("converge steady automation");
    rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .execute(
            "INSERT INTO host_automation_runs(id, automation_id, agent_id, due_ms, admitted_at_ms, submission)
             VALUES (?1, ?2, ?3, ?4, ?4, 'steady')",
            rusqlite::params![run_id.to_string(), steady_id.to_string(), agent.to_string(), chat_ms],
        )
        .expect("insert pending run");

    let pruned_run_id = Uuid::new_v4();
    let prompt = "This is your background heartbeat: simulated crash recovery test.";
    let workspace = session.pass_ref().workspace;
    let pin_dir = host.home().path().join("state").join("heartbeat-inflight");
    fs::create_dir_all(&pin_dir).expect("pin dir");
    for id in [run_id, pruned_run_id] {
        fs::write(
            pin_dir.join(format!("{id}.json")),
            serde_json::to_vec(&json!({
                "run_id": id,
                "session_id": session.id(),
                "workspace": workspace,
                "principal": owner,
                "prompt": prompt,
                "local_now": "2026-11-28T12:00:00",
                "quiet_session_ids": [],
                "quiet_timed": [],
            }))
            .expect("encode pin"),
        )
        .expect("write pin");
    }

    // Admit and finish `run_id` directly in the session (as if before crash).
    let outcome = session
        .execute_heartbeat(run_id, prompt, Some(owner), CancellationToken::new())
        .await
        .expect("admit heartbeat");
    assert!(matches!(outcome, LocalTurnOutcome::Completed { .. }));

    // Owner sends a new message: `close_stale_background` closes the pending
    // pin once (`closed: true`), keeping it for scheduler retry, and removes
    // the stale pin whose catalog run was already pruned.
    let next = session
        .execute_turn_observed_with_cancellation(
            Uuid::new_v4(),
            vec![ContentBlock::text("Still here")],
            TurnObservation::from_unix_milliseconds(chat_ms + 60_000).expect("obs"),
            Arc::new(Quiet),
            CancellationToken::new(),
            speaker,
        )
        .await
        .expect("owner turn after simulated crash");
    assert!(matches!(next, LocalTurnOutcome::Completed { .. }));
    assert!(
        !pin_dir.join(format!("{pruned_run_id}.json")).exists(),
        "pin with no pending catalog row (finished or pruned) is cleaned up"
    );
    let pin_after_close: serde_json::Value = serde_json::from_slice(
        &fs::read(pin_dir.join(format!("{run_id}.json"))).expect("pin kept for retry"),
    )
    .expect("decode pin");
    assert_eq!(pin_after_close["closed"], json!(true));

    // Scheduler retries the run even though `now_ms` has moved on: resumes the
    // frozen pin honestly without `CommandConflict`. The pin remains until
    // `finish_plugin_run` commits the result to SQLite.
    let fake_run = crate::AutomationRun {
        sequence: 1,
        id: run_id,
        automation_id: steady_id,
        agent_id: agent,
        due_ms: chat_ms,
        admitted_at_ms: chat_ms,
        submission: "steady".to_owned(),
        result: None,
    };
    let ended = crate::plugins::host::owner::heartbeat::run(&host, &fake_run, chat_ms + 90_000)
        .await
        .expect("replay frozen heartbeat");
    assert_eq!(ended.status, crate::RunStatus::Succeeded);
    assert!(
        pin_dir.join(format!("{run_id}.json")).exists(),
        "pin stays on disk until finish_plugin_run commits"
    );

    let due = crate::ScheduledRun {
        run: fake_run,
        origin_session_id: None,
        origin_required: false,
        quiet: true,
        plugin: Some("renoa.owner"),
    };
    let finished = scheduler
        .run_for_plugin(&host, &due, chat_ms + 90_000)
        .await
        .expect("replay via scheduler");
    scheduler
        .finish_plugin_run(finished, chat_ms + 90_000)
        .await
        .expect("commit run and remove pin");
    assert!(
        !pin_dir.join(format!("{run_id}.json")).exists(),
        "frozen pin is cleaned up after finish_plugin_run commits"
    );
}

/// Quiet nudges must NOT be marked fired in Mnem when a heartbeat had a failed
/// tool call or stopped early on `ask_owner` (`WaitingForInput`).
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "verifies quiet nudges remain live across both tool failure and ask_owner WaitingForInput"
)]
async fn heartbeat_preserves_quiet_nudges_on_tool_failure_and_ask_owner() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let (agent, session) = renoa(&host, root).await;
    let owner = Uuid::new_v4();
    let speaker = Speaker::Principal(owner);

    let chat_ms = now_ms();
    let utc = jiff::tz::TimeZone::UTC;
    let local = |ms: i64| {
        jiff::Timestamp::from_millisecond(ms)
            .expect("ts")
            .to_zoned(utc.clone())
            .datetime()
    };
    let note_at = local(chat_ms - 2 * 3_600_000);
    let dream_at = local(chat_ms - 3_600_000);
    let notebook = crate::plugins::host::memory::fixtures::notebook(&root.join("data"), owner);
    let memory = mnem::memory::Memory::create(&notebook).expect("notebook");
    memory
        .note("Renoa", "Check auth token", note_at)
        .expect("note 0");
    memory
        .note("Renoa", "Ask before deleting old branch", note_at)
        .expect("note 1");
    let job = memory
        .dream_job(mnem::dream::Trigger::Compact, None, dream_at)
        .expect("dream job")
        .expect("due");
    memory
        .apply_dream(
            &job.id,
            mnem::model::Answer::Reply(
                "<reflection>Queue two quiet nudges.</reflection>\n<mind>\n## Durable\n## Active\n\
                 ## Hunches\n## Nudges\n\
                 - fail-tool-nudge | next session | - | Run a tool that fails | Auth (#0) | quiet\n\
                 - ask-owner-nudge | next session | - | Ask owner | Branch (#1) | quiet\n</mind>\n"
                    .to_owned(),
            ),
            dream_at,
        )
        .expect("apply dream");

    // Seed conversation for `owner`.
    session
        .execute_turn_observed_with_cancellation(
            Uuid::new_v4(),
            vec![ContentBlock::text("Hello")],
            TurnObservation::from_unix_milliseconds(chat_ms).expect("obs"),
            Arc::new(Quiet),
            CancellationToken::new(),
            speaker,
        )
        .await
        .expect("seed turn");
    let last_activity_ms: i64 = rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .query_row(
            "SELECT max(last_activity_ms) FROM host_memory_conversations WHERE agent_id = ?1",
            [agent.to_string()],
            |row| row.get(0),
        )
        .expect("last_activity_ms");
    let steady_id = crate::plugins::host::owner::heartbeat::steady_id(agent);
    let run_at_ms = last_activity_ms + 20 * 60_000;

    // Case 1: Heartbeat hits a failed tool call (`fail-tool-nudge`).
    let run_fail = crate::AutomationRun {
        sequence: 1,
        id: Uuid::new_v4(),
        automation_id: steady_id,
        agent_id: agent,
        due_ms: run_at_ms,
        admitted_at_ms: run_at_ms,
        submission: "steady".to_owned(),
        result: None,
    };
    let ended_fail = crate::plugins::host::owner::heartbeat::run(&host, &run_fail, run_at_ms)
        .await
        .expect("run failing-tool heartbeat");
    assert_eq!(ended_fail.status, crate::RunStatus::Succeeded);
    assert_eq!(ended_fail.failed_tool_calls, Some(1));
    crate::plugins::host::owner::heartbeat::remove_pin(host.home().path(), run_fail.id);

    let agenda_after_fail = mnem::memory::Memory::open_read_only(&notebook)
        .expect("open")
        .agenda(local(run_at_ms))
        .expect("agenda");
    assert!(
        agenda_after_fail
            .next_session
            .iter()
            .any(|item| item.id == "fail-tool-nudge"),
        "quiet nudge must NOT be burned when a tool fails"
    );

    // Dismiss `fail-tool-nudge` so the next heartbeat triggers `ask-owner-nudge`.
    memory
        .record_fired("fail-tool-nudge", None, local(run_at_ms))
        .expect("dismiss first");

    // Case 2: Heartbeat stops on `ask_owner` (`WaitingForInput`).
    let run_ask = crate::AutomationRun {
        sequence: 2,
        id: Uuid::new_v4(),
        automation_id: steady_id,
        agent_id: agent,
        due_ms: run_at_ms + 60_000,
        admitted_at_ms: run_at_ms + 60_000,
        submission: "steady".to_owned(),
        result: None,
    };
    let ended_ask =
        crate::plugins::host::owner::heartbeat::run(&host, &run_ask, run_at_ms + 60_000)
            .await
            .expect("run ask_owner heartbeat");
    assert_eq!(ended_ask.status, crate::RunStatus::Succeeded);
    crate::plugins::host::owner::heartbeat::remove_pin(host.home().path(), run_ask.id);

    let agenda_after_ask = mnem::memory::Memory::open_read_only(&notebook)
        .expect("open")
        .agenda(local(run_at_ms + 60_000))
        .expect("agenda");
    assert!(
        agenda_after_ask
            .next_session
            .iter()
            .any(|item| item.id == "ask-owner-nudge"),
        "quiet nudge must NOT be burned when heartbeat pauses on ask_owner"
    );
}
