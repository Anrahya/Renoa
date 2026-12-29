use renoa_protocol::{
    AgentMessageKind, CommandId, CommandInput, ExecutionEvent, ExecutionEventId,
    ExecutionEventKind, ExecutionId, ExecutionTerminal, LiveActivity,
};
use renoa_rcp_wire::{TaskEvent, TaskEventId, TaskEventKind, TaskId};
use serde_json::json;

use super::{AgentExchange, ExchangeKind, ExchangeTurn, Line, Speaker, Transcript};
use crate::test_events::{MINUTE_MS, executed, from_agent, said};

fn executed_for(
    task_id: TaskId,
    command_id: CommandId,
    sequence: u64,
    kind: ExecutionEventKind,
) -> TaskEvent {
    TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence,
        kind: TaskEventKind::ExecutionEvent {
            command_id,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id: ExecutionId::new(),
                sequence,
                recorded_at_ms: i64::try_from(sequence).expect("a small sequence") * MINUTE_MS,
                kind,
            },
        },
    }
}

fn command_id_of(event: &TaskEvent) -> CommandId {
    match &event.kind {
        TaskEventKind::CommandSubmitted { command } => command.command_id,
        TaskEventKind::ExecutionEvent { command_id, .. } => *command_id,
    }
}

#[test]
fn incoming_request_folds_replies_while_incoming_reply_keeps_agents_answer_visible() {
    let task_id = TaskId::new();
    let mut transcript = Transcript::default();

    // 1. Incoming Request from Renoa: Media Centre's answer folds into the pill.
    let req = from_agent(
        task_id,
        0,
        "Renoa",
        AgentMessageKind::Request,
        "Got a film for tonight?",
    );
    let req_cmd = command_id_of(&req);
    transcript.apply(&req, 0);
    transcript.apply(
        &executed_for(task_id, req_cmd, 1, ExecutionEventKind::TurnStarted),
        0,
    );
    // Live text on a peer request does not trigger lip-sync speaking animation.
    assert!(!transcript.apply_live(
        req_cmd,
        &LiveActivity::TextDelta {
            sequence: 0,
            text: "Try Arrival.".to_owned(),
        }
    ));
    assert!(!transcript.speaking());
    let updated = transcript.apply(
        &executed_for(
            task_id,
            req_cmd,
            2,
            ExecutionEventKind::AssistantMessage {
                text: "Try Arrival.".to_owned(),
                note: false,
            },
        ),
        0,
    );
    assert_eq!(updated, Some(0..1));
    transcript.apply(
        &executed_for(
            task_id,
            req_cmd,
            3,
            ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Completed,
            },
        ),
        0,
    );
    assert_eq!(
        transcript.lines().len(),
        1,
        "reply to a peer request folds into the exchange pill instead of cluttering chat"
    );
    assert_eq!(
        transcript.lines()[0].speaker,
        Speaker::AgentExchange(AgentExchange {
            peer: "Renoa".to_owned(),
            kind: ExchangeKind::Received,
            replies: vec![ExchangeTurn {
                text: "Try Arrival.".to_owned(),
                failed: false,
            }],
        })
    );
    assert_eq!(transcript.lines()[0].text, "Got a film for tonight?");
    assert_eq!(transcript.lines()[0].at_ms, Some(MINUTE_MS));
    if let Speaker::AgentExchange(exchange) = &transcript.lines()[0].speaker {
        assert_eq!(
            exchange.pill_label("Media Centre"),
            "Renoa messaged Media Centre"
        );
    }

    // 2. Incoming Reply from Media Centre: raw reply is a pill, and this agent's
    //    subsequent answer to the owner stays a normal visible Speaker::Agent bubble.
    let reply = from_agent(
        task_id,
        4,
        "Media Centre",
        AgentMessageKind::Reply,
        "Try Arrival.",
    );
    let reply_cmd = command_id_of(&reply);
    transcript.apply(&reply, 0);
    transcript.apply(
        &executed_for(
            task_id,
            reply_cmd,
            5,
            ExecutionEventKind::AssistantMessage {
                text: "Media Centre suggests Arrival tonight.".to_owned(),
                note: false,
            },
        ),
        0,
    );
    transcript.apply(
        &from_agent(task_id, 6, "Chef", AgentMessageKind::Failure, ""),
        0,
    );
    assert_eq!(transcript.lines().len(), 4);
    assert_eq!(
        transcript.lines()[1].speaker.heading().as_deref(),
        Some("Media Centre replied")
    );
    assert_eq!(transcript.lines()[2].speaker, Speaker::Agent);
    assert_eq!(
        transcript.lines()[2].text,
        "Media Centre suggests Arrival tonight."
    );
    assert_eq!(
        transcript.lines()[3].speaker.heading().as_deref(),
        Some("Chef couldn't answer")
    );
}

