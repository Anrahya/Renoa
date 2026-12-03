use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use renoa_cli_node::{
    CliNode,
    config::{HarnessKind, NodeConfig, TargetConfig},
    enroll,
};
use renoa_control::{Coordinator, PeerIdentity};
use renoa_protocol::{
    CommandId, CommandInput, ExecutionEventKind, ExecutionTerminal, LiveActivity, PrincipalId,
    SurfaceRef, TargetRef,
};
use renoa_rcp_client::{Connection, Events, SurfaceEvent, connect, enroll as enroll_surface};
use renoa_rcp_wire::{DeviceCredentials, NodeId, TaskEventKind, TaskId, app_chat_task_id};
use tempfile::TempDir;
use tokio::{net::TcpListener, time::timeout};
use tokio_util::sync::CancellationToken;

struct HarnessFixture {
    dir: TempDir,
    coordinator: Coordinator,
    endpoint: String,
    node_id: NodeId,
    principal_id: PrincipalId,
    shutdown: CancellationToken,
    server: tokio::task::JoinHandle<()>,
}

impl HarnessFixture {
    async fn start() -> Self {
        let dir = TempDir::new().expect("temp dir");
        let coordinator =
            Coordinator::open(dir.path().join("control.sqlite")).expect("open coordinator");
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let shutdown = CancellationToken::new();
        let coord = coordinator.clone();
        let sd = shutdown.clone();
        let server = tokio::spawn(async move {
            coord.serve(listener, sd).await.expect("serve coordinator");
        });
        Self {
            dir,
            coordinator,
            endpoint: format!("ws://{addr}/connect"),
            node_id: NodeId::new(),
            principal_id: PrincipalId::new(),
            shutdown,
            server,
        }
    }

    async fn enroll_cli_node(&self) -> DeviceCredentials {
        let token = self
            .coordinator
            .create_node_enrollment(
                self.node_id,
                self.principal_id,
                SystemTime::now() + Duration::from_secs(60),
            )
            .await
            .expect("create node enrollment");
        let enroll_path = self.dir.path().join("enroll.json");
        let creds_path = self.dir.path().join("node-creds.json");
        fs::write(
            &enroll_path,
            serde_json::to_vec(&serde_json::json!({ "token": token })).expect("json"),
        )
        .expect("write enrollment");
        fs::set_permissions(&enroll_path, fs::Permissions::from_mode(0o600)).expect("chmod 0600");
        enroll::enroll(&self.endpoint, &enroll_path, &creds_path)
            .await
            .expect("enroll CLI node");
        enroll::load_credentials(&creds_path).expect("load enrolled creds")
    }

    async fn connect_surface(&self) -> (Connection, Events) {
        let token = self
            .coordinator
            .create_enrollment(
                PeerIdentity::Surface {
                    principal_id: self.principal_id,
                    surface: SurfaceRef::new("test-phone"),
                },
                SystemTime::now() + Duration::from_secs(60),
            )
            .await
            .expect("surface enrollment");
        let creds = enroll_surface(&self.endpoint, token)
            .await
            .expect("claim surface enrollment");
        connect(&self.endpoint, creds)
            .await
            .expect("connect surface")
    }

    async fn stop(self) {
        self.shutdown.cancel();
        let _ = self.server.await;
    }
}

fn write_script(path: &Path, body: &str) -> PathBuf {
    fs::write(path, body).expect("write script");
    let mut perms = fs::metadata(path).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod +x");
    path.to_path_buf()
}

