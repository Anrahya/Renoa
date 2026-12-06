//! `renoa.memory` through real agent sessions: whose notebook a turn reads and
//! writes, and the `MIND.md` block its system prompt carries.

use std::{fs, path::Path, sync::Arc};

use renoa_agent::{AgentEvent, AgentEventSink, BoxFuture, ContentBlock};
use renoa_kernel::EffectRecovery;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    AgentCreateRequest, AgentCreationOrigin, AgentCreator, AgentPresetId, AgentSession,
    LocalHostError, LocalTurnOutcome, ModelProvider, Speaker, TurnObservation,
    host::{HostInitialization, LocalHost},
    plugins::host::{HostPluginId, memory::fixtures, settings, state},
    speaker::ToolAccess,
};

/// `note: <text>`, `recall: <pattern>` and `zoom: <block>` call that memory
/// tool through plugin discovery and answer with its result, prefixed `error: `
/// when it failed; `direct: <text>` calls the resident `memory_note` itself.
/// `tools` answers with the model's tool names, sorted, comma-separated.
/// `prompt` answers with the whole system prompt, `context`
/// with the user message as the model received it, and `show`
/// with its `<session_context>` element or `none`; `show` hangs after writing
/// `started` beside this file while a `hang` file is there.
const MODEL: &str = r#"
import { createHash } from "node:crypto";
import { existsSync, writeFileSync } from "node:fs";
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
  const call=(id,name,args)=>complete([{type:"tool_call",id,name,arguments:args}],"tool_use");
  const index=request.messages.findLastIndex(message=>message.role==="user");
  const prompt=request.messages[index].content[0].text;
  const results=request.messages.slice(index+1).filter(message=>message.role==="tool").map(message=>message.result);
  const verb=prompt.split(": ")[0];
  const tools={note:["memory_note","text"],recall:["memory_recall","pattern"],zoom:["memory_zoom","block"]};
  if (prompt==="prompt") say(request.system_prompt);
  else if (prompt==="tools") say(request.tools.map(tool=>tool.name).sort().join(","));
  else if (verb==="direct") {
    const last=results.at(-1);
    if (!last) call("direct","memory_note",{text:prompt.slice(verb.length+2)});
    else say((last.is_error?"error: ":"")+last.content[0].text);
  } else if (verb==="nudge") {
    const last=results.at(-1);
    if (!last) call("nudge","memory_nudge",{id:prompt.slice(verb.length+2)});
    else say((last.is_error?"error: ":"")+last.content[0].text);
  } else if (prompt==="context") say(JSON.stringify(request.messages[index].content));
  else if (prompt==="show") {
    if (existsSync(new URL("./hang", import.meta.url))) {
      writeFileSync(new URL("./started", import.meta.url), "");
      setInterval(()=>{}, 1000);
    } else say(request.system_prompt.match(/<session_context>[\s\S]*<\/session_context>/)?.[0] ?? "none");
  } else if (tools[verb]) {
    const [name,field]=tools[verb];
    const last=results.at(-1);
    if (!last) call("search","plugin_search",{query:name});
    else if (last.is_error) say("error: "+last.content[0].text);
    else if (last.name==="plugin_search") {
      const value=JSON.parse(last.content[0].text);
      const match=value.tool_matches?.find(tool=>tool.name===name) ?? value.tools?.[0];
      if (!match.input_schema) call("schema","plugin_search",{references:[match.reference]});
      else call("run","tool_execute",{reference:match.reference,arguments:{[field]:prompt.slice(verb.length+2)}});
    } else say(last.content[0].text);
  } else say("unknown prompt");
}
"#;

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

async fn agent(host: &LocalHost, preset: &str, name: &str) -> renoa_kernel::AgentId {
    host.create_agent(
        AgentCreator::System {
            component: "memory-fixture".to_owned(),
        },
        AgentCreationOrigin::Provisioning,
        AgentCreateRequest::from_preset(
            Uuid::new_v4(),
            AgentPresetId::new(preset).expect("preset"),
            name,
        )
        .with_instructions("Answer."),
        CancellationToken::new(),
    )
    .await
    .expect("agent")
    .id
}

async fn session(host: &LocalHost, root: &Path, agent: renoa_kernel::AgentId) -> Arc<AgentSession> {
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    host.ensure_agent_session(agent, &workspace, Uuid::new_v4())
        .await
        .expect("session")
}

async fn turn(
    session: &AgentSession,
    command: Uuid,
    speaker: Speaker,
    prompt: &str,
) -> Result<LocalTurnOutcome, LocalHostError> {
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
}

async fn say(session: &AgentSession, speaker: Speaker, prompt: &str) -> String {
    match turn(session, Uuid::new_v4(), speaker, prompt)
        .await
        .unwrap_or_else(|error| panic!("{prompt} failed: {error}"))
    {
        LocalTurnOutcome::Completed { output, .. } => output,
        other => panic!("{prompt} did not complete: {other:?}"),
    }
}

fn data(root: &Path) -> std::path::PathBuf {
    root.join("data")
}

fn notes(output: &str) -> Vec<Value> {
    let value: Value = serde_json::from_str(output).unwrap_or_else(|_| panic!("{output}"));
    value["notes"].as_array().expect("notes").clone()
}

#[tokio::test]
async fn a_persons_notes_are_shared_by_every_agent_that_talks_to_them_and_no_one_else() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let arcee = session(
        &host,
        root,
        agent(&host, crate::presets::APP_PRESET_ID, "Arcee").await,
    )
    .await;
    let scout = session(
        &host,
        root,
        agent(&host, crate::presets::GENERAL_PRESET_ID, "[Scout]").await,
    )
    .await;
    let ravi_id = Uuid::new_v4();
    let (asha, ravi) = (
        Speaker::Principal(Uuid::new_v4()),
        Speaker::Principal(ravi_id),
    );

    let written: Value = serde_json::from_str(
        &say(
            &arcee,
            asha,
            "note: Dentist on Friday at 10 [on 2026-11-06]",
        )
        .await,
    )
    .expect("note result");
    assert_eq!(written, json!({"id": 0}));
    let seen = notes(&say(&scout, asha, "recall: dentist").await);
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0]["author"], "Arcee");
    assert_eq!(seen[0]["text"], "Dentist on Friday at 10 [on 2026-11-06]");
    assert_eq!(seen[0]["happened"], "2026-11-06");
    say(&scout, asha, "note: [updates #0] Dentist moved to Monday").await;
    let corrected = notes(&say(&arcee, asha, "recall: dentist").await);
    assert_eq!(corrected[0]["superseded_by"], 1);
    assert_eq!(
        corrected[1]["author"], "Scout",
        "a bracketed name signs without brackets"
    );
    let zoomed: Value = serde_json::from_str(&say(&arcee, asha, "zoom: 0-1").await).expect("zoom");
    assert_eq!(
        zoomed["entries"].as_array().map(Vec::len),
        Some(2),
        "{zoomed}"
    );

    assert!(
        notes(&say(&arcee, ravi, "recall: .").await).is_empty(),
        "Ravi has his own notebook"
    );
    assert!(
        !data(root).join("users").join(ravi_id.to_string()).exists(),
        "a read creates nothing"
    );
    assert!(
        say(&arcee, asha, "note: x [on 2026-02-30]")
            .await
            .starts_with("error: "),
        "Mnem's own check reaches the agent"
    );
}

