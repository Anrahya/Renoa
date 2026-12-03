//! Pluggable CLI harness runner with process-group cancellation and NDJSON
//! streaming.

pub mod agy;
pub mod claude;

use std::{process::Stdio, time::Duration};

use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use renoa_protocol::normalize_activity;
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader},
    process::{Child, Command},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

use crate::config::{HarnessKind, TargetConfig};

const STOP_GRACE_PERIOD: Duration = Duration::from_secs(3);
const STDERR_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_STDERR_BYTES: usize = 16 * 1024;
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const MAX_STREAMED_BYTES: usize = 512 * 1024;
const MAX_DELTA_CHUNK_BYTES: usize = 16 * 1024;

/// Inputs to one CLI turn.
#[derive(Debug, Clone)]
pub struct TurnRequest {
    pub prompt: String,
    pub session_id: Option<String>,
}

/// Streaming updates emitted while a CLI turn runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarnessEvent {
    SessionId(String),
    TextDelta(String),
    TextReset,
    Activity(String),
}

/// Terminal outcome of one CLI invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnOutput {
    pub text: String,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnFailure {
    Cancelled,
    Failed(String),
}

enum StreamParser {
    Claude(claude::ClaudeParser),
    Agy(agy::AgyParser),
}

impl StreamParser {
    fn parse_line(&mut self, line: &str, sink: &mut Vec<HarnessEvent>) {
        match self {
            Self::Claude(parser) => parser.parse_line(line, sink),
            Self::Agy(parser) => parser.parse_line(line, sink),
        }
    }

    fn finish(self, exit_ok: bool, exit_desc: &str, stderr: &str) -> Result<TurnOutput, String> {
        match self {
            Self::Claude(parser) => parser.finish(exit_ok, exit_desc, stderr),
            Self::Agy(parser) => parser.finish(exit_ok, exit_desc, stderr),
        }
    }
}

/// Runs one headless turn for `target` using its configured [`HarnessKind`].
///
/// # Errors
///
/// Returns [`TurnFailure::Cancelled`] when `cancel` fires or
/// [`TurnFailure::Failed`] if spawning fails or the CLI reports an error.
pub async fn run_turn(
    target: &TargetConfig,
    request: &TurnRequest,
    sink: mpsc::Sender<HarnessEvent>,
    cancel: CancellationToken,
) -> Result<TurnOutput, TurnFailure> {
    if cancel.is_cancelled() {
        return Err(TurnFailure::Cancelled);
    }
    let (args, stdin_payload, mut parser) = match target.harness {
        HarnessKind::ClaudeCode => (
            claude::build_args(target, request),
            claude::encode_stdin(&request.prompt),
            StreamParser::Claude(claude::ClaudeParser::default()),
        ),
        HarnessKind::Agy => (
            agy::build_args(target, request),
            agy::encode_stdin(&request.prompt),
            StreamParser::Agy(agy::AgyParser::default()),
        ),
    };

    let (mut child, child_pid, stdin, stdout, stderr) = spawn_harness_child(target, &args)?;
    let stdin_task = tokio::spawn(write_and_close_stdin(stdin, stdin_payload));
    let stderr_task = tokio::spawn(read_bounded_stderr(stderr));
    let mut reader = BufReader::new(stdout);
    let mut line_buf = Vec::new();
    let mut parsed_events = Vec::new();

    loop {
        line_buf.clear();
        tokio::select! {
            () = cancel.cancelled() => {
                stdin_task.abort();
                terminate_process_group(&mut child, child_pid).await;
                stderr_task.abort();
                return Err(TurnFailure::Cancelled);
            }
            read = read_line_bounded(&mut reader, &mut line_buf) => {
                match read {
                    Ok(0) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&line_buf);
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            parsed_events.clear();
                            parser.parse_line(trimmed, &mut parsed_events);
                            if !forward_events(&sink, &mut parsed_events, &cancel).await {
                                stdin_task.abort();
                                terminate_process_group(&mut child, child_pid).await;
                                stderr_task.abort();
                                return Err(TurnFailure::Cancelled);
                            }
                        }
                    }
                    Err(error) => {
                        stdin_task.abort();
                        terminate_process_group(&mut child, child_pid).await;
                        stderr_task.abort();
                        return Err(TurnFailure::Failed(format!("failed reading CLI stdout: {error}")));
                    }
                }
            }
        }
    }

    let status = tokio::select! {
        () = cancel.cancelled() => {
            stdin_task.abort();
            terminate_process_group(&mut child, child_pid).await;
            stderr_task.abort();
            return Err(TurnFailure::Cancelled);
        }
        status = child.wait() => {
            stdin_task.abort();
            status.map_err(|error| TurnFailure::Failed(format!("failed waiting for CLI: {error}")))?
        }
    };
    let stderr_abort = stderr_task.abort_handle();
    let stderr_text =
        if let Ok(joined) = tokio::time::timeout(STDERR_DRAIN_TIMEOUT, stderr_task).await {
            joined.unwrap_or_default()
        } else {
            stderr_abort.abort();
            String::new()
        };
    let exit_desc = status.code().map_or_else(
        || "terminated by signal".to_owned(),
        |code| format!("exit code {code}"),
    );

    parser
        .finish(status.success(), &exit_desc, &stderr_text)
        .map_err(TurnFailure::Failed)
}

