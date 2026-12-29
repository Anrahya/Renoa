//! Owner-only `/sonnet-medium`, `/model`, and `/reasoning` controls through the
//! real coordinator, node, and Host.

#[allow(
    dead_code,
    unused_imports,
    reason = "the shared node fixture exposes helpers used by the other node suites"
)]
mod support;

use std::{fs, path::PathBuf, sync::Arc, time::Duration};

use renoa_control::TaskSpec;
use renoa_local::{
    AgentCreateRequest, AgentCreationOrigin, AgentCreator, AgentPresetId, LocalHost,
    LocalHostAdapters, LocalModelConfiguration, ModelProvider,
};
use renoa_node::{NodeError, RenoaNode};
use renoa_protocol::{Author, CommandId, CommandInput, ExecutionEventKind, ExecutionTerminal};
use renoa_rcp_wire::{DeviceCredentials, TaskEvent, TaskEventKind, TaskId};
use tokio::{task::JoinHandle, time::timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use support::{
    Socket, TestSystem, agent_target, attach, attach_after, collect_through_terminal, stop_command,
    submit_input_when_node_is_online, submit_when_node_is_online, wait_for_path,
};

struct Running {
    shutdown: CancellationToken,
    task: JoinHandle<Result<(), NodeError>>,
}

impl Running {
    async fn stop(self) {
        self.shutdown.cancel();
        self.task
            .await
            .expect("node task")
            .expect("node stops cleanly");
    }
}

struct MultiProviderFixture {
    data: PathBuf,
    bridge: PathBuf,
    credentials: PathBuf,
    control_dir: PathBuf,
    stream_calls: PathBuf,
}

impl MultiProviderFixture {
    async fn install(system: &mut TestSystem) -> Self {
        let data = system.files.path().join("host");
        let control_dir = system.files.path().join("bridge-control");
        let bridge = system.files.path().join("multi-provider-bridge.mjs");
        let credentials = system.files.path().join("credentials.sqlite3");
        let stream_calls = control_dir.join("stream-calls.txt");
        fs::create_dir(&control_dir).expect("create bridge control directory");
        fs::write(
            &bridge,
            multi_provider_bridge_script(&control_dir, &stream_calls),
        )
        .expect("write multi-provider bridge");
        fs::write(&credentials, "").expect("write credential placeholder");
        let fixture = Self {
            data,
            bridge,
            credentials,
            control_dir,
            stream_calls,
        };
        let agent_id = fixture
            .host()
            .create_agent(
                AgentCreator::System {
                    component: "node-test".to_owned(),
                },
                AgentCreationOrigin::Provisioning,
                AgentCreateRequest::from_preset(
                    Uuid::new_v4(),
                    AgentPresetId::new("renoa.coding.alpha.v3").expect("alpha preset id"),
                    "Renoa",
                ),
                CancellationToken::new(),
            )
            .await
            .expect("provision agent")
            .id;
        system.target = agent_target(agent_id);
        system
            .coordinator
            .create_task(TaskSpec {
                task_id: system.task_id,
                principal_id: system.principal_id(),
                node_id: system.node_id(),
                target: system.target.clone(),
            })
            .await
            .expect("create task");
        fixture
    }

    fn host(&self) -> Arc<LocalHost> {
        Arc::new(
            LocalHost::new(
                &self.data,
                LocalModelConfiguration::new(
                    &self.bridge,
                    vec![ModelProvider::Xai, ModelProvider::Anthropic],
                    ModelProvider::Xai,
                    "fixture-model",
                    &self.credentials,
                ),
                LocalHostAdapters::default(),
            )
            .expect("assemble local Host"),
        )
    }

    fn stream_call_count(&self) -> usize {
        fs::read_to_string(&self.stream_calls).map_or(0, |contents| contents.lines().count())
    }

    fn fail_medium_describe(&self, enabled: bool) {
        let path = self.control_dir.join("fail-medium-describe");
        if enabled {
            fs::write(path, "1").expect("write fail-medium-describe marker");
        } else {
            let _ = fs::remove_file(path);
        }
    }

    fn hold_started(&self) -> PathBuf {
        self.control_dir.join("hold-started")
    }

    fn release_hold(&self) {
        fs::write(self.control_dir.join("hold-release"), "1").expect("write hold-release marker");
    }
}

fn start_node(
    system: &TestSystem,
    credentials: DeviceCredentials,
    fixture: &MultiProviderFixture,
) -> Running {
    let shutdown = CancellationToken::new();
    let node = RenoaNode::open(system.url.clone(), credentials, fixture.host())
        .expect("open execution node");
    Running {
        task: tokio::spawn(node.run(shutdown.clone())),
        shutdown,
    }
}

fn recorded(events: &[TaskEvent], command_id: CommandId) -> Vec<ExecutionEventKind> {
    events
        .iter()
        .filter_map(|event| match &event.kind {
            TaskEventKind::ExecutionEvent {
                command_id: cause,
                event,
            } if *cause == command_id => Some(event.kind.clone()),
            _ => None,
        })
        .collect()
}

async fn say(
    surface: &mut Socket,
    task_id: TaskId,
    text: &str,
) -> (Vec<ExecutionEventKind>, Option<u64>) {
    let command_id = CommandId::new();
    submit_when_node_is_online(surface, task_id, command_id, text).await;
    let events = collect_through_terminal(surface).await;
    let last_sequence = events.last().map(|event| event.sequence);
    (recorded(&events, command_id), last_sequence)
}

fn assistant_reply(events: &[ExecutionEventKind]) -> &str {
    events
        .iter()
        .find_map(|event| match event {
            ExecutionEventKind::AssistantMessage { text, note: false } => Some(text.as_str()),
            _ => None,
        })
        .expect("expected an assistant reply")
}

fn failure_reason(events: &[ExecutionEventKind]) -> &str {
    events
        .iter()
        .find_map(|event| match event {
            ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Failed { error },
            } => Some(error.as_str()),
            _ => None,
        })
        .expect("expected a failed terminal event")
}