#[tokio::test]
async fn a_guest_or_unidentified_turn_has_no_notebook_and_no_mind() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let owner = Uuid::new_v4();
    fixtures::dream(
        &fixtures::notebook(&data(root), owner),
        "Training for a 10k",
    );
    let arcee = session(
        &host,
        root,
        agent(&host, crate::presets::APP_PRESET_ID, "Arcee").await,
    )
    .await;
    assert_ne!(say(&arcee, Speaker::Principal(owner), "show").await, "none");

    for speaker in [Speaker::Unidentified, Speaker::Guest] {
        let refused = say(&arcee, speaker, "note: Lives on Mars").await;
        assert!(refused.starts_with("error: "), "{speaker:?}: {refused}");
        assert!(
            say(&arcee, speaker, "recall: .")
                .await
                .starts_with("error: ")
        );
        assert_eq!(
            say(&arcee, speaker, "show").await,
            "none",
            "{speaker:?} gets no MIND.md"
        );
    }
    let users: Vec<String> = fs::read_dir(data(root).join("users"))
        .expect("users")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(users, [owner.to_string()], "nothing was created for them");
    let refusal = say(&arcee, Speaker::Unidentified, "note: x").await;
    assert!(
        refusal.contains("No person is identified"),
        "the refusal says why: {refusal}"
    );
    assert!(
        refusal.contains("tell them you cannot keep notes for them here"),
        "and what to tell the person, as on Telegram and Slack: {refusal}"
    );
}

const RESIDENT_TOOLS: &str = "agent_documents,ask_owner,follow_up,library,memory_note,memory_nudge,memory_recall,memory_zoom,notify_owner,plugin_manage,plugin_search,set_today,share_file,stop_sharing,tool_execute";

/// An app agent sees the memory tools and `agent_documents` in its own tool
/// list, so it notes what a person says without searching first; the note
/// lands in the notebook search reaches. A plugin turned off keeps the list as
/// it was and refuses the call.
#[tokio::test]
async fn an_app_agent_notes_without_searching_and_a_plugin_turned_off_refuses_the_call() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let id = agent(&host, crate::presets::APP_PRESET_ID, "Renoa").await;
    let renoa = session(&host, root, id).await;
    let person = Speaker::Principal(Uuid::new_v4());
    assert_eq!(say(&renoa, person, "tools").await, RESIDENT_TOOLS);

    let written: Value =
        serde_json::from_str(&say(&renoa, person, "direct: Only buys 400 ml Cokes").await)
            .expect("note result");
    assert_eq!(written, json!({"id": 0}));
    let found = notes(&say(&renoa, person, "recall: cokes").await);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["text"], "Only buys 400 ml Cokes");
    assert_eq!(found[0]["author"], "Renoa");

    state::change(
        &host.config.database,
        id,
        HostPluginId::Memory,
        false,
        "memory-off",
    )
    .expect("off");
    assert_eq!(
        say(&renoa, person, "tools").await,
        RESIDENT_TOOLS,
        "the list does not follow the switch"
    );
    let refused = say(&renoa, person, "direct: Plans a day at a time").await;
    assert!(
        refused.starts_with("error: ")
            && refused.contains("renoa.memory is turned off")
            && refused.contains("plugin_manage enable_plugin"),
        "the refusal says why and the correct call: {refused}"
    );
    state::change(
        &host.config.database,
        id,
        HostPluginId::Memory,
        true,
        "memory-on",
    )
    .expect("on");
    assert_eq!(
        notes(&say(&renoa, person, "recall: .").await).len(),
        1,
        "the refused note was not written"
    );
}

/// What a command's manifest freezes of each tool: its name, revision and
/// recovery class.
fn frozen(
    bindings: &[renoa_agent_loop::AgentToolBinding],
) -> Vec<(String, String, EffectRecovery)> {
    bindings
        .iter()
        .map(|binding| {
            (
                binding.tool_name().to_owned(),
                binding.revision().to_owned(),
                binding.recovery(),
            )
        })
        .collect()
}

/// Resident bindings keep each tool's own recovery class, and turning their
/// plugins off leaves every frozen tool as it was.
#[tokio::test]
async fn resident_bindings_keep_their_recovery_and_ignore_the_plugin_switch() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let id = agent(&host, crate::presets::APP_PRESET_ID, "Renoa").await;
    let definition = host
        .resolve_definition(id)
        .await
        .expect("definition")
        .with_principal(Some(Uuid::new_v4()));
    let bindings = || {
        super::protocol_bindings(
            &host.config,
            &definition,
            root,
            renoa_kernel::SessionId::new(),
            None,
            ToolAccess::Granted,
            Vec::new(),
        )
        .expect("bindings")
    };
    let before = frozen(&bindings());
    let recovery: Vec<(&str, EffectRecovery)> = before
        .iter()
        .skip(3)
        .map(|(name, _, recovery)| (name.as_str(), *recovery))
        .collect();
    assert_eq!(
        recovery,
        [
            ("follow_up", EffectRecovery::SafeToReplay),
            ("agent_documents", EffectRecovery::SafeToReplay),
            ("memory_note", EffectRecovery::NeverReplay),
            ("memory_recall", EffectRecovery::SafeToReplay),
            ("memory_zoom", EffectRecovery::SafeToReplay),
            ("memory_nudge", EffectRecovery::SafeToReplay),
            ("ask_owner", EffectRecovery::SafeToReplay),
            ("notify_owner", EffectRecovery::SafeToReplay),
            ("set_today", EffectRecovery::SafeToReplay),
            ("share_file", EffectRecovery::SafeToReplay),
            ("stop_sharing", EffectRecovery::SafeToReplay),
            ("library", EffectRecovery::NeverReplay),
        ]
    );
    for plugin in [HostPluginId::Memory, HostPluginId::Documents] {
        state::change(&host.config.database, id, plugin, false, plugin.id()).expect("off");
    }
    assert_eq!(frozen(&bindings()), before);
}