async fn wait_for_targets(
    surface: &Connection,
    expected: usize,
) -> Vec<renoa_rcp_wire::TargetSummary> {
    for _ in 0..50 {
        let targets = surface.list_targets().await.expect("list targets");
        if targets.len() >= expected {
            return targets;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("expected {expected} advertised targets");
}

async fn collect_turn(
    events: &mut Events,
    command_id: CommandId,
) -> (Vec<ExecutionEventKind>, Vec<LiveActivity>) {
    let mut kinds = Vec::new();
    let mut live = Vec::new();
    while let Some(item) = events.next_event().await {
        match item.expect("surface event") {
            SurfaceEvent::Live {
                command_id: cause,
                activity,
                ..
            } if cause == command_id => {
                live.push(activity);
            }
            SurfaceEvent::Task(ev) => {
                if let TaskEventKind::ExecutionEvent {
                    command_id: cause,
                    event,
                } = ev.kind
                    && cause == command_id
                {
                    let is_terminal =
                        matches!(event.kind, ExecutionEventKind::ExecutionTerminated { .. });
                    kinds.push(event.kind);
                    if is_terminal {
                        return (kinds, live);
                    }
                }
            }
            SurfaceEvent::Live { .. } => {}
        }
    }
    panic!("event stream ended before terminal event for {command_id}");
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "end-to-end multi-turn RCP bridge test"
)]
async fn claude_and_agy_targets_advertise_stream_resume_and_reset() {
    timeout(Duration::from_secs(15), async {
        let fixture = HarnessFixture::start().await;
        let workspace = fixture.dir.path().join("finance-desk");
        fs::create_dir_all(&workspace).expect("workspace");

        let mock_claude = write_script(
            &fixture.dir.path().join("mock-claude.sh"),
            r#"#!/usr/bin/env bash
set -euo pipefail
resume=""
prompt=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --resume) resume="$2"; shift 2 ;;
    --) shift; prompt="$1"; break ;;
    *) shift ;;
  esac
done
echo '{"type":"system","subtype":"init","session_id":"claude-sess-1"}'
echo '{"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"tool_use","name":"WebSearch"}}}'
echo '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Claude "}}}'
echo '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"ready"}}}'
printf '{"type":"result","is_error":false,"session_id":"claude-sess-1","result":"claude(%s): %s"}\n' "${resume:-fresh}" "$prompt"
"#,
        );

        let mock_agy = write_script(
            &fixture.dir.path().join("mock-agy.sh"),
            r#"#!/usr/bin/env bash
set -euo pipefail
conv=""
prompt=""
next_conv=0
for arg in "$@"; do
  if [[ "$next_conv" == "1" ]]; then
    conv="$arg"
    next_conv=0
    continue
  fi
  case "$arg" in
    --conversation) next_conv=1 ;;
    --print=*) prompt="${arg#--print=}" ;;
  esac