fn multi_provider_bridge_script(
    control_dir: &std::path::Path,
    stream_calls: &std::path::Path,
) -> String {
    let control_dir = serde_json::to_string(&control_dir.to_string_lossy()).expect("encode path");
    let stream_calls = serde_json::to_string(&stream_calls.to_string_lossy()).expect("encode path");
    format!(
        r#"
import {{ appendFileSync, existsSync, writeFileSync }} from "node:fs";
import {{ join }} from "node:path";
import {{ createHash }} from "node:crypto";
let input = "";
for await (const chunk of process.stdin) input += chunk;
const action = process.env.RENOA_MODEL_ACTION;
const provider = process.env.RENOA_MODEL_PROVIDER;
const controlDir = {control_dir};
const streamCalls = {stream_calls};
const catalog = {{
  xai: [{{
    id: "fixture-model",
    name: "Fixture Model",
    reasoning_levels: ["high"],
    context_window_tokens: 100000,
    model_spec: {{ id: "fixture-model" }}
  }}],
  anthropic: [{{
    id: "claude-sonnet-5-6",
    name: "Claude Sonnet 5.6",
    reasoning_levels: ["low", "medium", "high", "xhigh", "max"],
    context_window_tokens: 200000,
    model_spec: {{ id: "claude-sonnet-5-6" }}
  }}]
}};
if (action === "catalog") {{
  const models = catalog[provider];
  if (!models) process.exit(2);
  process.stdout.write(JSON.stringify({{ ok: true, response: {{ models }} }}));
  process.exit(0);
}}
if (action === "describe") {{
  const spec = JSON.parse(process.env.RENOA_MODEL_SPEC);
  const entry = (catalog[provider] ?? []).find(model => model.id === spec.id);
  if (!entry) {{
    process.stderr.write(`unknown model ${{provider}}/${{spec.id}}`);
    process.exit(2);
  }}
  const reasoning = process.env.RENOA_MODEL_REASONING ?? entry.reasoning_levels[0];
  if (!entry.reasoning_levels.includes(reasoning)) {{
    process.stderr.write(`unsupported reasoning ${{reasoning}} for ${{spec.id}}`);
    process.exit(2);
  }}
  if (
    existsSync(join(controlDir, "fail-medium-describe")) &&
    provider === "anthropic" &&
    spec.id === "claude-sonnet-5-6" &&
    reasoning === "medium"
  ) {{
    process.stderr.write("injected describe failure for medium");
    process.exit(4);
  }}
  const modelSpec = JSON.stringify(entry.model_spec);
  process.stdout.write(JSON.stringify({{ ok: true, response: {{
    context_window_tokens: entry.context_window_tokens,
    max_output_tokens: 8192,
    model_spec: modelSpec,
    model_binding_id: createHash("sha256").update(modelSpec).digest("hex"),
    reasoning_level: reasoning
  }} }}));
  process.exit(0);
}}
if (action !== "stream") process.exit(2);
const spec = JSON.parse(process.env.RENOA_MODEL_SPEC);
const reasoning = process.env.RENOA_MODEL_REASONING;
const request = JSON.parse(input);
const user = request.messages.findLast(message => message.role === "user");
const prompt = user?.content.find(block => block.type === "text")?.text ?? "";
if (prompt === "Hold turn.") {{
  writeFileSync(join(controlDir, "hold-started"), "started");
  while (!existsSync(join(controlDir, "hold-release"))) {{
    await new Promise(resolve => setTimeout(resolve, 10));
  }}
}}
appendFileSync(streamCalls, `${{provider}}/${{spec.id}}@${{reasoning}}:${{prompt}}\n`);
process.stdout.write(JSON.stringify({{
  ok: true,
  response: {{
    content: [{{ type: "text", text: `running:${{provider}}/${{spec.id}}@${{reasoning}}:${{prompt}}` }}],
    stop_reason: "stop",
    usage: {{ input: 8, output: 4, cache_read: 0, cache_write: 0 }},
    metadata: {{ api: "test", provider, model: spec.id }}
  }}
}}));
"#
    )
}