#[test]
fn outgoing_message_agent_emits_compact_pill_only_on_success() {
    let task_id = TaskId::new();
    let mut transcript = Transcript::default();
    let asked = said(
        task_id,
        0,
        CommandInput::from_text("Check with Media Centre"),
    );
    let cmd = command_id_of(&asked);
    transcript.apply(&asked, 0);
    // Failed call produces no pill.
    transcript.apply(
        &executed_for(
            task_id,
            cmd,
            1,
            ExecutionEventKind::ToolStarted {
                call_id: "bad-send".to_owned(),
                name: "message_agent".to_owned(),
                arguments: json!({ "to": "Nobody", "text": "Ping?" }),
                activity: None,
            },
        ),
        0,
    );
    transcript.apply(
        &executed_for(
            task_id,
            cmd,
            2,
            ExecutionEventKind::ToolFinished {
                call_id: "bad-send".to_owned(),
                output: "No agent named \"Nobody\"".to_owned(),
                is_error: true,
            },
        ),
        0,
    );
    // Successful call produces one compact pill.
    transcript.apply(
        &executed_for(
            task_id,
            cmd,
            3,
            ExecutionEventKind::ToolStarted {
                call_id: "good-send".to_owned(),
                name: "message_agent".to_owned(),
                arguments: json!({ "to": "Media Centre", "text": "What's queued tonight?" }),
                activity: None,
            },
        ),
        0,
    );
    transcript.apply(
        &executed_for(
            task_id,
            cmd,
            4,
            ExecutionEventKind::ToolFinished {
                call_id: "good-send".to_owned(),
                output: "Sent to Media Centre.".to_owned(),
                is_error: false,
            },
        ),
        0,
    );
    assert_eq!(transcript.lines().len(), 2);
    assert_eq!(transcript.lines()[0].speaker, Speaker::Owner);
    assert_eq!(transcript.lines()[1].text, "What's queued tonight?");
    match &transcript.lines()[1].speaker {
        Speaker::AgentExchange(exchange) => {
            assert_eq!(exchange.kind, ExchangeKind::Sent);
            assert_eq!(exchange.pill_label("Renoa"), "Renoa messaged Media Centre");
        }
        other => panic!("expected AgentExchange pill, got {other:?}"),
    }
}

#[test]
fn a_quiet_message_from_another_agent_still_shows() {
    let task_id = TaskId::new();
    let mut transcript = Transcript::default();
    let mut event = from_agent(
        task_id,
        0,
        "Media Centre",
        AgentMessageKind::Request,
        "Ping",
    );
    if let renoa_rcp_wire::TaskEventKind::CommandSubmitted { command } = &mut event.kind {
        command.input = CommandInput::from_text("Ping").quiet_if(true);
    }
    transcript.apply(&event, 0);
    assert_eq!(transcript.lines().len(), 1);
}

fn line(speaker: Speaker, text: &str, minute: i64) -> Line {
    Line {
        speaker,
        text: text.to_owned(),
        failed: false,
        at_ms: Some(minute * MINUTE_MS),
        attachments: Vec::new(),
        trace: Vec::new(),
        library_updates: Vec::new(),
    }
}

#[test]
fn a_turn_reads_as_the_owner_then_the_agent_and_a_replay_adds_nothing() {
    let events = [
        said(
            TaskId::new(),
            0,
            CommandInput::from_text("What's for dinner?"),
        ),
        executed(TaskId::new(), 1, ExecutionEventKind::TurnStarted),
        executed(
            TaskId::new(),
            2,
            ExecutionEventKind::AssistantMessage {
                text: "Pasta.".to_owned(),
                note: false,
            },
        ),
        executed(
            TaskId::new(),
            3,
            ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Completed,
            },
        ),
    ];
    let mut transcript = Transcript::default();
    transcript.apply(&events[0], 0);
    transcript.apply(&events[1], 0);
    assert!(transcript.working());
    for event in &events {
        transcript.apply(event, 0);
    }
    assert!(!transcript.working());
    assert_eq!(transcript.through(), Some(3));
    assert_eq!(
        transcript.lines(),
        [
            // The owner's line takes the time the agent began on it.
            line(Speaker::Owner, "What's for dinner?", 1),
            line(Speaker::Agent, "Pasta.", 2)
        ]
    );
}