/// A command whose plugins are turned off between its crash and its recovery
/// rebuilds the runtime the kernel froze, and completes.
#[tokio::test]
async fn a_command_recovered_after_its_plugins_are_turned_off_completes() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let id = agent(&host, crate::presets::APP_PRESET_ID, "Renoa").await;
    let renoa = session(&host, root, id).await;
    let person = Speaker::Principal(Uuid::new_v4());

    // The model call is in flight when the turn is dropped, as a crash leaves it.
    let command = Uuid::new_v4();
    let started = root.join("started");
    fs::write(root.join("hang"), "").expect("hang");
    tokio::select! {
        outcome = turn(&renoa, command, person, "show") => panic!("the turn did not hang: {outcome:?}"),
        () = appears(&started) => {}
    }
    fs::remove_file(root.join("hang")).expect("release");
    for plugin in [HostPluginId::Memory, HostPluginId::Documents] {
        state::change(&host.config.database, id, plugin, false, plugin.id()).expect("off");
    }

    let recovered = loop {
        match turn(&renoa, command, person, "show").await {
            Ok(LocalTurnOutcome::Completed { output, .. }) => break output,
            // The dropped model call releases the session once it is cleaned up.
            Err(error) if error.to_string().contains("active driver") => {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            other => panic!("the recovered command failed: {other:?}"),
        }
    };
    assert_eq!(recovered, "none");
}

/// The resident path grants nothing search did not. A turn with no person
/// lists no notebook tool. A guest's turn shares a person's conversation, so
/// it lists them, as every tool it refuses, and refuses the call.
#[tokio::test]
async fn a_turn_with_no_person_lists_no_memory_tool_and_a_guest_is_refused() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let renoa = session(
        &host,
        root,
        agent(&host, crate::presets::APP_PRESET_ID, "Renoa").await,
    )
    .await;
    assert_eq!(
        say(&renoa, Speaker::Unidentified, "tools").await,
        "agent_documents,ask_owner,follow_up,library,notify_owner,plugin_manage,plugin_search,set_today,share_file,stop_sharing,tool_execute"
    );
    assert_eq!(say(&renoa, Speaker::Guest, "tools").await, RESIDENT_TOOLS);
    let refused = say(&renoa, Speaker::Guest, "direct: Lives on Mars").await;
    assert!(
        refused.starts_with("error: ") && refused.contains("from a guest"),
        "{refused}"
    );
    let users = data(root).join("users");
    assert!(
        !users.exists() || fs::read_dir(&users).expect("users").next().is_none(),
        "no notebook was created"
    );
}

/// An agent keeping time in `zone`, with `renoa.time` off unless `clock`.
async fn zoned(
    host: &LocalHost,
    root: &Path,
    name: &str,
    zone: &str,
    clock: bool,
) -> Arc<AgentSession> {
    let id = agent(host, crate::presets::GENERAL_PRESET_ID, name).await;
    settings::configure(
        &host.config.database,
        id,
        HostPluginId::Time,
        json!({"timezone": zone}),
        name,
    )
    .expect("zone");
    if !clock {
        state::change(
            &host.config.database,
            id,
            HostPluginId::Time,
            false,
            "clock-off",
        )
        .expect("off");
    }
    session(host, root, id).await
}

/// `format` of the current time in `zone`.
fn now_in(zone: &str, format: &str) -> String {
    jiff::fmt::strtime::format(format, &jiff::Timestamp::now().in_tz(zone).expect("zone"))
        .expect("format")
}

#[tokio::test]
async fn notes_are_dated_in_the_main_agents_zone_whoever_writes_them() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let person = Speaker::Principal(Uuid::new_v4());
    // Twenty-five hours apart, so their dates always differ, and the Host
    // zone's date can match only one. The main agent, made first, takes the
    // other, so its date is neither the writer's nor the Host's.
    let host_today = jiff::Timestamp::now()
        .to_zoned(jiff::tz::TimeZone::try_system().unwrap_or(jiff::tz::TimeZone::UTC))
        .date()
        .to_string();
    let (main, other) = if now_in("Pacific/Kiritimati", "%Y-%m-%d") == host_today {
        ("Pacific/Pago_Pago", "Pacific/Kiritimati")
    } else {
        ("Pacific/Kiritimati", "Pacific/Pago_Pago")
    };
    let east = zoned(&host, root, "East", main, true).await;
    let west = zoned(&host, root, "West", other, true).await;
    let before = now_in(main, "%Y-%m-%d");
    say(&east, person, "note: Written by East").await;
    say(&west, person, "note: Written by West").await;
    let after = now_in(main, "%Y-%m-%d");
    let found = notes(&say(&west, person, "recall: written by").await);
    assert_eq!(found.len(), 2);
    for note in &found {
        let written = note["written"].as_str().expect("written");
        assert!(
            written == before || written == after,
            "{note} not in {before}..{after}, the main agent's dates"
        );
    }
}

#[tokio::test]
async fn a_host_with_agents_but_no_main_agent_keeps_the_notebook_in_the_host_zone() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let host_zone = jiff::tz::TimeZone::try_system().unwrap_or(jiff::tz::TimeZone::UTC);
    let agent_zone = if host_zone.iana_name() == Some("Pacific/Kiritimati") {
        "Pacific/Pago_Pago"
    } else {
        "Pacific/Kiritimati"
    };
    zoned(&host, root, "East", agent_zone, true).await;
    zoned(&host, root, "West", agent_zone, true).await;
    let catalog = rusqlite::Connection::open(&host.config.database).expect("catalog");
    catalog
        .execute("DELETE FROM host_main_agent", [])
        .expect("no main agent");
    let zone = crate::plugins::host::memory::notebook_zone(&catalog).expect("zone");
    let now = jiff::Timestamp::now();
    assert_eq!(
        (zone.iana_name(), zone.to_offset(now)),
        (host_zone.iana_name(), host_zone.to_offset(now)),
        "the Host zone, not any agent's {agent_zone}"
    );
}

#[tokio::test]
async fn an_agent_whose_clock_is_not_the_notebooks_is_told_the_notebooks_time() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let person = Speaker::Principal(Uuid::new_v4());
    let main = zoned(&host, root, "Arcee", "Asia/Kolkata", true).await;
    let helper = zoned(&host, root, "Helper", "UTC", true).await;
    let twin = zoned(&host, root, "Twin", "Asia/Kolkata", true).await;
    let clockless = zoned(&host, root, "Clockless", "Asia/Kolkata", false).await;
    let entry = "Memory times are in Asia/Kolkata; it is now ";

    let before = now_in("Asia/Kolkata", "%Y-%m-%d %H:%M");
    let told = say(&helper, person, "context").await;
    let after = now_in("Asia/Kolkata", "%Y-%m-%d %H:%M");
    let shown = told
        .split(entry)
        .nth(1)
        .and_then(|rest| rest.get(..16))
        .unwrap_or_else(|| panic!("the helper in UTC is told IST: {told}"));
    assert!(
        shown == before || shown == after,
        "{shown} is the time in Kolkata ({before}..{after})"
    );
    assert!(
        say(&clockless, person, "context").await.contains(entry),
        "an agent without a clock is told"
    );
    for (name, session) in [("the main agent", &main), ("a twin", &twin)] {
        let context = say(session, person, "context").await;
        assert!(
            !context.contains(entry),
            "{name} already shows it: {context}"
        );
    }
    assert!(
        !say(&helper, Speaker::Unidentified, "context")
            .await
            .contains(entry),
        "a turn with no person has no notebook"
    );
}