done
echo '{"event":"init","conversation_id":"agy-conv-1"}'
echo '{"event":"step_update","step_update":{"conversation_id":"agy-conv-1","step_index":1,"state":"ACTIVE","step_type":"search_web"}}'
echo '{"event":"step_update","step_update":{"conversation_id":"agy-conv-1","step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"Gemini "}}'
echo '{"event":"step_update","step_update":{"conversation_id":"agy-conv-1","step_index":2,"state":"DONE","step_type":"agent_response","text_delta":"ready"}}'
printf '{"event":"result","result":{"conversation_id":"agy-conv-1","status":"SUCCESS","response":"agy(%s): %s\\n"}}\n' "${conv:-fresh}" "$prompt"
"#,
        );

        let config = NodeConfig {
            endpoint: fixture.endpoint.clone(),
            targets: vec![
                TargetConfig {
                    id: "cli:claude-analyst".to_owned(),
                    name: "Claude (Analyst)".to_owned(),
                    purpose: Some("Counter-thesis desk".to_owned()),
                    harness: HarnessKind::ClaudeCode,
                    binary: Some(mock_claude),
                    workspace: workspace.clone(),
                    model: None,
                    turbo: true,
                    extra_args: vec![],
                },
                TargetConfig {
                    id: "cli:gemini-analyst".to_owned(),
                    name: "Gemini (Analyst)".to_owned(),
                    purpose: Some("IPO research desk".to_owned()),
                    harness: HarnessKind::Agy,
                    binary: Some(mock_agy),
                    workspace: workspace.clone(),
                    model: None,
                    turbo: true,
                    extra_args: vec![],
                },
            ],
        };

        let creds = fixture.enroll_cli_node().await;
        let node = CliNode::open(config, creds, &fixture.dir.path().join("state"))
            .expect("open CLI node");
        let node_shutdown = CancellationToken::new();
        let node_handle = tokio::spawn(node.run(node_shutdown.clone()));

        let (surface, mut events) = fixture.connect_surface().await;
        let targets = wait_for_targets(&surface, 2).await;
        assert_eq!(targets.len(), 2);

        // --- Claude Code target: turn 1 (fresh), turn 2 (resumed), /new, turn 3 (fresh) ---
        let claude_task = app_chat_task_id(fixture.node_id, "cli:claude-analyst");
        surface
            .open_task(
                claude_task,
                fixture.node_id,
                TargetRef::new("cli:claude-analyst"),
            )
            .await
            .expect("open claude task");
        surface
            .attach_live(claude_task, None)
            .await
            .expect("attach claude");

        let c1 = CommandId::new();
        surface
            .submit(claude_task, c1, CommandInput::from_text("Analyze IPO X"))
            .await
            .expect("submit c1");
        let (ev1, live1) = collect_turn(&mut events, c1).await;
        assert!(ev1.contains(&ExecutionEventKind::AssistantMessage {
            text: "claude(fresh): Analyze IPO X".to_owned(),
        }));
        assert!(matches!(
            ev1.last(),
            Some(ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Completed
            })
        ));
        assert!(
            live1
                .iter()
                .any(|f| matches!(f, LiveActivity::Activity { text } if text.contains("WebSearch")))
        );
        assert!(
            live1
                .iter()
                .any(|f| matches!(f, LiveActivity::TextDelta { text, .. } if text == "Claude "))
        );

        let c2 = CommandId::new();
        surface
            .submit(claude_task, c2, CommandInput::from_text("Check valuation"))
            .await
            .expect("submit c2");
        let (ev2, _) = collect_turn(&mut events, c2).await;
        assert!(ev2.contains(&ExecutionEventKind::AssistantMessage {
            text: "claude(claude-sess-1): Check valuation".to_owned(),
        }));

        let c_reset = CommandId::new();
        surface
            .submit(claude_task, c_reset, CommandInput::from_text("/new"))
            .await
            .expect("submit /new");
        let (ev_reset, _) = collect_turn(&mut events, c_reset).await;
        assert!(ev_reset.iter().any(|k| matches!(
            k,
            ExecutionEventKind::AssistantMessage { text } if text.contains("fresh claude_code session")
        )));

        let c3 = CommandId::new();
        surface
            .submit(claude_task, c3, CommandInput::from_text("Fresh topic"))
            .await
            .expect("submit c3");
        let (ev3, _) = collect_turn(&mut events, c3).await;
        assert!(ev3.contains(&ExecutionEventKind::AssistantMessage {
            text: "claude(fresh): Fresh topic".to_owned(),
        }));

        // --- Agy target: turn 1 (fresh + leading dash prompt), turn 2 (resumed) ---
        let agy_task = app_chat_task_id(fixture.node_id, "cli:gemini-analyst");
        surface
            .open_task(
                agy_task,
                fixture.node_id,
                TargetRef::new("cli:gemini-analyst"),
            )
            .await
            .expect("open agy task");
        surface
            .attach_live(agy_task, None)
            .await
            .expect("attach agy");

        let g1 = CommandId::new();
        surface
            .submit(agy_task, g1, CommandInput::from_text("-summarize macro risks"))
            .await
            .expect("submit g1");
        let (gev1, glive1) = collect_turn(&mut events, g1).await;
        assert!(gev1.contains(&ExecutionEventKind::AssistantMessage {
            text: "agy(fresh): -summarize macro risks".to_owned(),
        }));
        assert!(
            glive1
                .iter()
                .any(|f| matches!(f, LiveActivity::Activity { text } if text.contains("search_web")))
        );
        assert!(
            glive1
                .iter()
                .any(|f| matches!(f, LiveActivity::TextDelta { text, .. } if text == "Gemini "))
        );

        let g2 = CommandId::new();
        surface
            .submit(agy_task, g2, CommandInput::from_text("Follow up"))
            .await
            .expect("submit g2");
        let (gev2, _) = collect_turn(&mut events, g2).await;
        assert!(gev2.contains(&ExecutionEventKind::AssistantMessage {
            text: "agy(agy-conv-1): Follow up".to_owned(),
        }));

        node_shutdown.cancel();
        node_handle.await.expect("join").expect("clean shutdown");
        fixture.stop().await;
    })
    .await
    .expect("bridge test timed out");
}