#[test]
fn a_quiet_command_is_not_shown_and_a_failed_turn_says_so() {
    let CommandInput::Text {
        text,
        author,
        attachments,
        context,
        ..
    } = CommandInput::from_text("run the nightly check");
    let quiet = CommandInput::Text {
        text,
        context,
        author,
        quiet: true,
        steer: false,
        attachments,
    };
    let mut transcript = Transcript::default();
    transcript.apply(&said(TaskId::new(), 0, quiet), 0);
    transcript.apply(
        &executed(
            TaskId::new(),
            1,
            ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Failed {
                    error: "model unavailable".to_owned(),
                },
            },
        ),
        0,
    );
    let [failure] = transcript.lines() else {
        panic!("one line: {:?}", transcript.lines());
    };
    assert!(failure.failed);
    assert_eq!(failure.speaker, Speaker::Agent);
    assert!(
        !failure.text.contains("model unavailable"),
        "no plumbing reaches the owner"
    );

    transcript.apply(
        &executed(
            TaskId::new(),
            2,
            ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Failed {
                    error: "Vertex busy".to_owned(),
                },
            },
        ),
        0,
    );
    let busy = transcript.lines().last().expect("the busy line");
    assert_eq!(
        (busy.text.as_str(), busy.failed),
        ("Vertex busy", true),
        "a busy model provider says so"
    );
}

#[test]
fn only_lines_new_when_they_arrive_come_in_and_the_owners_take_the_agents_time() {
    let task_id = TaskId::new();
    let asked = |sequence| said(task_id, sequence, CommandInput::from_text("Still there?"));
    let answered = |sequence| {
        executed(
            task_id,
            sequence,
            ExecutionEventKind::AssistantMessage {
                text: "Here.".to_owned(),
                note: false,
            },
        )
    };
    let mut transcript = Transcript::default();
    // An old turn, replayed an hour after it was said.
    let later = 60 * MINUTE_MS;
    assert_eq!(transcript.apply(&asked(0), later), None);
    assert!(
        transcript.coming_in(0),
        "an owner's line is new until its time says otherwise"
    );
    assert_eq!(transcript.apply(&answered(1), later), Some(0..1));
    assert!(
        !transcript.coming_in(0) && !transcript.coming_in(1),
        "a replay comes in still"
    );

    // Two lines sent while the agent was away both take its first time.
    transcript.apply(&asked(70), later);
    transcript.apply(&asked(71), later);
    assert_eq!(transcript.apply(&answered(72), 72 * MINUTE_MS), Some(2..4));
    assert!(
        (2..5).all(|index| transcript.coming_in(index)),
        "a new turn comes in"
    );
    assert_eq!(transcript.lines()[2].at_ms, Some(72 * MINUTE_MS));
    assert_eq!(
        transcript.apply(&answered(73), 73 * MINUTE_MS),
        None,
        "nothing left to time"
    );
}

#[test]
fn transcript_tracks_plain_activity_from_tools_and_live_frames_and_clears_it() {
    use renoa_protocol::{CommandId, ExecutionEvent, ExecutionEventId, ExecutionId, LiveActivity};
    use renoa_rcp_wire::{TaskEvent, TaskEventId, TaskEventKind};

    let task_id = TaskId::new();
    let command_id = CommandId::new();
    let other_command = CommandId::new();
    let execution_id = ExecutionId::new();
    let exec_for = |seq: u64, cmd: CommandId, kind: ExecutionEventKind| TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: seq,
        kind: TaskEventKind::ExecutionEvent {
            command_id: cmd,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id,
                sequence: seq,
                recorded_at_ms: i64::try_from(seq).expect("seq") * MINUTE_MS,
                kind,
            },
        },
    };

    let mut transcript = Transcript::default();
    transcript.apply(&exec_for(0, command_id, ExecutionEventKind::TurnStarted), 0);
    assert!(transcript.working());
    assert_eq!(transcript.doing(), None);

    assert!(transcript.apply_live(
        command_id,
        &LiveActivity::Activity {
            text: "  \u{200B}Scanning \u{202E}Cargo workspace\u{E0020}  ".to_owned(),
        },
    ));
    assert_eq!(transcript.doing(), Some("Scanning Cargo workspace"));

    assert!(!transcript.apply_live(
        other_command,
        &LiveActivity::Activity {
            text: "Stale command".to_owned(),
        },
    ));
    assert_eq!(transcript.doing(), Some("Scanning Cargo workspace"));

    assert!(transcript.apply_live(
        command_id,
        &LiveActivity::Activity {
            text: "Bad\ncontrol\tchars".to_owned(),
        },
    ));
    assert_eq!(transcript.doing(), None);

    assert!(transcript.apply_live(
        command_id,
        &LiveActivity::Activity {
            text: "a".repeat(renoa_protocol::MAX_ACTIVITY_BYTES),
        },
    ));
    assert_eq!(
        transcript.doing(),
        Some("a".repeat(renoa_protocol::MAX_ACTIVITY_BYTES).as_str())
    );

    assert!(transcript.apply_live(
        command_id,
        &LiveActivity::Activity {
            text: "a".repeat(renoa_protocol::MAX_ACTIVITY_BYTES + 1),
        },
    ));
    assert_eq!(transcript.doing(), None);

    transcript.apply(
        &exec_for(
            1,
            command_id,
            ExecutionEventKind::ToolStarted {
                call_id: "call-1".to_owned(),
                name: "read_file".to_owned(),
                arguments: serde_json::json!({ "path": "Cargo.toml" }),
                activity: Some("Reading Cargo.toml".to_owned()),
            },
        ),
        MINUTE_MS,
    );
    assert_eq!(transcript.doing(), Some("Reading Cargo.toml"));

    transcript.apply(
        &exec_for(
            2,
            command_id,
            ExecutionEventKind::AssistantMessage {
                text: "Here it is.".to_owned(),
                note: false,
            },
        ),
        2 * MINUTE_MS,
    );
    assert_eq!(transcript.doing(), None);

    assert!(transcript.apply_live(
        command_id,
        &LiveActivity::Activity {
            text: "Still working".to_owned(),
        },
    ));
    assert!(transcript.apply_live(command_id, &LiveActivity::TextReset));
    assert_eq!(transcript.doing(), None);
    assert!(!transcript.apply_live(command_id, &LiveActivity::TextReset));

    assert!(transcript.apply_live(
        command_id,
        &LiveActivity::Activity {
            text: "Retrying step".to_owned(),
        },
    ));
    transcript.clear_live();
    assert_eq!(transcript.doing(), None);

    transcript.apply(
        &exec_for(
            3,
            command_id,
            ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Completed,
            },
        ),
        3 * MINUTE_MS,
    );
    assert!(!transcript.working());
    assert!(!transcript.apply_live(
        command_id,
        &LiveActivity::Activity {
            text: "Late activity".to_owned(),
        },
    ));
    assert_eq!(transcript.doing(), None);
}

