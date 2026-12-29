use std::fs;

use renoa_agent::{ContentBlock, Tool, ToolCall, invoke_tool};
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;

use super::Bash;
use crate::output::MAX_TOOL_OUTPUT_BYTES;

#[test]
fn timeout_contract_is_bounded_and_unambiguous() {
    let directory = tempdir().expect("temporary directory");
    let bash = Bash::new(std::sync::Arc::new(directory.path().to_path_buf()));

    assert_eq!(
        bash.spec().input_schema["properties"]["timeout_seconds"],
        serde_json::json!({
            "type": "integer",
            "minimum": 1,
            "maximum": 21600,
            "default": 120,
            "description": "Maximum execution time in seconds: at most 1800 unless background is set."
        })
    );
}

#[tokio::test]
async fn timeout_input_is_validated_before_the_command_starts() {
    let directory = tempdir().expect("temporary directory");
    let bash = Bash::new(std::sync::Arc::new(directory.path().to_path_buf()));

    for timeout in [
        serde_json::json!(0),
        serde_json::json!(1801),
        serde_json::json!(1.5),
        serde_json::json!("1"),
        serde_json::Value::Null,
    ] {
        let call = ToolCall {
            id: "bash-invalid-timeout".to_owned(),
            name: "bash".to_owned(),
            arguments: serde_json::json!({
                "command": "printf ran > should-not-exist",
                "timeout_seconds": timeout
            }),
            thought_signature: None,
            namespace: None,
        };
        let result = invoke_tool(Some(&bash), call, CancellationToken::new(), None)
            .await
            .expect("invalid input has a definite result");

        assert!(result.is_error);
    }
    assert!(!directory.path().join("should-not-exist").exists());

    let accepted = invoke_tool(
        Some(&bash),
        ToolCall {
            id: "bash-maximum-timeout".to_owned(),
            name: "bash".to_owned(),
            arguments: serde_json::json!({
                "command": "printf accepted",
                "timeout_seconds": 1800
            }),
            thought_signature: None,
            namespace: None,
        },
        CancellationToken::new(),
        None,
    )
    .await
    .expect("maximum timeout has a definite result");
    assert!(!accepted.is_error);
}

#[tokio::test]
async fn large_shell_output_is_bounded_and_keeps_the_tail() {
    let directory = tempdir().expect("temporary directory");
    let bash = Bash::new(std::sync::Arc::new(directory.path().to_path_buf()));
    let call = ToolCall {
        id: "bash-output".to_owned(),
        name: "bash".to_owned(),
        arguments: serde_json::json!({
            "command": "printf 'early-marker\\n'; head -c 60000 /dev/zero | tr '\\0' x; printf '\\nfinal-marker\\n'"
        }),
        thought_signature: None,
        namespace: None,
    };

    let result = invoke_tool(Some(&bash), call, CancellationToken::new(), None)
        .await
        .expect("shell result is definite");
    let [ContentBlock::Text { text }] = result.content.as_slice() else {
        panic!("bash did not return one text block")
    };

    assert!(text.len() <= MAX_TOOL_OUTPUT_BYTES);
    assert!(text.contains("final-marker"));
    assert!(text.contains("Earlier command output was truncated"));
}

#[tokio::test]
async fn shell_can_access_hidden_workspace_files() {
    let directory = tempdir().expect("temporary directory");
    fs::write(directory.path().join(".hidden"), "hidden-marker\n").expect("write hidden fixture");
    let bash = Bash::new(std::sync::Arc::new(directory.path().to_path_buf()));
    let call = ToolCall {
        id: "bash-hidden".to_owned(),
        name: "bash".to_owned(),
        arguments: serde_json::json!({ "command": "cat -- .hidden" }),
        thought_signature: None,
        namespace: None,
    };

    let result = invoke_tool(Some(&bash), call, CancellationToken::new(), None)
        .await
        .expect("shell result is definite");
    assert!(!result.is_error);
    let [ContentBlock::Text { text }] = result.content.as_slice() else {
        panic!("bash did not return one text block")
    };
    assert!(text.contains("hidden-marker"));
}

#[tokio::test]
async fn a_finished_shell_cannot_leave_background_descendants_or_hold_output_open() {
    let directory = tempdir().expect("temporary directory");
    let bash = Bash::new(std::sync::Arc::new(directory.path().to_path_buf()));
    let call = ToolCall {
        id: "bash-background-descendant".to_owned(),
        name: "bash".to_owned(),
        arguments: serde_json::json!({
            "command": "bash -c 'trap \"\" TERM; exec sleep 60' & child=$!; printf '%s' \"$child\" > child.pid"
        }),
        thought_signature: None,
        namespace: None,
    };

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        invoke_tool(Some(&bash), call, CancellationToken::new(), None),
    )
    .await
    .expect("finished shell must clean descendants promptly")
    .expect("descendant cleanup has a definite result");

    assert!(!result.is_error);
    let pid = fs::read_to_string(directory.path().join("child.pid"))
        .expect("read descendant pid")
        .parse::<i32>()
        .expect("parse descendant pid");
    assert_eq!(
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None),
        Err(nix::errno::Errno::ESRCH)
    );
}