fn block_revision(block: &str) -> &str {
    block
        .split("revision=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or_else(|| panic!("no revision in {block}"))
}

fn skipped(host: &LocalHost, session: &AgentSession) -> Vec<String> {
    let trace = host
        .config
        .sessions
        .join(session.id().to_string())
        .join(crate::trace::TRACE_DATABASE);
    rusqlite::Connection::open(trace)
        .expect("trace")
        .prepare("SELECT payload_json FROM events WHERE kind = 'session_context_skipped'")
        .expect("query")
        .query_map([], |row| row.get(0))
        .expect("rows")
        .collect::<Result<_, _>>()
        .expect("payloads")
}

#[tokio::test]
async fn mind_enters_the_prompt_after_user_md_and_follows_its_revision() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let owner = Uuid::new_v4();
    let person = Speaker::Principal(owner);
    let id = agent(&host, crate::presets::APP_PRESET_ID, "Arcee").await;
    let arcee = session(&host, root, id).await;
    assert_eq!(
        say(&arcee, person, "show").await,
        "none",
        "no MIND.md, no block"
    );

    let notebook = fixtures::notebook(&data(root), owner);
    let first = fixtures::dream(&notebook, "Training for a 10k");
    let prompt = say(&arcee, person, "prompt").await;
    let (user, block) = (
        prompt.find("<user source=\"USER.md\"").expect("USER.md"),
        prompt.find("<session_context>").expect("block"),
    );
    assert!(user < block, "the block follows USER.md: {prompt}");
    let shown = say(&arcee, person, "show").await;
    assert_eq!(block_revision(&shown), first);
    assert!(shown.contains("Training for a 10k"), "{shown}");
    assert_eq!(
        say(&arcee, person, "show").await,
        shown,
        "an unchanged MIND.md keeps its bytes"
    );

    let second = fixtures::dream(&notebook, "Recovering from a sprain");
    assert_eq!(
        block_revision(&say(&arcee, person, "show").await),
        second,
        "a new revision reloads"
    );

    state::change(
        &host.config.database,
        id,
        HostPluginId::Memory,
        false,
        "memory-off",
    )
    .expect("off");
    assert_eq!(
        say(&arcee, person, "show").await,
        "none",
        "a disabled plugin adds no block"
    );
    state::change(
        &host.config.database,
        id,
        HostPluginId::Memory,
        true,
        "memory-on",
    )
    .expect("on");

    for largest in fixtures::largest_prose_minds() {
        fs::write(notebook.join("MIND.md"), largest).expect("the largest MIND.md");
        assert_ne!(
            say(&arcee, person, "show").await,
            "none",
            "the main agent's whole view of ordinary prose fits"
        );
    }
    fs::write(notebook.join("MIND.md"), fixtures::escaping_mind()).expect("an escaping MIND.md");
    assert_eq!(
        say(&arcee, person, "show").await,
        "none",
        "one that escapes past the bound is left out, and the turn runs"
    );

    fs::write(notebook.join("MIND.md"), "not a mind").expect("corrupt MIND.md");
    assert_eq!(
        say(&arcee, person, "show").await,
        "none",
        "the turn runs without the block"
    );
    let oversized = format!(
        "## Durable\n- {} (#0)\n## Active\n## Hunches\n## Nudges\n",
        "x".repeat(40_000)
    );
    fs::write(notebook.join("MIND.md"), oversized).expect("oversized MIND.md");
    assert_eq!(say(&arcee, person, "show").await, "none");
    let reports = skipped(&host, &arcee);
    assert_eq!(
        reports.len(),
        3,
        "escaping, corrupt, oversized: {reports:?}"
    );
    assert!(
        reports.iter().all(|report| report.contains("renoa.memory")),
        "{reports:?}"
    );
}

/// Waits until `path` exists, bounded so a broken fixture fails the test.
async fn appears(path: &Path) {
    for _ in 0..1_000 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("{} never appeared", path.display());
}

#[tokio::test]
async fn a_recovered_command_keeps_the_block_it_was_admitted_with() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let owner = Uuid::new_v4();
    let person = Speaker::Principal(owner);
    let arcee = session(
        &host,
        root,
        agent(&host, crate::presets::APP_PRESET_ID, "Arcee").await,
    )
    .await;
    let notebook = fixtures::notebook(&data(root), owner);
    let first = fixtures::dream(&notebook, "Training for a 10k");

    // The model call is in flight when the turn is dropped, as a crash leaves it.
    let command = Uuid::new_v4();
    let started = root.join("started");
    fs::write(root.join("hang"), "").expect("hang");
    tokio::select! {
        outcome = turn(&arcee, command, person, "show") => panic!("the turn did not hang: {outcome:?}"),
        () = appears(&started) => {}
    }
    fs::remove_file(root.join("hang")).expect("release");
    let second = fixtures::dream_with_nudge(
        &notebook,
        "Recovering from a sprain",
        Some("Ask about the ankle"),
    );
    // Arcee, made first, was the main agent; the owner names another.
    let scout = agent(&host, crate::presets::APP_PRESET_ID, "Scout").await;
    rusqlite::Connection::open(&host.config.database)
        .expect("catalog")
        .execute(
            "UPDATE host_main_agent SET agent_id = ?1, revision = revision + 1",
            [scout.to_string()],
        )
        .expect("a new main agent");
    assert_ne!(
        second,
        shared_revision(root, owner),
        "the main agent's view differs"
    );

    let recovered = loop {
        match turn(&arcee, command, person, "show").await {
            Ok(LocalTurnOutcome::Completed { output, .. }) => break output,
            // The dropped model call releases the session once it is cleaned up.
            Err(error) if error.to_string().contains("active driver") => {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            other => panic!("the recovered command failed: {other:?}"),
        }
    };
    assert_eq!(
        block_revision(&recovered),
        first,
        "the frozen prompt is rebuilt"
    );
    assert_eq!(
        block_revision(&say(&arcee, person, "show").await),
        shared_revision(root, owner),
        "the next command reloads, as an agent that is not the main one"
    );
}