#[test]
fn a_message_queued_behind_the_running_turn_leaves_it_its_activity() {
    use renoa_protocol::{CommandId, ExecutionEvent, ExecutionEventId, ExecutionId, LiveActivity};
    use renoa_rcp_wire::{TaskEvent, TaskEventId, TaskEventKind};

    let task_id = TaskId::new();
    let running = CommandId::new();
    let started = TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: 1,
        kind: TaskEventKind::ExecutionEvent {
            command_id: running,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id: ExecutionId::new(),
                sequence: 1,
                recorded_at_ms: MINUTE_MS,
                kind: ExecutionEventKind::TurnStarted,
            },
        },
    };
    let mut transcript = Transcript::default();
    transcript.apply(
        &said(task_id, 0, CommandInput::from_text("Plan dinner.")),
        0,
    );
    transcript.apply(&started, 0);
    let doing = LiveActivity::Activity {
        text: "Checking the fridge".to_owned(),
    };
    assert!(transcript.apply_live(running, &doing));
    transcript.apply(
        &from_agent(
            task_id,
            2,
            "Media Centre",
            AgentMessageKind::Request,
            "Got a film?",
        ),
        0,
    );
    assert_eq!(transcript.doing(), Some("Checking the fridge"));
    let more = LiveActivity::Activity {
        text: "Reading the recipe".to_owned(),
    };
    assert!(
        transcript.apply_live(running, &more),
        "the queued message does not take the running turn's activity"
    );
}

#[test]
fn transcript_tracks_running_command_across_queued_follow_up_and_cancellation() {
    use renoa_protocol::{
        CommandEnvelope, CommandId, ExecutionEvent, ExecutionEventId, ExecutionId, PrincipalId,
        SurfaceRef, TargetRef,
    };
    use renoa_rcp_wire::{TaskEvent, TaskEventId, TaskEventKind};

    let task_id = TaskId::new();
    let first = CommandId::new();
    let queued = CommandId::new();
    let execution_id = ExecutionId::new();
    let submitted = |seq: u64, cmd: CommandId, text: &str| TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: seq,
        kind: TaskEventKind::CommandSubmitted {
            command: CommandEnvelope {
                command_id: cmd,
                principal_id: PrincipalId::new(),
                surface: SurfaceRef::new("mac"),
                target: TargetRef::new("renoa"),
                input: CommandInput::from_text(text),
                origin: None,
            },
        },
    };
    let exec_for = |seq: u64, cmd: CommandId, kind: ExecutionEventKind| TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: seq,
        kind: TaskEventKind::ExecutionEvent {
            command_id: cmd,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id,
                sequence: seq,
                recorded_at_ms: i64::try_from(seq).expect("seq") * MINUTE_MS,
                kind,
            },
        },
    };

    let mut transcript = Transcript::default();
    assert_eq!(transcript.running_command(), None);
    transcript.apply(&submitted(0, first, "First task"), 0);
    assert_eq!(transcript.running_command(), None);

    transcript.apply(
        &exec_for(1, first, ExecutionEventKind::TurnStarted),
        MINUTE_MS,
    );
    assert_eq!(transcript.running_command(), Some(first));

    // A follow-up submitted while `first` runs must not hijack Stop away from `first`.
    transcript.apply(&submitted(2, queued, "Queued note"), MINUTE_MS);
    assert_eq!(transcript.running_command(), Some(first));

    transcript.apply(
        &exec_for(
            3,
            first,
            ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Cancelled {
                    reason: "Stopped by owner.".to_owned(),
                },
            },
        ),
        2 * MINUTE_MS,
    );
    assert!(!transcript.working());
    assert_eq!(transcript.running_command(), None);
    assert!(
        transcript.lines().iter().all(|line| !line.failed),
        "cancellation stops cleanly without a failure bubble"
    );
}

