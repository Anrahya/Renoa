use renoa_agent::ContentBlock;
use renoa_agent_loop::{AgentCommand, ContextContribution, TurnContext};
use renoa_kernel::{AgentId, Command, CommandId, SessionId};
use tempfile::tempdir;

use super::{LocalSession, LocalSessionError, PromptAdmission};

fn session(directory: &std::path::Path) -> LocalSession {
    LocalSession::create(
        directory.join("kernel.sqlite3"),
        AgentId::new(),
        SessionId::new(),
    )
    .expect("create local session")
}

fn admit(session: &LocalSession, command_id: CommandId, command: &serde_json::Value) {
    session
        .kernel
        .submit(
            session.session_id,
            Command::new(command_id, command.clone()),
        )
        .expect("admit command");
}

#[test]
fn a_retry_gets_the_admitted_command_and_a_new_prompt_gets_the_previous_time() {
    let directory = tempdir().expect("temporary directory");
    let session = session(directory.path());
    let command_id = CommandId::new();
    let content = vec![ContentBlock::text("hello")];
    assert_eq!(
        session
            .prompt_admission(command_id, &content)
            .expect("first"),
        PromptAdmission::New {
            previous_observed_at: None
        }
    );
    let entries = TurnContext::new(vec![
        ContextContribution::plugin("renoa.time", "first").expect("entry"),
    ])
    .expect("context");
    let first = AgentCommand::observed(content.clone(), 1_000, entries).expect("command");
    admit(
        &session,
        command_id,
        &serde_json::to_value(&first).expect("encode"),
    );

    assert_eq!(
        session
            .prompt_admission(command_id, &content)
            .expect("retry"),
        PromptAdmission::Admitted(first)
    );
    assert_eq!(
        session
            .prompt_admission(CommandId::new(), &content)
            .expect("next"),
        PromptAdmission::New {
            previous_observed_at: Some(1_000)
        }
    );
}

#[test]
fn a_command_stored_with_turn_timing_is_reused_and_times_the_next_prompt() {
    let directory = tempdir().expect("temporary directory");
    let session = session(directory.path());
    let command_id = CommandId::new();
    let stored = serde_json::json!({
        "content": [{"type": "text", "text": "hello"}],
        "turn_timing": {
            "observed_at": "1970-01-01T00:00:02Z[UTC]",
            "observed_at_unix_ms": 2_000,
        },
    });
    admit(&session, command_id, &stored);

    let PromptAdmission::Admitted(replayed) = session
        .prompt_admission(command_id, &[ContentBlock::text("hello")])
        .expect("recover the stored command")
    else {
        panic!("a retry must reuse the stored command");
    };
    assert_eq!(
        serde_json::to_value(&replayed).expect("re-encode"),
        stored,
        "the stored command is reused byte for byte"
    );
    assert_eq!(
        session
            .prompt_admission(CommandId::new(), &[ContentBlock::text("next")])
            .expect("next"),
        PromptAdmission::New {
            previous_observed_at: Some(2_000)
        }
    );
}

#[test]
fn reused_command_id_with_different_prompt_still_conflicts() {
    let directory = tempdir().expect("temporary directory");
    let session = session(directory.path());
    let command_id = CommandId::new();
    let first = AgentCommand::observed(
        vec![ContentBlock::text("first")],
        1_000,
        TurnContext::default(),
    )
    .expect("command");
    admit(
        &session,
        command_id,
        &serde_json::to_value(first).expect("encode"),
    );

    assert!(matches!(
        session.prompt_admission(command_id, &[ContentBlock::text("different")]),
        Err(LocalSessionError::CommandConflict { .. })
    ));
}

#[test]
fn command_history_messages_and_has_other_history_respect_receipted_operations() {
    use renoa_agent::Message;
    use renoa_agent_loop::{MESSAGE_EVENT_KIND, RECEIPTED_EVENT_KIND};
    use renoa_kernel::{
        Checkpoint, LoopBinding, LoopDecision, LoopError, LoopInput, LoopPlugin, NewEvent, Runtime,
    };
    use std::sync::Arc;

    struct EmitLoop;
    impl LoopPlugin for EmitLoop {
        fn decide(&self, input: LoopInput) -> Result<LoopDecision, LoopError> {
            let receipted = input
                .command
                .content()
                .get("receipted")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let mut events = vec![NewEvent::new(
                MESSAGE_EVENT_KIND,
                serde_json::to_value(Message::user_text("hi")).expect("user"),
            )];
            if receipted {
                events.push(NewEvent::new(RECEIPTED_EVENT_KIND, serde_json::json!({})));
            }
            Ok(LoopDecision::Complete {
                checkpoint: Checkpoint::new(1, serde_json::json!({})),
                events,
            })
        }
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");
    let directory = tempdir().expect("temporary directory");
    let session = session(directory.path());
    let runtime = Runtime::new(
        LoopBinding::new("emit", "1", Arc::new(EmitLoop)),
        1,
        "emit-1",
        Vec::new(),
    )
    .expect("runtime");

    let receipted_cmd = CommandId::new();
    admit(
        &session,
        receipted_cmd,
        &serde_json::json!({ "receipted": true }),
    );
    rt.block_on(session.kernel.drive(session.session_id, &runtime))
        .expect("drive receipted");

    let normal_cmd = CommandId::new();
    admit(
        &session,
        normal_cmd,
        &serde_json::json!({ "receipted": false }),
    );
    rt.block_on(session.kernel.drive(session.session_id, &runtime))
        .expect("drive normal");

    // Receipted command is hidden from command_history, visible in command_messages,
    // and does NOT count as earlier visible conversation history for normal_cmd.
    assert!(
        session
            .command_history(receipted_cmd)
            .expect("receipted history")
            .is_empty()
    );
    assert_eq!(
        session
            .command_messages(receipted_cmd)
            .expect("receipted messages")
            .len(),
        1
    );
    assert_eq!(
        session
            .command_history(normal_cmd)
            .expect("normal history")
            .len(),
        1
    );
    assert!(
        !session
            .has_other_history(normal_cmd)
            .expect("only earlier command is receipted")
    );
    assert!(
        session
            .has_other_history(CommandId::new())
            .expect("normal_cmd counts as visible history")
    );
}