#[tokio::test]
async fn stop_command_cancels_running_cli_process_cleanly() {
    timeout(Duration::from_secs(10), async {
        let fixture = HarnessFixture::start().await;
        let workspace = fixture.dir.path().join("desk");
        fs::create_dir_all(&workspace).expect("workspace");
        let started_marker = fixture.dir.path().join("started");

        let slow_cli = write_script(
            &fixture.dir.path().join("slow-agy.sh"),
            &format!(
                r#"#!/usr/bin/env bash
set -euo pipefail
echo '{{"event":"init","conversation_id":"slow-1"}}'
touch "{}"
sleep 30
"#,
                started_marker.display()
            ),
        );

        let config = NodeConfig {
            endpoint: fixture.endpoint.clone(),
            targets: vec![TargetConfig {
                id: "cli:slow".to_owned(),
                name: "Slow CLI".to_owned(),
                purpose: None,
                harness: HarnessKind::Agy,
                binary: Some(slow_cli),
                workspace,
                model: None,
                turbo: false,
                extra_args: vec![],
            }],
        };

        let creds = fixture.enroll_cli_node().await;
        let node =
            CliNode::open(config, creds, &fixture.dir.path().join("state")).expect("open CLI node");
        let node_shutdown = CancellationToken::new();
        let node_handle = tokio::spawn(node.run(node_shutdown.clone()));

        let (surface, mut events) = fixture.connect_surface().await;
        wait_for_targets(&surface, 1).await;

        let task_id = TaskId::new();
        surface
            .open_task(task_id, fixture.node_id, TargetRef::new("cli:slow"))
            .await
            .expect("open slow task");
        surface.attach(task_id, None).await.expect("attach");

        let cmd = CommandId::new();
        surface
            .submit(task_id, cmd, CommandInput::from_text("Wait forever"))
            .await
            .expect("submit");

        for _ in 0..80 {
            if started_marker.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(started_marker.exists(), "slow CLI never started");

        surface.stop_command(task_id, cmd).await.expect("stop");
        let (ev, _) = collect_turn(&mut events, cmd).await;
        assert!(matches!(
            ev.last(),
            Some(ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Cancelled { .. }
            })
        ));

        node_shutdown.cancel();
        node_handle.await.expect("join").expect("clean shutdown");
        fixture.stop().await;
    })
    .await
    .expect("stop test timed out");
}

#[test]
fn config_validation_rejects_reserved_prefix_and_missing_workspace() {
    let temp = TempDir::new().expect("temp dir");
    let bad_prefix = NodeConfig {
        endpoint: "ws://127.0.0.1:8080/connect".to_owned(),
        targets: vec![TargetConfig {
            id: "agent:reserved".to_owned(),
            name: "Bad".to_owned(),
            purpose: None,
            harness: HarnessKind::ClaudeCode,
            binary: None,
            workspace: temp.path().to_path_buf(),
            model: None,
            turbo: false,
            extra_args: vec![],
        }],
    };
    assert!(bad_prefix.validate().is_err());

    let missing_dir = NodeConfig {
        endpoint: "ws://127.0.0.1:8080/connect".to_owned(),
        targets: vec![TargetConfig {
            id: "cli:ok".to_owned(),
            name: "Ok".to_owned(),
            purpose: None,
            harness: HarnessKind::Agy,
            binary: None,
            workspace: temp.path().join("does-not-exist"),
            model: None,
            turbo: false,
            extra_args: vec![],
        }],
    };
    assert!(missing_dir.validate().is_err());
}