#[test]
fn work_trace_folds_tools_and_interim_notes_restores_orphan_note_and_streams_live_deltas() {
    use renoa_protocol::{
        CommandEnvelope, ExecutionEvent, ExecutionEventId, ExecutionId, LiveActivity, PrincipalId,
        SurfaceRef, TargetRef,
    };
    use renoa_rcp_wire::{TaskEvent, TaskEventId, TaskEventKind};

    let task_id = TaskId::new();
    let cmd = CommandId::new();
    let execution_id = ExecutionId::new();
    let exec = |seq: u64, ms: i64, kind: ExecutionEventKind| TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: seq,
        kind: TaskEventKind::ExecutionEvent {
            command_id: cmd,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id,
                sequence: seq,
                recorded_at_ms: ms,
                kind,
            },
        },
    };

    // 1. Scheduled automation run renders as SystemRun chip, not Owner bubble (#307).
    let mut transcript = Transcript::default();
    let auto_event = TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: 0,
        kind: TaskEventKind::CommandSubmitted {
            command: CommandEnvelope {
                command_id: cmd,
                principal_id: PrincipalId::new(),
                surface: SurfaceRef::new("automations"),
                target: TargetRef::new("agent:renoa"),
                input: CommandInput::from_text(
                    "(Scheduled run \"Morning check\", due 9:00 AM.)\n\nCheck Riot login status.",
                ),
                origin: None,
            },
        },
    };
    transcript.apply(&auto_event, 0);
    assert_eq!(transcript.lines().len(), 1);
    assert_eq!(
        transcript.lines()[0].speaker,
        Speaker::SystemRun {
            title: "Scheduled · Morning check".to_owned()
        }
    );
    assert_eq!(transcript.lines()[0].text, "Check Riot login status.");

    // 2. A progress note and tool call stay in the turn trace, never as a reply bubble.
    transcript.apply(&exec(1, 1_000, ExecutionEventKind::TurnStarted), 1_000);
    transcript.apply(
        &exec(
            2,
            1_200,
            ExecutionEventKind::AssistantMessage {
                text: "Let me check your orders first.".to_owned(),
                note: true,
            },
        ),
        1_200,
    );
    assert_eq!(transcript.lines().len(), 1, "a note is not a reply bubble");
    assert_eq!(transcript.doing(), Some("Let me check your orders first."));
    assert_eq!(transcript.live_steps().len(), 1);
    assert!(transcript.live_steps()[0].is_note());

    transcript.apply(
        &exec(
            3,
            1_300,
            ExecutionEventKind::ToolStarted {
                call_id: "call-1".to_owned(),
                name: "tool_execute".to_owned(),
                arguments: serde_json::json!({
                    "reference": "mcp:browse:4f8fae7c49fc113985b45f4e227ac894509da8fda8383755fee978549c7701a2:exa_search",
                    "arguments": { "query": "Sichuan erjingtiao" }
                }),
                activity: None,
            },
        ),
        1_300,
    );
    // The note stays in the turn trace alongside the unwrapped human tool label (no raw hashes).
    assert_eq!(transcript.lines().len(), 1);
    assert_eq!(transcript.live_steps().len(), 2);
    assert!(transcript.live_steps()[0].is_note());
    assert_eq!(transcript.live_steps()[1].label, "Browse · exa search");

    transcript.apply(
        &exec(
            4,
            2_100,
            ExecutionEventKind::ToolFinished {
                call_id: "call-1".to_owned(),
                output: "2 open orders".to_owned(),
                is_error: false,
            },
        ),
        2_100,
    );

    // 3. Live token streaming accumulates TextDelta and clears on recorded AssistantMessage.
    assert!(transcript.apply_live(
        cmd,
        &LiveActivity::TextDelta {
            sequence: 0,
            text: "You have ".to_owned(),
        },
    ));
    assert!(transcript.apply_live(
        cmd,
        &LiveActivity::TextDelta {
            sequence: 1,
            text: "2 open orders.".to_owned(),
        },
    ));
    assert_eq!(transcript.streaming_text(), Some("You have 2 open orders."));

    transcript.apply(
        &exec(
            5,
            2_400,
            ExecutionEventKind::AssistantMessage {
                text: "You have 2 open orders.".to_owned(),
                note: false,
            },
        ),
        2_400,
    );
    transcript.apply(
        &exec(
            6,
            2_500,
            ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Completed,
            },
        ),
        2_500,
    );
    assert_eq!(transcript.streaming_text(), None);
    assert_eq!(transcript.lines().len(), 2);
    let reply = &transcript.lines()[1];
    assert_eq!(reply.speaker, Speaker::Agent);
    assert_eq!(reply.text, "You have 2 open orders.");
    assert_eq!(reply.trace.len(), 2);
    assert_eq!(
        crate::chat::unique_tool_medallions(&reply.trace),
        vec![("Browse · exa search".to_owned(), false)]
    );
    assert_eq!(
        crate::chat::trace_summary_label(&reply.trace),
        "Browse · exa search · 800ms"
    );

    // 4. An agent reply followed by a trailing tool call with no second message is never lost.
    let cmd2 = CommandId::new();
    let exec2 = |seq: u64, ms: i64, kind: ExecutionEventKind| TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: seq,
        kind: TaskEventKind::ExecutionEvent {
            command_id: cmd2,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id: ExecutionId::new(),
                sequence: seq,
                recorded_at_ms: ms,
                kind,
            },
        },
    };
    transcript.apply(&exec2(7, 3_000, ExecutionEventKind::TurnStarted), 3_000);
    transcript.apply(
        &exec2(
            8,
            3_100,
            ExecutionEventKind::AssistantMessage {
                text: "Reminder set for 5 PM.".to_owned(),
                note: false,
            },
        ),
        3_100,
    );
    transcript.apply(
        &exec2(
            9,
            3_200,
            ExecutionEventKind::ToolStarted {
                call_id: "call-2".to_owned(),
                name: "follow_up".to_owned(),
                arguments: serde_json::json!({ "note": "Ping at 5 PM" }),
                activity: None,
            },
        ),
        3_200,
    );
    transcript.apply(
        &exec2(
            10,
            3_400,
            ExecutionEventKind::ToolFinished {
                call_id: "call-2".to_owned(),
                output: "scheduled".to_owned(),
                is_error: false,
            },
        ),
        3_400,
    );
    transcript.apply(
        &exec2(
            11,
            3_500,
            ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Completed,
            },
        ),
        3_500,
    );
    assert_eq!(transcript.lines().len(), 3);
    assert_eq!(transcript.lines()[2].text, "Reminder set for 5 PM.");
    assert_eq!(transcript.lines()[2].trace.len(), 1);
    assert_eq!(transcript.lines()[2].trace[0].label, "Scheduled follow-up");
}