/// The revision of the person's MIND.md as every agent but the main one sees
/// it: without its Nudges.
fn shared_revision(root: &Path, owner: Uuid) -> String {
    crate::plugins::host::memory::mind(&data(root), owner)
        .expect("mind")
        .expect("written")
        .without_nudges()
        .revision
}

#[tokio::test]
async fn only_the_main_agent_sees_the_nudges() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let owner = Uuid::new_v4();
    let person = Speaker::Principal(owner);
    // The first agent made on a Host is its main agent.
    let arcee = session(
        &host,
        root,
        agent(&host, crate::presets::APP_PRESET_ID, "Arcee").await,
    )
    .await;
    let scout = session(
        &host,
        root,
        agent(&host, crate::presets::APP_PRESET_ID, "Scout").await,
    )
    .await;
    let notebook = fixtures::notebook(&data(root), owner);
    let full = fixtures::dream_with_nudge(
        &notebook,
        "Training for a 10k",
        Some("Ask how the long run went"),
    );

    let main = say(&arcee, person, "show").await;
    assert_eq!(block_revision(&main), full);
    assert!(main.contains("Ask how the long run went"), "{main}");
    let handed = "mark it handled or dismissed with memory_nudge";
    assert!(
        main.contains(handed),
        "the main agent is told how nudges arrive"
    );
    let other = say(&scout, person, "show").await;
    assert!(other.contains("Training for a 10k"), "{other}");
    assert!(!other.contains("Ask how the long run went"), "{other}");
    assert!(!other.contains(handed), "{other}");
    assert_eq!(block_revision(&other), shared_revision(root, owner));

    fixtures::dream_with_nudge(&notebook, "Training for a 10k", Some("Suggest a rest day"));
    let changed = say(&arcee, person, "show").await;
    assert_ne!(
        block_revision(&changed),
        full,
        "the main agent's view moves"
    );
    assert!(changed.contains("Suggest a rest day"), "{changed}");
    assert_eq!(
        say(&scout, person, "show").await,
        other,
        "a nudge-only change leaves every other agent's block as it was"
    );
}

#[tokio::test]
async fn every_preset_starts_with_memory_and_schema_43_admits_it_for_existing_agents() {
    let directory = tempfile::tempdir().expect("directory");
    let host = host(directory.path());
    let database = host.config.database.clone();
    let mut agents = Vec::new();
    for preset in crate::presets::catalog() {
        let id = agent(&host, preset.id().as_str(), "Preset").await;
        assert!(
            state::enabled(&database, id, HostPluginId::Memory).expect("enabled"),
            "{}",
            preset.id().as_str()
        );
        agents.push(id);
    }

    let connection = rusqlite::Connection::open(&database).expect("catalog");
    crate::host::catalog::restore_schema_42(&connection);
    connection
        .execute_batch(
            "UPDATE host_metadata SET schema_version = 42 WHERE singleton = 1;
             PRAGMA user_version = 42;",
        )
        .expect("store schema 42");
    let refused = connection.execute(
        "INSERT INTO host_agent_builtin_plugins(agent_id, plugin_id, enabled) VALUES (?1, 'renoa.memory', 0)",
        [agents[0].to_string()],
    );
    assert!(refused.is_err(), "schema 42 does not know renoa.memory");
    let rows_before: i64 = connection
        .query_row(
            "SELECT count(*) FROM host_agent_builtin_plugins",
            [],
            |row| row.get(0),
        )
        .expect("rows");
    drop(connection);

    crate::host::catalog::initialize(&database).expect("upgrade schema 42");
    crate::host::catalog::initialize(&database).expect("reopen the upgraded catalog");
    let rows: i64 = rusqlite::Connection::open(&database)
        .expect("catalog")
        .query_row(
            "SELECT count(*) FROM host_agent_builtin_plugins",
            [],
            |row| row.get(0),
        )
        .expect("rows");
    assert_eq!(
        rows, rows_before,
        "every stored activation is kept, none added"
    );
    for id in &agents {
        assert!(state::enabled(&database, *id, HostPluginId::Memory).expect("enabled"));
    }
    let coding = agents
        .iter()
        .zip(crate::presets::catalog())
        .find(|(_, preset)| preset.id().as_str() == crate::presets::ALPHA_PRESET_ID)
        .map(|(id, _)| *id)
        .expect("the coding agent");
    assert!(
        !state::enabled(&database, coding, HostPluginId::Time).expect("time"),
        "renoa.time stays off"
    );
    state::change(
        &database,
        agents[0],
        HostPluginId::Memory,
        false,
        "memory-off",
    )
    .expect("the CHECK admits it");
}

