//! Wire framing and bounded line reading for the persistent `model-provider-node` worker.

use std::{fmt, num::NonZeroU32, path::Path};

use renoa_agent::ModelError;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt as _, BufReader},
    process::ChildStdout,
};

use crate::model_bridge::{ControlAction, ModelBridgeConfig, OUTPUT_LIMIT, model_error};

pub(super) const WORKER_PROTOCOL_VERSION: u32 = 1;
/// Bounds a single JSONL line from worker stdout to 16 MiB plus wrapper overhead
/// so a misbehaving worker cannot cause unbounded memory growth.
pub(super) const MAX_WORKER_LINE_BYTES: usize = OUTPUT_LIMIT + 16 * 1_024;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum InboundWorkerMessage {
    Ready {
        protocol: u32,
    },
    Envelope {
        id: u64,
        envelope: serde_json::Value,
    },
    Record {
        id: u64,
        record: serde_json::Value,
    },
    End {
        id: u64,
    },
}

#[derive(Serialize)]
struct ControlRequest<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    id: u64,
    action: &'a str,
    provider: &'a str,
    auth_store: &'a Path,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_spec: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<&'a str>,
}

pub(super) fn encode_control_request(
    id: u64,
    action: ControlAction,
    config: &ModelBridgeConfig,
) -> Result<Vec<u8>, ModelError> {
    let mut bytes = serde_json::to_vec(&ControlRequest {
        kind: "request",
        id,
        action: action.as_str(),
        provider: config.provider(),
        auth_store: config.credential_store(),
        model: config.model(),
        model_spec: config.model_spec(),
        reasoning: config.reasoning().map(crate::ReasoningLevel::as_str),
    })
    .map_err(|error| model_error("encode worker control request", error))?;
    bytes.push(b'\n');
    Ok(bytes)
}

#[derive(Serialize)]
struct StreamHeader<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    id: u64,
    action: &'static str,
    provider: &'a str,
    auth_store: &'a Path,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_spec: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<&'a str>,
    max_output_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
}

pub(super) fn encode_stream_request(
    id: u64,
    config: &ModelBridgeConfig,
    max_output_tokens: NonZeroU32,
    request_json: &[u8],
) -> Result<Vec<u8>, ModelError> {
    let mut prefix = serde_json::to_vec(&StreamHeader {
        kind: "request",
        id,
        action: "stream",
        provider: config.provider(),
        auth_store: config.credential_store(),
        model: config.model(),
        model_spec: config.model_spec(),
        reasoning: config.reasoning().map(crate::ReasoningLevel::as_str),
        max_output_tokens: max_output_tokens.get(),
        session_id: config.session_id().map(|session| session.to_string()),
    })
    .map_err(|error| model_error("encode worker stream request", error))?;
    if prefix.pop() != Some(b'}') {
        return Err(ModelError::new(
            "cannot encode worker stream request: serialized header was not a JSON object",
        ));
    }
    // Splice the pre-serialized ModelRequest JSON directly without building an
    // intermediate serde_json::Value DOM for multi-megabyte prompts.
    prefix.reserve(13 + request_json.len());
    prefix.extend_from_slice(b",\"request\":");
    prefix.extend_from_slice(request_json);
    prefix.extend_from_slice(b"}\n");
    Ok(prefix)
}

pub(super) fn cancel_line(id: u64) -> Vec<u8> {
    format!("{{\"type\":\"cancel\",\"id\":{id}}}\n").into_bytes()
}

pub(super) enum ReadyError {
    ExitedBeforeReady,
    Io(std::io::Error),
    TooLong,
    UnsupportedProtocol(u32),
    UnexpectedFrame,
    InvalidJson(serde_json::Error),
}

impl fmt::Display for ReadyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExitedBeforeReady => f.write_str("persistent model worker exited before ready"),
            Self::Io(error) => {
                write!(f, "cannot read persistent model worker ready line: {error}")
            }
            Self::TooLong => f.write_str("persistent model worker ready line exceeded limit"),
            Self::UnsupportedProtocol(protocol) => {
                write!(f, "unsupported persistent model worker protocol {protocol}")
            }
            Self::UnexpectedFrame => {
                f.write_str("persistent model worker sent an unexpected startup frame")
            }
            Self::InvalidJson(error) => {
                write!(
                    f,
                    "persistent model worker sent invalid startup JSON: {error}"
                )
            }
        }
    }
}

pub(super) fn validate_ready(
    read: Result<LineRead, LineReadError>,
    line: &[u8],
) -> Result<(), ReadyError> {
    match read {
        Ok(LineRead::Eof) => return Err(ReadyError::ExitedBeforeReady),
        Err(LineReadError::Io(error)) => return Err(ReadyError::Io(error)),
        Err(LineReadError::TooLong) => return Err(ReadyError::TooLong),
        Ok(LineRead::Line) => {}
    }
    match serde_json::from_slice::<InboundWorkerMessage>(line) {
        Ok(InboundWorkerMessage::Ready { protocol }) if protocol == WORKER_PROTOCOL_VERSION => {
            Ok(())
        }
        Ok(InboundWorkerMessage::Ready { protocol }) => {
            Err(ReadyError::UnsupportedProtocol(protocol))
        }
        Ok(_) => Err(ReadyError::UnexpectedFrame),
        Err(error) => Err(ReadyError::InvalidJson(error)),
    }
}

pub(super) enum LineRead {
    Line,
    Eof,
}

pub(super) enum LineReadError {
    Io(std::io::Error),
    TooLong,
}

pub(super) async fn read_bounded_line(
    reader: &mut BufReader<ChildStdout>,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<LineRead, LineReadError> {
    loop {
        let available = reader.fill_buf().await.map_err(LineReadError::Io)?;
        if available.is_empty() {
            return Ok(if buf.is_empty() {
                LineRead::Eof
            } else {
                LineRead::Line
            });
        }
        if let Some(newline) = available.iter().position(|&byte| byte == b'\n') {
            if buf.len().saturating_add(newline) > max_bytes {
                return Err(LineReadError::TooLong);
            }
            buf.extend_from_slice(&available[..newline]);
            reader.consume(newline + 1);
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(LineRead::Line);
        }
        let len = available.len();
        if buf.len().saturating_add(len) > max_bytes {
            return Err(LineReadError::TooLong);
        }
        buf.extend_from_slice(available);
        reader.consume(len);
    }
}