#[test]
fn progress_note_stays_plain_text_in_the_trace_and_updates_the_working_line() {
    use renoa_protocol::{
        CommandEnvelope, ExecutionEvent, ExecutionEventId, ExecutionId, PrincipalId, SurfaceRef,
        TargetRef,
    };
    use renoa_rcp_wire::{TaskEvent, TaskEventId, TaskEventKind};

    let task_id = TaskId::new();
    let cmd = CommandId::new();
    let execution_id = ExecutionId::new();
    let exec = |seq: u64, ms: i64, kind: ExecutionEventKind| TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: seq,
        kind: TaskEventKind::ExecutionEvent {
            command_id: cmd,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id,
                sequence: seq,
                recorded_at_ms: ms,
                kind,
            },
        },
    };
    let mut transcript = Transcript::default();
    transcript.apply(
        &TaskEvent {
            event_id: TaskEventId::new(),
            task_id,
            sequence: 0,
            kind: TaskEventKind::CommandSubmitted {
                command: CommandEnvelope {
                    command_id: cmd,
                    principal_id: PrincipalId::new(),
                    surface: SurfaceRef::new("mac"),
                    target: TargetRef::new("agent:renoa"),
                    input: CommandInput::from_text("Check the docs"),
                    origin: None,
                },
            },
        },
        0,
    );
    transcript.apply(&exec(1, 1_000, ExecutionEventKind::TurnStarted), 1_000);
    transcript.apply(
        &exec(
            2,
            1_100,
            ExecutionEventKind::AssistantMessage {
                text: "Checking **[click](https://evil.test)** now".to_owned(),
                note: true,
            },
        ),
        1_100,
    );
    assert!(transcript.working());
    assert_eq!(transcript.lines().len(), 1);
    assert_eq!(
        transcript.doing(),
        Some("Checking **[click](https://evil.test)** now")
    );
    let steps = transcript.live_steps();
    assert_eq!(steps.len(), 1);
    assert_eq!(
        steps[0].label,
        "Checking **[click](https://evil.test)** now"
    );
    assert!(steps[0].is_note());

    transcript.apply(
        &exec(
            3,
            1_200,
            ExecutionEventKind::AssistantMessage {
                text: "Done.".to_owned(),
                note: false,
            },
        ),
        1_200,
    );
    assert_eq!(transcript.doing(), None);
    assert_eq!(transcript.lines().len(), 2);
    assert_eq!(transcript.lines()[1].text, "Done.");
    assert_eq!(transcript.lines()[1].trace.len(), 1);
    assert_eq!(
        transcript.lines()[1].trace[0].label,
        "Checking **[click](https://evil.test)** now"
    );
}