/// Live `next_session` (`notify`) nudges surface in `message_context` on a
/// fresh return (first message of a chat or after >= 3h quiet), stay quiet
/// mid-conversation, remain live when deferred, and stop surfacing once the
/// model marks them handled with `memory_nudge`. Quiet `next_session` nudges
/// never surface in chat context.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end next_session nudge lifecycle: fresh return -> quiet mid-chat -> deferred resurface -> invalid id refusal -> idempotent memory_nudge -> time-off DuplicateSource check"
)]
async fn next_session_nudges_surface_on_fresh_return_and_stay_live_until_dismissed() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let owner = Uuid::new_v4();
    let person = Speaker::Principal(owner);
    let main = agent(&host, crate::presets::APP_PRESET_ID, "Renoa").await;
    let chat = session(&host, root, main).await;

    let notebook = fixtures::notebook(&data(root), owner);
    let memory = mnem::memory::Memory::create(&notebook).expect("notebook");
    let at = |s: &str| s.parse::<jiff::civil::DateTime>().expect("datetime");
    memory
        .note("Renoa", "Illume demo due soon", at("2026-11-28T10:00"))
        .expect("note 0");
    memory
        .note(
            "Renoa",
            "Self-hosted Gmail MCP live",
            at("2026-11-28T10:05"),
        )
        .expect("note 1");
    let job = memory
        .dream_job(mnem::dream::Trigger::Compact, None, at("2026-11-28T11:00"))
        .expect("dream job")
        .expect("due");
    let mind_reply = mnem::model::Answer::Reply(
        "<reflection>Keep nudges.</reflection>\n<mind>\n## Durable\n## Active\n\
            - Illume demo (#0)\n## Hunches\n## Nudges\n\
            - illume-demo | next session | - | Ask where the demo stands | Demo due (#0) | notify\n\
            - gmtest | next session | - | Test Gmail MCP quietly | MCP live (#1) | quiet\n</mind>\n"
            .to_owned(),
    );
    memory
        .apply_dream(&job.id, mind_reply, at("2026-11-28T11:00"))
        .expect("apply dream");

    let say_at = |at_ms: i64, text: &str| {
        let chat = Arc::clone(&chat);
        let text = text.to_owned();
        async move {
            let outcome = chat
                .execute_turn_observed_with_cancellation(
                    Uuid::new_v4(),
                    vec![ContentBlock::text(text)],
                    TurnObservation::from_unix_milliseconds(at_ms).expect("observation"),
                    Arc::new(Quiet),
                    CancellationToken::new(),
                    person,
                )
                .await
                .expect("turn");
            let LocalTurnOutcome::Completed { output, .. } = outcome else {
                panic!("expected completion, got {outcome:?}");
            };
            output
        }
    };

    let t0 = jiff::Timestamp::from_second(1_795_867_200)
        .expect("ts")
        .as_millisecond();
    // 1. First message of the chat: surfaces `illume-demo` (notify), not `gmtest` (quiet).
    let first = say_at(t0, "context").await;
    assert!(
        first.contains("illume-demo"),
        "first message surfaces notify nudge: {first}"
    );
    assert!(
        !first.contains("gmtest"),
        "quiet nudge must not surface in chat context: {first}"
    );

    // 2. Follow-up 10 minutes later: does not nag mid-conversation.
    let mid = say_at(t0 + 10 * 60_000, "context").await;
    assert!(
        !mid.contains("illume-demo"),
        "mid-conversation message stays quiet: {mid}"
    );

    // 3. Return 4 hours later: `illume-demo` is STILL live because it was deferred, not burned.
    let returned = say_at(t0 + 4 * 3_600_000, "context").await;
    assert!(
        returned.contains("illume-demo"),
        "deferred nudge resurfaces on next fresh return: {returned}"
    );

    // 4. Invalid / unknown nudge ids are refused, while valid `memory_nudge`
    //    records once and replays idempotently as `already_done`.
    let invalid = say_at(t0 + 4 * 3_600_000 + 30_000, "nudge: unknown-id").await;
    assert!(
        invalid.starts_with("error: "),
        "unknown nudge id must be refused: {invalid}"
    );
    let dismissed = say_at(t0 + 4 * 3_600_000 + 60_000, "nudge: illume-demo").await;
    assert!(
        dismissed.contains("\"status\":\"recorded\""),
        "first dismissal records it: {dismissed}"
    );
    let replayed = say_at(t0 + 4 * 3_600_000 + 90_000, "nudge: illume-demo").await;
    assert!(
        replayed.contains("\"status\":\"already_done\""),
        "second dismissal replays idempotently: {replayed}"
    );

    // 5. Return another 4 hours later: `illume-demo` no longer surfaces.
    let after = say_at(t0 + 9 * 3_600_000, "context").await;
    assert!(
        !after.contains("illume-demo"),
        "dismissed nudge no longer surfaces: {after}"
    );

    // 6. When `renoa.time` is disabled, both the notebook-zone entry AND a
    //    fresh `next_session` nudge coexist in TurnContext without DuplicateSource.
    state::change(
        &host.config.database,
        main,
        HostPluginId::Time,
        false,
        "time-off",
    )
    .expect("disable renoa.time");
    memory
        .note("Renoa", "Check backup disk", at("2026-11-28T10:15"))
        .expect("note 2");
    let job2 = memory
        .dream_job(mnem::dream::Trigger::Compact, None, at("2026-11-28T11:30"))
        .expect("dream job 2")
        .expect("due 2");
    memory
        .apply_dream(
            &job2.id,
            mnem::model::Answer::Reply(
                "<reflection>New nudge.</reflection>\n<mind>\n## Durable\n## Active\n\
                    - Disk (#2)\n## Hunches\n## Nudges\n\
                    - disk-check | next session | - | Ask about backup disk | Disk (#2) | notify\n</mind>\n"
                    .to_owned(),
            ),
            at("2026-11-28T11:30"),
        )
        .expect("apply dream 2");
    let both = say_at(t0 + 14 * 3_600_000, "context").await;
    assert!(
        both.contains("Memory times are in ") && both.contains("disk-check"),
        "zone hint and next_session nudge must both survive TurnContext: {both}"
    );

    // 7. A scheduled reminder run neither receives `next_session` nudges nor
    //    resets the 3-hour human-activity gap for the owner's next return.
    let reminder_auto = Uuid::new_v4();
    let reminder_cmd = Uuid::new_v4();
    let reminder_ms = t0 + 16 * 3_600_000 + 50 * 60_000;
    {
        let db = rusqlite::Connection::open(&host.config.database).expect("db");
        db.execute(
            "INSERT INTO host_automations
             (id, agent_id, name, prompt, schedule_json, enabled, revision, next_due_ms, origin_session_id)
             VALUES (?1, ?2, 'Reminder', 'ping', '{\"kind\":\"once\",\"at\":\"2026-11-29T04:00:00Z\"}', 1, 1, ?3, ?4)",
            rusqlite::params![
                reminder_auto.to_string(),
                main.to_string(),
                reminder_ms,
                chat.id().to_string(),
            ],
        )
        .expect("insert automation");
        db.execute(
            "INSERT INTO host_plugin_triggers (automation_id, plugin_id) VALUES (?1, 'renoa.memory')",
            [reminder_auto.to_string()],
        )
        .expect("insert plugin trigger");
        db.execute(
            "INSERT INTO host_memory_reminders
             (automation_id, principal_id, item_id, due, attempt)
             VALUES (?1, ?2, 'dentist', '2026-11-29T04:00', 0)",
            rusqlite::params![reminder_auto.to_string(), owner.to_string()],
        )
        .expect("insert reminder");
        db.execute(
            "INSERT INTO host_automation_runs
             (id, automation_id, agent_id, due_ms, admitted_at_ms, submission)
             VALUES (?1, ?2, ?3, ?4, ?4, 'ping')",
            rusqlite::params![
                reminder_cmd.to_string(),
                reminder_auto.to_string(),
                main.to_string(),
                reminder_ms,
            ],
        )
        .expect("insert reminder run");
    }
    let activity_before_reminder: i64 = rusqlite::Connection::open(&host.config.database)
        .expect("db")
        .query_row(
            "SELECT last_activity_ms FROM host_memory_conversations WHERE session_id = ?1",
            [chat.id().to_string()],
            |row| row.get(0),
        )
        .expect("activity before reminder");
    let reminder_out = match chat
        .execute_turn_observed_with_cancellation(
            reminder_cmd,
            vec![ContentBlock::text("context")],
            TurnObservation::from_unix_milliseconds(reminder_ms).expect("observation"),
            Arc::new(Quiet),
            CancellationToken::new(),
            person,
        )
        .await
        .expect("reminder turn")
    {
        LocalTurnOutcome::Completed { output, .. } => output,
        other => panic!("expected completion, got {other:?}"),
    };
    assert!(
        !reminder_out.contains("disk-check"),
        "scheduled reminder turn must not receive next_session nudges: {reminder_out}"
    );
    let activity_after_reminder: i64 = rusqlite::Connection::open(&host.config.database)
        .expect("db")
        .query_row(
            "SELECT last_activity_ms FROM host_memory_conversations WHERE session_id = ?1",
            [chat.id().to_string()],
            |row| row.get(0),
        )
        .expect("activity after reminder");
    assert_eq!(
        activity_after_reminder, activity_before_reminder,
        "scheduled reminder must not bump last_activity_ms"
    );
    // Owner returns 20 minutes after the reminder (3h10m after their previous
    // human message at t0 + 14h): `disk-check` must still surface!
    let after_reminder = say_at(t0 + 17 * 3_600_000 + 10 * 60_000, "context").await;
    assert!(
        after_reminder.contains("disk-check"),
        "intervening scheduled reminder must not reset 3h human return gap: {after_reminder}"
    );
}

