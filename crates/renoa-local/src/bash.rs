use std::{path::PathBuf, sync::Arc, time::Duration};

use renoa_agent::{
    BoxFuture, ContentBlock, Tool, ToolCall, ToolError, ToolOutput, ToolSpec, ToolUpdates,
};
use serde::{Deserialize, Deserializer};
use serde_json::json;
use tokio::{process::Command, task::JoinHandle};
use tokio_util::sync::CancellationToken;

mod background;

use crate::{
    network_secrets::{ChildEnvironment, NetworkSecrets, SecretScrubber},
    output::{MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES, tail},
    process::{CapturedTail, child_pid, configure, drain_tail, join_tail, stop_process_group},
    tool_error::io_error,
    tool_input::{decode, non_empty},
};

const TRUNCATION_NOTICE: &str =
    "[Earlier command output was truncated; showing the final output.]\n";
const DEFAULT_TIMEOUT_SECONDS: u64 = 120;
const MAX_TIMEOUT_SECONDS: u64 = 1_800;

pub(crate) struct Bash {
    root: Arc<PathBuf>,
    spec: ToolSpec,
    network_secrets: Option<Arc<NetworkSecrets>>,
}

impl Bash {
    pub(crate) fn new(root: Arc<PathBuf>) -> Self {
        Self {
            root,
            network_secrets: None,
            spec: ToolSpec {
                name: "bash".to_owned(),
                description: format!(
                    "Run one shell command in the workspace and wait for it to finish. \
The default timeout is {DEFAULT_TIMEOUT_SECONDS} seconds; timeout_seconds may set it from 1 \
to {MAX_TIMEOUT_SECONDS} seconds. Output is capped at 2,000 lines or 50 KiB, preserving the \
final output. For work that takes minutes, such as a render or a download, set background: \
the call returns at once with a log file to check on, and the command runs for up to \
timeout_seconds (default {}, at most {}).",
                    background::DEFAULT_SECONDS,
                    background::MAX_SECONDS,
                ),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "minLength": 1 },
                        "timeout_seconds": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": background::MAX_SECONDS,
                            "default": DEFAULT_TIMEOUT_SECONDS,
                            "description": format!(
                                "Maximum execution time in seconds: at most \
                {MAX_TIMEOUT_SECONDS} unless background is set."
                            )
                        },
                        "background": {
                            "type": "boolean",
                            "default": false,
                            "description": "Return at once and run the command in the background."
                        }
                    },
                    "required": ["command"],
                    "additionalProperties": false
                }),
            },
        }
    }

    pub(crate) fn with_network_secrets(
        root: Arc<PathBuf>,
        network_secrets: Option<Arc<NetworkSecrets>>,
    ) -> Self {
        let mut bash = Self::new(root);
        bash.network_secrets = network_secrets;
        bash
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BashInput {
    command: String,
    #[serde(default, deserialize_with = "deserialize_timeout")]
    timeout_seconds: Option<u64>,
    #[serde(default)]
    background: bool,
}

fn deserialize_timeout<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    u64::deserialize(deserializer).map(Some)
}

impl Tool for Bash {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(
        &self,
        call: ToolCall,
        cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let input: BashInput = decode(call.arguments)?;
            non_empty("command", &input.command)?;
            let timeout_seconds = resolve_timeout(input.timeout_seconds, input.background)?;
            let egress = match &self.network_secrets {
                Some(secrets) => secrets.child_environment().await.map_err(|error| {
                    ToolError::invalid_input(format!("network secrets are unavailable: {error}"))
                })?,
                None => None,
            };
            if input.background {
                return background::start(
                    &self.root,
                    &input.command,
                    timeout_seconds,
                    egress.as_ref(),
                );
            }
            run_foreground(
                self.root.as_ref(),
                &input.command,
                timeout_seconds,
                egress.as_ref(),
                cancellation,
            )
            .await
        })
    }
}

async fn run_foreground(
    root: &std::path::Path,
    command: &str,
    timeout_seconds: u64,
    egress: Option<&ChildEnvironment>,
    cancellation: CancellationToken,
) -> Result<ToolOutput, ToolError> {
    let mut process = Command::new("/bin/bash");
    process.args(["-lc", command]).current_dir(root);
    configure(&mut process);
    apply_network_environment(&mut process, egress);
    let mut child = process
        .spawn()
        .map_err(|error| io_error("start shell", &error, false))?;
    let pid = child_pid(&child)?;
    let pipes = (child.stdout.take(), child.stderr.take());
    let (Some(stdout), Some(stderr)) = pipes else {
        stop_process_group(&mut child, pid).await?;
        return Err(ToolError::outcome_unknown(
            "shell did not expose its configured output pipes",
        ));
    };
    let stdout = drain_tail(stdout);
    let stderr = drain_tail(stderr);
    let deadline = tokio::time::sleep(Duration::from_secs(timeout_seconds));
    tokio::pin!(deadline);
    let exit = tokio::select! {
        biased;
        () = cancellation.cancelled() => {
            stop_process_group(&mut child, pid).await?;
            ProcessExit::Cancelled
        }
        status = child.wait() => ProcessExit::Finished(
            status.map_err(|error| ToolError::outcome_unknown(format!("cannot wait for shell: {error}")))?
        ),
        () = &mut deadline => {
            stop_process_group(&mut child, pid).await?;
            ProcessExit::TimedOut
        }
    };
    let status = match exit {
        ProcessExit::Cancelled => {
            collect_completion(stdout, stderr).await?;
            return Err(cancelled_error());
        }
        ProcessExit::TimedOut => {
            let (stdout, stderr) = collect_completion(stdout, stderr).await?;
            return Err(timeout_error(
                timeout_seconds,
                &stdout,
                &stderr,
                egress.map(ChildEnvironment::scrubber),
            ));
        }
        ProcessExit::Finished(status) => status,
    };
    stop_process_group(&mut child, pid).await?;
    let completion = collect_completion(stdout, stderr);
    tokio::pin!(completion);
    let (stdout, stderr) = tokio::select! {
        biased;
        () = cancellation.cancelled() => {
            stop_process_group(&mut child, pid).await?;
            completion.await?;
            return Err(cancelled_error());
        }
        output = &mut completion => output?,
        () = &mut deadline => {
            stop_process_group(&mut child, pid).await?;
            let (stdout, stderr) = completion.await?;
            return Err(timeout_error(
                timeout_seconds,
                &stdout,
                &stderr,
                egress.map(ChildEnvironment::scrubber),
            ));
        }
    };
    let rendered = render_process_output(
        &stdout,
        &stderr,
        status.code(),
        egress.map(ChildEnvironment::scrubber),
    );
    if !status.success() {
        return Err(ToolError::process_failed(rendered, true));
    }
    Ok(ToolOutput {
        content: vec![ContentBlock::text(rendered)],
        details: Some(json!({
            "exit_code": status.code(),
            "stdout_bytes": stdout.total_bytes,
            "stderr_bytes": stderr.total_bytes,
            "stdout_truncated": stdout.truncated(),
            "stderr_truncated": stderr.truncated()
        })),
        is_error: false,
        closing: None,
    })
}