#[tokio::test]
async fn sonnet_medium_switches_provider_model_and_reasoning_and_persists_across_restart() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = MultiProviderFixture::install(&mut system).await;
        let credentials = system.enroll_node().await;
        let node = start_node(&system, credentials.clone(), &fixture);
        let mut surface = system.connect_surface().await;
        attach(&mut surface, system.task_id).await;

        let (listed, _) = say(&mut surface, system.task_id, "/model").await;
        let list_text = assistant_reply(&listed);
        assert!(list_text.contains("Current model: Fixture Model (xai/fixture-model)"));
        assert!(list_text.contains("Claude Sonnet 5.6 — anthropic/claude-sonnet-5-6"));
        assert_eq!(fixture.stream_call_count(), 0, "/model must not call stream");

        let (switched, _) = say(&mut surface, system.task_id, "/sonnet-medium").await;
        assert_eq!(
            switched,
            vec![
                ExecutionEventKind::ExecutionStarted,
                ExecutionEventKind::AssistantMessage {
                    text: "Model set to Claude Sonnet 5.6 (anthropic/claude-sonnet-5-6).\nReasoning: Medium."
                        .to_owned(), note: false
                },
                ExecutionEventKind::ExecutionTerminated {
                    terminal: ExecutionTerminal::Completed,
                },
            ]
        );
        assert_eq!(
            fixture.stream_call_count(),
            0,
            "/sonnet-medium must not invoke the model stream"
        );

        let (reply, last_seq) = say(&mut surface, system.task_id, "Echo config.").await;
        assert_eq!(
            assistant_reply(&reply),
            "running:anthropic/claude-sonnet-5-6@medium:Echo config."
        );

        // Restart the node and confirm the persisted selection survives.
        node.stop().await;
        let restarted = start_node(&system, credentials, &fixture);
        let mut fresh_surface = system.connect_surface().await;
        let _ = attach_after(&mut fresh_surface, system.task_id, last_seq).await;

        let (after_restart, _) =
            say(&mut fresh_surface, system.task_id, "After restart.").await;
        assert_eq!(
            assistant_reply(&after_restart),
            "running:anthropic/claude-sonnet-5-6@medium:After restart."
        );

        restarted.stop().await;
        system.stop().await;
    })
    .await
    .expect("sonnet-medium test timed out");
}