/// A peer-agent turn inside a person's conversation (`Speaker::PeerAgent`)
/// keeps the exact same system prompt prefix (`USER.md` + `MIND.md`) and tool
/// list as a direct turn from that person (preserving the prompt cache and
/// allowing `memory_note`), while remaining distinct from direct human input:
/// it surfaces no `next_session` nudges and records no `host_memory_conversations`
/// human activity.
#[tokio::test]
async fn peer_agent_turn_shares_owner_context_and_tools_without_human_side_effects() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let owner = Uuid::new_v4();
    let main = agent(&host, crate::presets::APP_PRESET_ID, "Renoa").await;
    let chat = session(&host, root, main).await;

    let notebook = fixtures::notebook(&data(root), owner);
    let memory = mnem::memory::Memory::create(&notebook).expect("notebook");
    let at = |s: &str| s.parse::<jiff::civil::DateTime>().expect("datetime");
    memory
        .note(
            "Renoa",
            "Owner likes dark roast coffee",
            at("2026-11-28T10:00"),
        )
        .expect("note");
    let job = memory
        .dream_job(mnem::dream::Trigger::Compact, None, at("2026-11-28T11:00"))
        .expect("dream job")
        .expect("due");
    memory
        .apply_dream(
            &job.id,
            mnem::model::Answer::Reply(
                "<reflection>Keep.</reflection>\n<mind>\n## Durable\n- Dark roast coffee (#0)\n\
                 ## Active\n## Hunches\n## Nudges\n\
                 - coffee-check | next session | - | Ask about coffee beans | Dark roast (#0) | notify\n</mind>\n"
                    .to_owned(),
            ),
            at("2026-11-28T11:00"),
        )
        .expect("apply dream");

    let peer = Speaker::PeerAgent { principal: owner };
    // 1. Peer turn sees MIND.md, keeps identical system prompt & tool manifest,
    //    does NOT surface next_session nudges, and does NOT record human activity.
    let peer_prompt = say(&chat, peer, "prompt").await;
    let peer_tools = say(&chat, peer, "tools").await;
    let peer_context = say(&chat, peer, "context").await;
    assert!(
        peer_prompt.contains("Dark roast coffee"),
        "peer turn shares owner MIND.md: {peer_prompt}"
    );
    assert!(
        !peer_context.contains("coffee-check"),
        "peer turn must not surface owner next_session nudges: {peer_context}"
    );
    let conv_count: i64 = rusqlite::Connection::open(&host.config.database)
        .expect("db")
        .query_row(
            "SELECT count(*) FROM host_memory_conversations WHERE session_id = ?1",
            [chat.id().to_string()],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(
        conv_count, 0,
        "peer turn must not record human conversation activity"
    );

    // 2. Peer turn can write to the shared notebook with `memory_note`.
    let noted = say(&chat, peer, "direct: Media Centre found 3 shows").await;
    assert!(
        !noted.starts_with("error: "),
        "peer turn may write memory_note into shared notebook: {noted}"
    );

    // 3. Direct owner turn sees the exact same system prompt prefix and tool list.
    let owner_prompt = say(&chat, Speaker::Principal(owner), "prompt").await;
    let owner_tools = say(&chat, Speaker::Principal(owner), "tools").await;
    assert_eq!(
        peer_prompt, owner_prompt,
        "system prompt must stay identical across owner and peer turns for cache stability"
    );
    assert_eq!(
        peer_tools, owner_tools,
        "tool manifest must stay identical across owner and peer turns for cache stability"
    );
}

/// An intervening `Speaker::PeerAgent` turn neither blocks `next_session` nudges
/// on the owner's very first direct message nor resets the 3-hour silence gap
/// between two direct human turns.
#[tokio::test]
async fn peer_agent_turns_do_not_reset_owner_next_session_return_gap() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let owner = Uuid::new_v4();
    let main = agent(&host, crate::presets::APP_PRESET_ID, "Renoa").await;
    let chat = session(&host, root, main).await;

    let notebook = fixtures::notebook(&data(root), owner);
    let memory = mnem::memory::Memory::create(&notebook).expect("notebook");
    let at = |s: &str| s.parse::<jiff::civil::DateTime>().expect("datetime");
    memory
        .note("Renoa", "Check backup server", at("2026-11-28T10:00"))
        .expect("note");
    let job = memory
        .dream_job(mnem::dream::Trigger::Compact, None, at("2026-11-28T11:00"))
        .expect("dream job")
        .expect("due");
    memory
        .apply_dream(
            &job.id,
            mnem::model::Answer::Reply(
                "<reflection>Keep.</reflection>\n<mind>\n## Durable\n## Active\n\
                 - Backup server (#0)\n## Hunches\n## Nudges\n\
                 - backup-check | next session | - | Ask about backups | Backup (#0) | notify\n</mind>\n"
                    .to_owned(),
            ),
            at("2026-11-28T11:00"),
        )
        .expect("apply dream");

    let say_at = |ms: i64, speaker: Speaker, text: &str| {
        let chat = chat.clone();
        let text = text.to_owned();
        async move {
            match chat
                .execute_turn_observed_with_cancellation(
                    Uuid::new_v4(),
                    vec![ContentBlock::text(text)],
                    TurnObservation::from_unix_milliseconds(ms).expect("observation"),
                    Arc::new(Quiet),
                    CancellationToken::new(),
                    speaker,
                )
                .await
                .expect("turn")
            {
                LocalTurnOutcome::Completed { output, .. } => output,
                other => panic!("expected completion, got {other:?}"),
            }
        }
    };

    let t0 = 1_795_860_000_000_i64;
    let peer = Speaker::PeerAgent { principal: owner };
    let person = Speaker::Principal(owner);

    // 1. A peer turn arrives before the owner's very first direct message.
    let before_human = say_at(t0, peer, "context").await;
    assert!(!before_human.contains("backup-check"), "{before_human}");

    // 2. Owner arrives 5 minutes later: their first direct turn still surfaces the nudge.
    let first_human = say_at(t0 + 5 * 60_000, person, "context").await;
    assert!(
        first_human.contains("backup-check"),
        "peer turn before first direct turn must not suppress next_session nudge: {first_human}"
    );

    // 3. Intervening peer turn 2h50m after the owner's last direct turn.
    let intervening_peer = say_at(
        t0 + 5 * 60_000 + 2 * 3_600_000 + 50 * 60_000,
        peer,
        "context",
    )
    .await;
    assert!(
        !intervening_peer.contains("backup-check"),
        "{intervening_peer}"
    );

    // 4. Owner returns 20 minutes after the peer turn (3h10m after their previous
    //    direct message): the 3-hour human silence gap is preserved.
    let owner_return = say_at(
        t0 + 5 * 60_000 + 3 * 3_600_000 + 10 * 60_000,
        person,
        "context",
    )
    .await;
    assert!(
        owner_return.contains("backup-check"),
        "intervening peer turn must not reset 3h human return gap: {owner_return}"
    );
}