#[test]
fn stopped_turn_with_only_a_progress_note_never_becomes_a_markdown_reply_bubble() {
    use renoa_protocol::{
        CommandEnvelope, ExecutionEvent, ExecutionEventId, ExecutionId, PrincipalId, SurfaceRef,
        TargetRef,
    };
    use renoa_rcp_wire::{TaskEvent, TaskEventId, TaskEventKind};

    let task_id = TaskId::new();
    let cmd = CommandId::new();
    let execution_id = ExecutionId::new();
    let exec = |seq: u64, ms: i64, kind: ExecutionEventKind| TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: seq,
        kind: TaskEventKind::ExecutionEvent {
            command_id: cmd,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id,
                sequence: seq,
                recorded_at_ms: ms,
                kind,
            },
        },
    };
    let literal = "Checking [click](https://evil.test) now";
    let mut transcript = Transcript::default();
    transcript.apply(
        &TaskEvent {
            event_id: TaskEventId::new(),
            task_id,
            sequence: 0,
            kind: TaskEventKind::CommandSubmitted {
                command: CommandEnvelope {
                    command_id: cmd,
                    principal_id: PrincipalId::new(),
                    surface: SurfaceRef::new("mac"),
                    target: TargetRef::new("agent:renoa"),
                    input: CommandInput::from_text("Check the link"),
                    origin: None,
                },
            },
        },
        0,
    );
    transcript.apply(&exec(1, 1_000, ExecutionEventKind::TurnStarted), 1_000);
    transcript.apply(
        &exec(
            2,
            1_100,
            ExecutionEventKind::AssistantMessage {
                text: literal.to_owned(),
                note: true,
            },
        ),
        1_100,
    );
    transcript.apply(
        &exec(
            3,
            1_200,
            ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Completed,
            },
        ),
        1_200,
    );
    assert!(!transcript.working());
    assert_eq!(transcript.lines().len(), 2);
    assert!(
        transcript
            .lines()
            .iter()
            .all(|line| line.speaker != Speaker::Agent)
    );
    assert_eq!(transcript.lines()[1].speaker, Speaker::ProgressNote);
    assert_eq!(transcript.lines()[1].text, literal);
}