#[tokio::test]
async fn rejected_model_and_reasoning_controls_leave_no_residue() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = MultiProviderFixture::install(&mut system).await;
        let node = start_node(&system, system.enroll_node().await, &fixture);
        let mut surface = system.connect_surface().await;
        attach(&mut surface, system.task_id).await;

        // Unsupported reasoning level paired with a valid target model must NOT
        // persist the model switch before failing.
        let (bad_combo, _) = say(
            &mut surface,
            system.task_id,
            "/model anthropic/claude-sonnet-5-6 off",
        )
        .await;
        assert!(
            failure_reason(&bad_combo).contains("does not support off reasoning"),
            "unexpected failure: {bad_combo:?}"
        );

        let (bad_model, _) = say(&mut surface, system.task_id, "/model unknown/model").await;
        assert!(
            failure_reason(&bad_model).contains("is not available"),
            "unexpected failure: {bad_model:?}"
        );

        let (bad_reasoning, _) = say(&mut surface, system.task_id, "/reasoning low").await;
        assert!(
            failure_reason(&bad_reasoning).contains("does not support low reasoning"),
            "unexpected failure: {bad_reasoning:?}"
        );

        let (bad_args, _) = say(&mut surface, system.task_id, "/sonnet-medium extra").await;
        assert!(
            failure_reason(&bad_args).contains("on its own"),
            "unexpected failure: {bad_args:?}"
        );

        let (reply, _) = say(&mut surface, system.task_id, "Still original.").await;
        assert_eq!(
            assistant_reply(&reply),
            "running:xai/fixture-model@high:Still original.",
            "failed model controls must leave the prior model and reasoning untouched"
        );

        node.stop().await;
        system.stop().await;
    })
    .await
    .expect("rejected model controls test timed out");
}

#[tokio::test]
async fn model_and_reasoning_commands_update_selection_independently() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = MultiProviderFixture::install(&mut system).await;
        let node = start_node(&system, system.enroll_node().await, &fixture);
        let mut surface = system.connect_surface().await;
        attach(&mut surface, system.task_id).await;

        let (switched, _) = say(
            &mut surface,
            system.task_id,
            "/model anthropic/claude-sonnet-5-6",
        )
        .await;
        assert!(assistant_reply(&switched).contains("Claude Sonnet 5.6"));
        assert!(assistant_reply(&switched).contains("Reasoning: High."));

        let (shown, _) = say(&mut surface, system.task_id, "/reasoning").await;
        let shown_text = assistant_reply(&shown);
        assert!(shown_text.contains("Current reasoning: High."));
        assert!(shown_text.contains("low, medium, high, xhigh, max"));

        let (updated, _) = say(&mut surface, system.task_id, "/reasoning low").await;
        assert_eq!(
            assistant_reply(&updated),
            "Reasoning changed to Low for Claude Sonnet 5.6."
        );

        let (reply, _) = say(&mut surface, system.task_id, "Check low.").await;
        assert_eq!(
            assistant_reply(&reply),
            "running:anthropic/claude-sonnet-5-6@low:Check low."
        );

        node.stop().await;
        system.stop().await;
    })
    .await
    .expect("independent model/reasoning test timed out");
}

#[tokio::test]
async fn guest_model_controls_are_messages_and_change_nothing() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = MultiProviderFixture::install(&mut system).await;
        let node = start_node(&system, system.enroll_node().await, &fixture);
        let mut surface = system.connect_surface().await;
        attach(&mut surface, system.task_id).await;

        let guest_command = CommandId::new();
        submit_input_when_node_is_online(
            &mut surface,
            system.task_id,
            guest_command,
            CommandInput::Text {
                text: "/sonnet-medium".to_owned(),
                context: None,
                author: Author::Guest,
                quiet: false,
                steer: false,
                attachments: Vec::new(),
            },
        )
        .await;
        let guest_events = collect_through_terminal(&mut surface).await;
        let guest_recorded = recorded(&guest_events, guest_command);
        assert!(
            assistant_reply(&guest_recorded)
                .starts_with("running:xai/fixture-model@high:"),
            "guest /sonnet-medium must run as a normal message on the current model: {guest_recorded:?}"
        );

        let (owner_reply, _) = say(&mut surface, system.task_id, "Owner check.").await;
        assert_eq!(
            assistant_reply(&owner_reply),
            "running:xai/fixture-model@high:Owner check."
        );

        node.stop().await;
        system.stop().await;
    })
    .await
    .expect("guest model controls test timed out");
}

