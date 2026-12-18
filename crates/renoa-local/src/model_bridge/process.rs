//! One-shot subprocess transport and response envelope decoding for `model_bridge`.

use std::{fmt::Write as _, io};

use renoa_agent::{InferenceOutcome, ModelError, ModelErrorKind, ModelFailureDiagnostic};
use serde::{Deserialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

use super::{CONTROL_ACTION_TIMEOUT, ModelBridgeConfig, OUTPUT_LIMIT};
use crate::{
    model_catalog::ReasoningLevel,
    process::{child_pid_raw, stop_process_group_raw},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlAction {
    Catalog,
    Describe,
}

impl ControlAction {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Describe => "describe",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BridgeAction {
    Control(ControlAction),
    Stream,
}

impl BridgeAction {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Control(action) => action.as_str(),
            Self::Stream => "stream",
        }
    }
}

#[derive(Clone, Deserialize)]
pub(crate) struct BridgeDescription {
    pub(crate) context_window_tokens: u64,
    pub(crate) max_output_tokens: u64,
    pub(crate) model_binding_id: String,
    pub(crate) model_spec: String,
    pub(crate) reasoning_level: ReasoningLevel,
}

#[derive(Deserialize)]
struct BridgeEnvelope<T> {
    ok: bool,
    response: Option<T>,
    error: Option<String>,
    #[serde(default)]
    error_kind: Option<ModelErrorKind>,
    #[serde(default)]
    inference_outcome: Option<InferenceOutcome>,
    #[serde(default)]
    diagnostic: Option<ModelFailureDiagnostic>,
}

pub(crate) async fn describe_bridge(
    config: &ModelBridgeConfig,
) -> Result<BridgeDescription, ModelError> {
    let output = run_bridge(config, ControlAction::Describe, CancellationToken::new()).await?;
    decode_response(&output)
}

pub(crate) async fn run_bridge(
    config: &ModelBridgeConfig,
    action: ControlAction,
    cancellation: CancellationToken,
) -> Result<Vec<u8>, ModelError> {
    if let Some(worker) = config.worker() {
        return worker.run_control(config, action, cancellation).await;
    }
    let mut child = config
        .command(BridgeAction::Control(action), None)
        .spawn()
        .map_err(|error| model_error("start model adapter", error))?;
    let pid = child_pid_raw(&child)
        .map_err(|error| ModelError::new(format!("model adapter ownership failed: {error}")))?;
    let (Some(stdin), Some(stdout_pipe), Some(stderr_pipe)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let _ = stop_bridge_child(&mut child, pid).await;
        return Err(ModelError::new(
            "model adapter standard I/O pipes are unavailable",
        ));
    };
    drop(stdin);
    let stdout = drain(stdout_pipe);
    let stderr = drain(stderr_pipe);
    let exit = tokio::select! {
        biased;
        () = cancellation.cancelled() => {
            stop_bridge_child(&mut child, pid).await?;
            ProcessExit::Cancelled
        }
        status = child.wait() => ProcessExit::Finished(
            status.map_err(|error| model_error("wait for model adapter", error))?
        ),
        () = tokio::time::sleep(CONTROL_ACTION_TIMEOUT) => {
            stop_bridge_child(&mut child, pid).await?;
            ProcessExit::TimedOut
        }
    };
    if matches!(&exit, ProcessExit::Finished(_)) {
        stop_bridge_child(&mut child, pid).await?;
    }
    let stdout = join_output(stdout, "stdout").await?;
    let stderr = join_output(stderr, "stderr").await?;
    let status = match exit {
        ProcessExit::Finished(status) => status,
        ProcessExit::Cancelled => return Err(ModelError::cancelled("model request was cancelled")),
        ProcessExit::TimedOut => {
            return Err(ModelError::timeout(
                "model adapter control action exceeded its 30-second deadline",
            ));
        }
    };
    if !status.success() {
        return Err(ModelError::new(format!(
            "model adapter exited with {status}: {}",
            String::from_utf8_lossy(&stderr.bytes)
        )));
    }
    if stdout.truncated {
        return Err(ModelError::new("model adapter response exceeded 16 MiB"));
    }
    Ok(stdout.bytes)
}

pub(crate) fn decode_response<T: DeserializeOwned>(encoded: &[u8]) -> Result<T, ModelError> {
    let envelope: BridgeEnvelope<T> = serde_json::from_slice(encoded)
        .map_err(|error| model_error("decode model adapter response", error))?;
    unwrap_envelope(envelope)
}

pub(crate) fn decode_response_value<T: DeserializeOwned>(
    encoded: serde_json::Value,
) -> Result<T, ModelError> {
    let envelope: BridgeEnvelope<T> = serde_json::from_value(encoded)
        .map_err(|error| model_error("decode model adapter response", error))?;
    unwrap_envelope(envelope)
}

fn unwrap_envelope<T>(envelope: BridgeEnvelope<T>) -> Result<T, ModelError> {
    if envelope.ok {
        return match (envelope.response, envelope.error) {
            (Some(response), None) => Ok(response),
            _ => Err(ModelError::new(
                "model adapter returned an invalid envelope",
            )),
        };
    }
    match envelope.error {
        Some(error) => Err(classified_error(
            error,
            envelope.error_kind,
            envelope.inference_outcome,
            envelope.diagnostic,
        )),
        None => Err(ModelError::new(
            "model adapter returned an invalid envelope",
        )),
    }
}

pub(crate) fn classified_error(
    message: String,
    kind: Option<ModelErrorKind>,
    inference_outcome: Option<InferenceOutcome>,
    diagnostic: Option<ModelFailureDiagnostic>,
) -> ModelError {
    let kind = kind.unwrap_or(ModelErrorKind::Unknown);
    let inference_outcome = inference_outcome.unwrap_or(InferenceOutcome::Unknown);
    ModelError::classified(kind, inference_outcome, message, diagnostic)
}

enum ProcessExit {
    Cancelled,
    TimedOut,
    Finished(std::process::ExitStatus),
}

pub(crate) async fn stop_bridge_child(
    child: &mut tokio::process::Child,
    pid: u32,
) -> Result<(), ModelError> {
    stop_process_group_raw(child, pid)
        .await
        .map_err(|error| ModelError::new(format!("model adapter cleanup failed: {error}")))
}

pub(crate) struct CapturedOutput {
    pub(crate) bytes: Vec<u8>,
    pub(crate) truncated: bool,
}

pub(crate) fn drain(
    mut reader: impl AsyncRead + Unpin + Send + 'static,
) -> JoinHandle<io::Result<CapturedOutput>> {
    tokio::spawn(async move {
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 8_192];
        let mut truncated = false;
        loop {
            let read = reader.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            let remaining = OUTPUT_LIMIT.saturating_sub(bytes.len());
            let retained = read.min(remaining);
            bytes.extend_from_slice(&buffer[..retained]);
            truncated |= retained < read;
        }
        Ok(CapturedOutput { bytes, truncated })
    })
}

pub(crate) async fn join_output(
    output: JoinHandle<io::Result<CapturedOutput>>,
    name: &str,
) -> Result<CapturedOutput, ModelError> {
    output
        .await
        .map_err(|error| ModelError::new(format!("model adapter {name} reader failed: {error}")))?
        .map_err(|error| model_error(&format!("read model adapter {name}"), error))
}

pub(crate) fn model_error(action: &str, error: impl std::fmt::Display) -> ModelError {
    ModelError::new(format!("cannot {action}: {error}"))
}

pub(super) fn sha256_hex(value: &[u8]) -> String {
    let mut encoded = String::with_capacity(64);
    for byte in Sha256::digest(value) {
        write!(&mut encoded, "{byte:02x}").expect("writing to a String cannot fail");
    }
    encoded
}