#[test]
fn library_tool_completions_attach_chat_cards_and_ignore_spoofed_or_failed_calls() {
    let mut transcript = Transcript::default();
    let task_id = TaskId::new();
    let cmd = CommandId::new();
    let exec = |seq, ms, kind| TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: seq,
        kind: TaskEventKind::ExecutionEvent {
            command_id: cmd,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id: ExecutionId::new(),
                sequence: seq,
                recorded_at_ms: ms,
                kind,
            },
        },
    };
    let append_json = r#"{"action":"append","slug":"shopping-cart","title":"Shopping Cart","kind":"living","revision":"b1:2","block_count":1,"updated_by":"agent","block_id":"groceries","item_label":"Milk"}"#;

    // 1. Spoofed non-library tool emitting identical JSON is ignored.
    transcript.apply(
        &exec(
            1,
            1_000,
            ExecutionEventKind::ToolStarted {
                call_id: "spoof".to_owned(),
                name: "bash".to_owned(),
                arguments: serde_json::json!({}),
                activity: None,
            },
        ),
        1_000,
    );
    transcript.apply(
        &exec(
            2,
            1_100,
            ExecutionEventKind::ToolFinished {
                call_id: "spoof".to_owned(),
                output: append_json.to_owned(),
                is_error: false,
            },
        ),
        1_100,
    );
    assert!(transcript.take_live_library_events().is_empty());

    // 2. Failed library tool call is ignored.
    transcript.apply(
        &exec(
            3,
            1_200,
            ExecutionEventKind::ToolStarted {
                call_id: "failed-lib".to_owned(),
                name: "library".to_owned(),
                arguments: serde_json::json!({}),
                activity: None,
            },
        ),
        1_200,
    );
    transcript.apply(
        &exec(
            4,
            1_300,
            ExecutionEventKind::ToolFinished {
                call_id: "failed-lib".to_owned(),
                output: append_json.to_owned(),
                is_error: true,
            },
        ),
        1_300,
    );
    assert!(transcript.take_live_library_events().is_empty());

    // 3. Verified library tool call attaches card to the agent reply and emits live refresh.
    transcript.apply(
        &exec(
            5,
            1_400,
            ExecutionEventKind::ToolStarted {
                call_id: "real-lib".to_owned(),
                name: "library".to_owned(),
                arguments: serde_json::json!({}),
                activity: None,
            },
        ),
        1_400,
    );
    transcript.apply(
        &exec(
            6,
            1_500,
            ExecutionEventKind::ToolFinished {
                call_id: "real-lib".to_owned(),
                output: append_json.to_owned(),
                is_error: false,
            },
        ),
        1_500,
    );
    let live = transcript.take_live_library_events();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].slug, "shopping-cart");
    assert_eq!(live[0].item_label.as_deref(), Some("Milk"));

    transcript.apply(
        &exec(
            7,
            1_600,
            ExecutionEventKind::AssistantMessage {
                text: "Added Milk to your [Shopping Cart](renoa-library:shopping-cart).".to_owned(),
                note: false,
            },
        ),
        1_600,
    );
    assert_eq!(transcript.lines().len(), 1);
    assert_eq!(transcript.lines()[0].library_updates.len(), 1);
    assert_eq!(
        transcript.lines()[0].library_updates[0].headline(),
        "Updated Shopping Cart"
    );
    assert_eq!(
        transcript.lines()[0].library_updates[0].detail().as_deref(),
        Some("Added Milk")
    );
}

#[test]
fn delegated_agent_request_library_edit_emits_live_refresh() {
    let mut transcript = Transcript::default();
    let task_id = TaskId::new();
    let append_json = r#"{"action":"append","slug":"shopping-cart","title":"Shopping Cart","kind":"living","revision":"b1:2","block_count":1,"updated_by":"agent","block_id":"groceries","item_label":"Bread"}"#;

    // Incoming agent-to-agent Request command (tracked in request_lines as an exchange pill).
    let req = from_agent(
        task_id,
        1,
        "Renoa",
        AgentMessageKind::Request,
        "Add Bread to the Shopping Cart",
    );
    let cmd = command_id_of(&req);
    transcript.apply(&req, 1_000);
    let exec = |seq, ms, kind| TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: seq,
        kind: TaskEventKind::ExecutionEvent {
            command_id: cmd,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id: ExecutionId::new(),
                sequence: seq,
                recorded_at_ms: ms,
                kind,
            },
        },
    };
    transcript.apply(
        &exec(
            2,
            1_100,
            ExecutionEventKind::ToolStarted {
                call_id: "delegated-lib".to_owned(),
                name: "library".to_owned(),
                arguments: serde_json::json!({}),
                activity: None,
            },
        ),
        1_100,
    );
    transcript.apply(
        &exec(
            3,
            1_200,
            ExecutionEventKind::ToolFinished {
                call_id: "delegated-lib".to_owned(),
                output: append_json.to_owned(),
                is_error: false,
            },
        ),
        1_200,
    );
    let live = transcript.take_live_library_events();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].slug, "shopping-cart");
    assert_eq!(live[0].item_label.as_deref(), Some("Bread"));
}

#[test]
fn owner_command_attachments_survive_projection_including_attachment_only_messages() {
    let mut transcript = Transcript::default();
    let attachment = renoa_protocol::Attachment::new(
        uuid::Uuid::new_v4(),
        "screenshot.png".to_owned(),
        "image/png".to_owned(),
    )
    .expect("valid attachment");
    let event = said(
        TaskId::new(),
        1,
        CommandInput::Text {
            text: String::new(),
            context: None,
            author: renoa_protocol::Author::Principal,
            quiet: false,
            steer: true,
            attachments: vec![attachment.clone()],
        },
    );
    transcript.apply(&event, 1_000);
    assert_eq!(transcript.lines().len(), 1);
    assert_eq!(transcript.lines()[0].speaker, Speaker::Owner);
    assert_eq!(transcript.lines()[0].text, "");
    assert_eq!(transcript.lines()[0].attachments, vec![attachment]);
}