/// A follow-up user automation + peer turn does not reset the 3-hour human
/// gap, and promoting a secondary agent shortly after a recent human message
/// does not fire a premature `next_session` nudge.
#[tokio::test]
async fn nudge_gap_survives_automation_peer_and_main_agent_promotion() {
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    let host = host(root);
    let owner = Uuid::new_v4();
    let main = agent(&host, crate::presets::APP_PRESET_ID, "Renoa").await;
    let chat = session(&host, root, main).await;
    seed_backup_nudge(root, owner);

    let base = 1_795_860_000_000_i64;
    let peer = Speaker::PeerAgent { principal: owner };
    let person = Speaker::Principal(owner);

    // 1. Human at t=0, follow-up user automation at t=1h, peer reply at t=2h50m,
    //    human return at t=3h10m -> 3-hour gap from t=0 is preserved.
    let _initial = run_context_at(&chat, Uuid::new_v4(), base, person).await;
    let auto_id = Uuid::new_v4();
    let auto_cmd = Uuid::new_v4();
    let auto_ms = base + 3_600_000;
    {
        let db = rusqlite::Connection::open(&host.config.database).expect("db");
        db.execute(
            "INSERT INTO host_automations
             (id, agent_id, name, prompt, schedule_json, enabled, revision, next_due_ms, origin_session_id)
             VALUES (?1, ?2, 'Follow-up', 'ping', '{\"kind\":\"once\",\"at\":\"2026-11-29T04:00:00Z\"}', 1, 1, ?3, ?4)",
            rusqlite::params![
                auto_id.to_string(),
                main.to_string(),
                auto_ms,
                chat.id().to_string(),
            ],
        )
        .expect("insert automation");
        db.execute(
            "INSERT INTO host_automation_runs
             (id, automation_id, agent_id, due_ms, admitted_at_ms, submission)
             VALUES (?1, ?2, ?3, ?4, ?4, 'ping')",
            rusqlite::params![
                auto_cmd.to_string(),
                auto_id.to_string(),
                main.to_string(),
                auto_ms,
            ],
        )
        .expect("insert automation run");
    }
    let _auto = run_context_at(&chat, auto_cmd, auto_ms, person).await;
    let _peer_reply = run_context_at(
        &chat,
        Uuid::new_v4(),
        base + 2 * 3_600_000 + 50 * 60_000,
        peer,
    )
    .await;
    let returned = run_context_at(
        &chat,
        Uuid::new_v4(),
        base + 3 * 3_600_000 + 10 * 60_000,
        person,
    )
    .await;
    assert!(
        returned.contains("backup-check"),
        "automation + peer reply must not reset 3h human gap: {returned}"
    );

    // 2. Promoting a secondary agent to main 5 minutes after a human turn
    //    must not fire a premature next_session nudge.
    let secondary = agent(&host, crate::presets::APP_PRESET_ID, "Secondary").await;
    let secondary_chat = session(&host, root, secondary).await;
    let recent_ms = base + 4 * 3_600_000;
    let _before = run_context_at(&secondary_chat, Uuid::new_v4(), recent_ms, person).await;
    rusqlite::Connection::open(&host.config.database)
        .expect("db")
        .execute(
            "UPDATE host_main_agent SET agent_id = ?1, revision = revision + 1",
            [secondary.to_string()],
        )
        .expect("promote secondary to main");
    let after = run_context_at(
        &secondary_chat,
        Uuid::new_v4(),
        recent_ms + 5 * 60_000,
        person,
    )
    .await;
    assert!(
        !after.contains("backup-check"),
        "promoting a secondary agent 5m after a human turn must not fire premature nudge: {after}"
    );
}

fn seed_backup_nudge(root: &Path, owner: Uuid) {
    let notebook = fixtures::notebook(&data(root), owner);
    let memory = mnem::memory::Memory::create(&notebook).expect("notebook");
    let at = |s: &str| s.parse::<jiff::civil::DateTime>().expect("datetime");
    memory
        .note("Renoa", "Check backup server", at("2026-11-28T10:00"))
        .expect("note");
    let job = memory
        .dream_job(mnem::dream::Trigger::Compact, None, at("2026-11-28T11:00"))
        .expect("dream job")
        .expect("due");
    memory
        .apply_dream(
            &job.id,
            mnem::model::Answer::Reply(
                "<reflection>Keep.</reflection>\n<mind>\n## Durable\n## Active\n\
                 - Backup server (#0)\n## Hunches\n## Nudges\n\
                 - backup-check | next session | - | Ask about backups | Backup (#0) | notify\n</mind>\n"
                    .to_owned(),
            ),
            at("2026-11-28T11:00"),
        )
        .expect("apply dream");
}

async fn run_context_at(session: &AgentSession, cmd: Uuid, ms: i64, speaker: Speaker) -> String {
    match session
        .execute_turn_observed_with_cancellation(
            cmd,
            vec![ContentBlock::text("context")],
            TurnObservation::from_unix_milliseconds(ms).expect("observation"),
            Arc::new(Quiet),
            CancellationToken::new(),
            speaker,
        )
        .await
        .expect("turn")
    {
        LocalTurnOutcome::Completed { output, .. } => output,
        other => panic!("expected completion, got {other:?}"),
    }
}