enum ProcessExit {
    Cancelled,
    TimedOut,
    Finished(std::process::ExitStatus),
}

fn resolve_timeout(requested: Option<u64>, background: bool) -> Result<u64, ToolError> {
    let (default, max) = if background {
        (background::DEFAULT_SECONDS, background::MAX_SECONDS)
    } else {
        (DEFAULT_TIMEOUT_SECONDS, MAX_TIMEOUT_SECONDS)
    };
    let seconds = requested.unwrap_or(default);
    if (1..=max).contains(&seconds) {
        return Ok(seconds);
    }
    Err(ToolError::invalid_input(if background {
        format!("timeout_seconds must be between 1 and {max}")
    } else {
        format!(
            "timeout_seconds must be between 1 and {max}; for a longer command, set \
background: true"
        )
    }))
}

async fn collect_completion(
    stdout: JoinHandle<std::io::Result<CapturedTail>>,
    stderr: JoinHandle<std::io::Result<CapturedTail>>,
) -> Result<(CapturedTail, CapturedTail), ToolError> {
    let (stdout, stderr) = tokio::join!(join_tail(stdout), join_tail(stderr));
    Ok((stdout?, stderr?))
}

fn cancelled_error() -> ToolError {
    ToolError::cancelled(
        "bash execution was cancelled after its process group stopped",
        true,
    )
}

fn timeout_error(
    timeout_seconds: u64,
    stdout: &CapturedTail,
    stderr: &CapturedTail,
    scrubber: Option<&SecretScrubber>,
) -> ToolError {
    let unit = if timeout_seconds == 1 {
        "second"
    } else {
        "seconds"
    };
    let header = format!(
        "Command timed out after {timeout_seconds} {unit}. Its process group was stopped. \
The command may have made partial changes before it stopped.\n"
    );
    ToolError::timeout(
        render_captured_output(&header, stdout, stderr, scrubber),
        true,
    )
}

fn render_process_output(
    stdout: &CapturedTail,
    stderr: &CapturedTail,
    code: Option<i32>,
    scrubber: Option<&SecretScrubber>,
) -> String {
    let code = code.map_or_else(|| "unknown".to_owned(), |value| value.to_string());
    let header = format!("Process exited with code {code}.\n");
    render_captured_output(&header, stdout, stderr, scrubber)
}

fn render_captured_output(
    header: &str,
    stdout: &CapturedTail,
    stderr: &CapturedTail,
    scrubber: Option<&SecretScrubber>,
) -> String {
    // Scrub the captured foreground tails before rendering or bounding them.
    let mut body = String::new();
    append_output(&mut body, "stdout", stdout, scrubber);
    append_output(&mut body, "stderr", stderr, scrubber);

    let payload_limit = MAX_TOOL_OUTPUT_BYTES
        .saturating_sub(header.len())
        .saturating_sub(TRUNCATION_NOTICE.len());
    let (visible, additionally_truncated) = tail(&body, payload_limit, MAX_TOOL_OUTPUT_LINES);
    let truncated = additionally_truncated || stdout.truncated() || stderr.truncated();
    let mut rendered = String::with_capacity(MAX_TOOL_OUTPUT_BYTES);
    rendered.push_str(header);
    if truncated {
        rendered.push_str(TRUNCATION_NOTICE);
    }
    rendered.push_str(visible);
    rendered
}

fn append_output(
    rendered: &mut String,
    label: &str,
    output: &CapturedTail,
    scrubber: Option<&SecretScrubber>,
) {
    if output.bytes.is_empty() {
        return;
    }
    rendered.push_str(label);
    rendered.push_str(":\n");
    let text = String::from_utf8_lossy(&output.bytes);
    if let Some(scrubber) = scrubber {
        rendered.push_str(&scrubber.scrub_text(&text));
    } else {
        rendered.push_str(&text);
    }
    if !rendered.ends_with('\n') {
        rendered.push('\n');
    }
}

fn apply_network_environment(process: &mut Command, egress: Option<&ChildEnvironment>) {
    if let Some(egress) = egress {
        process.envs(
            egress
                .vars()
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_os_str())),
        );
    }
}

#[cfg(test)]
mod tests;