#[tokio::test]
async fn describe_failure_for_target_reasoning_leaves_no_partial_model_switch() {
    timeout(Duration::from_secs(20), async {
        let mut system = TestSystem::start().await;
        let fixture = MultiProviderFixture::install(&mut system).await;
        let node = start_node(&system, system.enroll_node().await, &fixture);
        let mut surface = system.connect_surface().await;
        attach(&mut surface, system.task_id).await;

        fixture.fail_medium_describe(true);
        let (failed, _) = say(&mut surface, system.task_id, "/sonnet-medium").await;
        assert!(
            failure_reason(&failed).contains("injected describe failure for medium"),
            "expected injected describe failure, got {failed:?}"
        );
        fixture.fail_medium_describe(false);

        let (reply, _) = say(&mut surface, system.task_id, "After describe failure.").await;
        assert_eq!(
            assistant_reply(&reply),
            "running:xai/fixture-model@high:After describe failure.",
            "describe failure for target reasoning must not leave the model partially switched"
        );

        node.stop().await;
        system.stop().await;
    })
    .await
    .expect("describe failure zero-residue test timed out");
}

#[tokio::test]
async fn queued_session_control_never_steers_and_honors_cancellation() {
    timeout(
        Duration::from_secs(20),
        Box::pin(async {
            let mut system = TestSystem::start().await;
            let fixture = MultiProviderFixture::install(&mut system).await;
            let node = start_node(&system, system.enroll_node().await, &fixture);
            let mut surface = system.connect_surface().await;
            attach(&mut surface, system.task_id).await;

            let held_command = CommandId::new();
            submit_when_node_is_online(&mut surface, system.task_id, held_command, "Hold turn.")
                .await;
            wait_for_path(&fixture.hold_started()).await;

            // Queue /sonnet-medium with steer: true behind the held turn from an
            // unattached socket so CommandAccepted never interleaves with the
            // attached event stream, then stop it before releasing the held turn.
            let mut submitter = system.connect_surface().await;
            let cancelled_control = CommandId::new();
            submit_input_when_node_is_online(
                &mut submitter,
                system.task_id,
                cancelled_control,
                CommandInput::Text {
                    text: "/sonnet-medium".to_owned(),
                    context: None,
                    author: Author::Principal,
                    quiet: false,
                    steer: true,
                    attachments: Vec::new(),
                },
            )
            .await;
            let _ = stop_command(&system, system.task_id, cancelled_control).await;
            fixture.release_hold();

            let first = collect_through_terminal(&mut surface).await;
            let second = collect_through_terminal(&mut surface).await;
            let all: Vec<TaskEvent> = first.into_iter().chain(second).collect();
            assert_eq!(
                assistant_reply(&recorded(&all, held_command)),
                "running:xai/fixture-model@high:Hold turn."
            );
            let cancelled_events = recorded(&all, cancelled_control);
            assert!(
                matches!(
                    cancelled_events.as_slice(),
                    [
                        ExecutionEventKind::ExecutionStarted,
                        ExecutionEventKind::ExecutionTerminated {
                            terminal: ExecutionTerminal::Cancelled { .. },
                        },
                    ]
                ),
                "expected cancelled terminal event, got {cancelled_events:?}"
            );

            let (after, _) = say(&mut surface, system.task_id, "Still xai.").await;
            assert_eq!(
                assistant_reply(&after),
                "running:xai/fixture-model@high:Still xai.",
                "a cancelled /sonnet-medium must not mutate the session"
            );

            node.stop().await;
            system.stop().await;
        }),
    )
    .await
    .expect("queued cancellation test timed out");
}