#[tokio::test]
async fn oversized_json_escaped_output_fits_within_rcp_frame_limit() {
    timeout(Duration::from_secs(15), async {
        let fixture = HarnessFixture::start().await;
        let workspace = fixture.dir.path().join("desk");
        fs::create_dir_all(&workspace).expect("workspace");

        // 600 KiB of double-quotes expands to >1.2 MiB when JSON-escaped.
        let huge_cli = write_script(
            &fixture.dir.path().join("huge-claude.sh"),
            r#"#!/usr/bin/env bash
set -euo pipefail
python3 - <<'PY'
import json
payload = '"' * (600 * 1024)
print(json.dumps({"type": "result", "is_error": False, "session_id": "huge-1", "result": payload}))
PY
"#,
        );

        let config = NodeConfig {
            endpoint: fixture.endpoint.clone(),
            targets: vec![TargetConfig {
                id: "cli:huge".to_owned(),
                name: "Huge CLI".to_owned(),
                purpose: None,
                harness: HarnessKind::ClaudeCode,
                binary: Some(huge_cli),
                workspace,
                model: None,
                turbo: false,
                extra_args: vec![],
            }],
        };

        let creds = fixture.enroll_cli_node().await;
        let node =
            CliNode::open(config, creds, &fixture.dir.path().join("state")).expect("open CLI node");
        let node_shutdown = CancellationToken::new();
        let node_handle = tokio::spawn(node.run(node_shutdown.clone()));

        let (surface, mut events) = fixture.connect_surface().await;
        wait_for_targets(&surface, 1).await;

        let task_id = TaskId::new();
        surface
            .open_task(task_id, fixture.node_id, TargetRef::new("cli:huge"))
            .await
            .expect("open huge task");
        surface.attach(task_id, None).await.expect("attach");

        let cmd = CommandId::new();
        surface
            .submit(task_id, cmd, CommandInput::from_text("dump"))
            .await
            .expect("submit");
        let (ev, _) = collect_turn(&mut events, cmd).await;
        assert!(ev.iter().any(|k| matches!(
            k,
            ExecutionEventKind::AssistantMessage { text }
                if text.contains("[Output truncated to fit RCP frame limit]")
        )));
        assert!(matches!(
            ev.last(),
            Some(ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Completed
            })
        ));

        node_shutdown.cancel();
        node_handle.await.expect("join").expect("clean shutdown");
        fixture.stop().await;
    })
    .await
    .expect("oversized output test timed out");
}

#[tokio::test]
async fn duplicate_command_id_executes_cli_only_once() {
    timeout(Duration::from_secs(10), async {
        let fixture = HarnessFixture::start().await;
        let workspace = fixture.dir.path().join("desk");
        fs::create_dir_all(&workspace).expect("workspace");
        let counter_file = fixture.dir.path().join("count");

        let counting_cli = write_script(
            &fixture.dir.path().join("counting-agy.sh"),
            &format!(
                r#"#!/usr/bin/env bash
set -euo pipefail
echo x >> "{}"
echo '{{"event":"init","conversation_id":"count-1"}}'
echo '{{"event":"result","result":{{"conversation_id":"count-1","status":"SUCCESS","response":"done"}}}}'
"#,
                counter_file.display()
            ),
        );

        let config = NodeConfig {
            endpoint: fixture.endpoint.clone(),
            targets: vec![TargetConfig {
                id: "cli:count".to_owned(),
                name: "Counting CLI".to_owned(),
                purpose: None,
                harness: HarnessKind::Agy,
                binary: Some(counting_cli),
                workspace,
                model: None,
                turbo: false,
                extra_args: vec![],
            }],
        };

        let creds = fixture.enroll_cli_node().await;
        let node = CliNode::open(config, creds, &fixture.dir.path().join("state"))
            .expect("open CLI node");
        let node_shutdown = CancellationToken::new();
        let node_handle = tokio::spawn(node.run(node_shutdown.clone()));

        let (surface, mut events) = fixture.connect_surface().await;
        wait_for_targets(&surface, 1).await;

        let task_id = TaskId::new();
        surface
            .open_task(task_id, fixture.node_id, TargetRef::new("cli:count"))
            .await
            .expect("open task");
        surface.attach(task_id, None).await.expect("attach");

        let cmd = CommandId::new();
        surface
            .submit(task_id, cmd, CommandInput::from_text("once"))
            .await
            .expect("first submit");
        let (ev, _) = collect_turn(&mut events, cmd).await;
        assert!(ev.contains(&ExecutionEventKind::AssistantMessage {
            text: "done".to_owned(),
        }));

        // Exact retry of the same command ID converges without spawning again.
        surface
            .submit(task_id, cmd, CommandInput::from_text("once"))
            .await
            .expect("idempotent retry");
        tokio::time::sleep(Duration::from_millis(100)).await;
        let lines = fs::read_to_string(&counter_file).expect("read counter");
        assert_eq!(lines.lines().count(), 1, "CLI must run strictly once");

        node_shutdown.cancel();
        node_handle.await.expect("join").expect("clean shutdown");
        fixture.stop().await;
    })
    .await
    .expect("idempotency test timed out");
}