fn spawn_harness_child(
    target: &TargetConfig,
    args: &[String],
) -> Result<
    (
        Child,
        Option<u32>,
        tokio::process::ChildStdin,
        tokio::process::ChildStdout,
        tokio::process::ChildStderr,
    ),
    TurnFailure,
> {
    let mut command = Command::new(target.executable());
    command
        .args(args)
        .current_dir(&target.workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| {
        TurnFailure::Failed(format!(
            "failed to start `{}`: {error}",
            target.executable().display()
        ))
    })?;
    let pid = child.id();
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| TurnFailure::Failed("child stdin was not piped".to_owned()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| TurnFailure::Failed("child stdout was not piped".to_owned()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| TurnFailure::Failed("child stderr was not piped".to_owned()))?;
    Ok((child, pid, stdin, stdout, stderr))
}

async fn write_and_close_stdin(mut stdin: tokio::process::ChildStdin, payload: Vec<u8>) {
    let _ = stdin.write_all(&payload).await;
    let _ = stdin.shutdown().await;
}

async fn forward_events(
    sink: &mpsc::Sender<HarnessEvent>,
    events: &mut Vec<HarnessEvent>,
    cancel: &CancellationToken,
) -> bool {
    for event in events.drain(..) {
        match event {
            HarnessEvent::TextDelta(text) => {
                for chunk in chunk_utf8(&text, MAX_DELTA_CHUNK_BYTES) {
                    tokio::select! {
                        () = cancel.cancelled() => return false,
                        sent = sink.send(HarnessEvent::TextDelta(chunk.to_owned())) => {
                            if sent.is_err() {
                                return true;
                            }
                        }
                    }
                }
            }
            other => {
                tokio::select! {
                    () = cancel.cancelled() => return false,
                    sent = sink.send(other) => {
                        if sent.is_err() {
                            return true;
                        }
                    }
                }
            }
        }
    }
    true
}

pub(crate) fn valid_session_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.len() > 256
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    Some(trimmed.to_owned())
}

pub(crate) fn push_bounded(buf: &mut String, piece: &str) {
    let remaining = MAX_STREAMED_BYTES.saturating_sub(buf.len());
    if remaining == 0 {
        return;
    }
    let mut end = piece.len().min(remaining);
    while !piece.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    buf.push_str(&piece[..end]);
}

pub(crate) fn emit_activity(sink: &mut Vec<HarnessEvent>, raw: &str) {
    if let Some(clean) = normalize_activity(raw) {
        sink.push(HarnessEvent::Activity(clean));
    }
}

fn chunk_utf8(text: &str, max_bytes: usize) -> Vec<&str> {
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + max_bytes).min(text.len());
        while !text.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        chunks.push(&text[start..end]);
        start = end;
    }
    chunks
}

async fn read_line_bounded<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> std::io::Result<usize> {
    let mut total = 0;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(total);
        }
        let newline = available.iter().position(|&byte| byte == b'\n');
        let take = newline.map_or(available.len(), |index| index + 1);
        let remaining_cap = MAX_LINE_BYTES.saturating_sub(buf.len());
        let copy = take.min(remaining_cap);
        buf.extend_from_slice(&available[..copy]);
        reader.consume(take);
        total += take;
        if newline.is_some() {
            return Ok(total);
        }
    }
}

async fn read_bounded_stderr(mut stderr: tokio::process::ChildStderr) -> String {
    let mut collected = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        match stderr.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let remaining = MAX_STDERR_BYTES.saturating_sub(collected.len());
                if remaining > 0 {
                    collected.extend_from_slice(&chunk[..read.min(remaining)]);
                }
            }
        }
    }
    String::from_utf8_lossy(&collected).trim().to_owned()
}

async fn terminate_process_group(child: &mut Child, pid: Option<u32>) {
    if let Some(raw_pid) = pid
        && let Ok(pgid) = i32::try_from(raw_pid)
        && pgid > 0
    {
        let group = Pid::from_raw(pgid);
        let _ = killpg(group, Signal::SIGINT);
        let _ = tokio::time::timeout(STOP_GRACE_PERIOD, child.wait()).await;
        // Reap any surviving grandchildren in the process group even if the direct
        // child exited promptly on SIGINT.
        let _ = killpg(group, Signal::SIGKILL);
        let _ = child.wait().await;
    } else {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}
