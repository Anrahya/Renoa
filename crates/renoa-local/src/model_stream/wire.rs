//! Wire record decoding and stream state machine for `model_stream`.

use std::{collections::BTreeMap, time::Duration};

use renoa_agent::{
    AssistantDelta, InferenceOutcome, ModelError, ModelErrorKind, ModelEvent,
    ModelFailureDiagnostic, ModelResponse,
};
use serde::Deserialize;

use crate::model_bridge::{OUTPUT_LIMIT, classified_error, decode_response_value, model_error};

pub(super) const FIRST_OUTPUT_DEADLINE: Duration = Duration::from_mins(30);
pub(super) const STREAM_IDLE_DEADLINE: Duration = Duration::from_mins(30);
pub(super) const MODEL_TOTAL_DEADLINE: Duration = Duration::from_mins(30);

#[derive(Clone, Copy)]
pub(super) struct StreamDeadlines {
    pub(super) first_output: tokio::time::Instant,
    pub(super) idle: Duration,
    pub(super) total: tokio::time::Instant,
}

impl StreamDeadlines {
    pub(super) fn production(total: tokio::time::Instant) -> Self {
        Self {
            first_output: tokio::time::Instant::now() + FIRST_OUTPUT_DEADLINE,
            idle: STREAM_IDLE_DEADLINE,
            total,
        }
    }
}

#[derive(Debug)]
pub(super) enum ReadExit {
    Finished(Box<Result<ModelResponse, ModelError>>),
    Cancelled { may_have_dispatched: bool },
    ReceiverClosed,
}

pub(super) struct StreamReadState {
    pub(super) deadlines: StreamDeadlines,
    pub(super) idle_deadline: tokio::time::Instant,
    received_bytes: usize,
    pub(super) first_output_seen: bool,
    provider_traffic: bool,
    pub(super) terminal: Option<Box<Result<ModelResponse, ModelError>>>,
}

impl StreamReadState {
    pub(super) fn new(deadlines: StreamDeadlines) -> Self {
        Self {
            deadlines,
            idle_deadline: tokio::time::Instant::now() + deadlines.idle,
            received_bytes: 0,
            first_output_seen: false,
            provider_traffic: false,
            terminal: None,
        }
    }

    pub(super) fn accept_line(&mut self, encoded: &[u8]) -> Result<Option<ModelEvent>, ModelError> {
        self.record_arrival(encoded.len())?;
        let value: serde_json::Value = serde_json::from_slice(encoded)
            .map_err(|error| model_error("decode model adapter stream record", error))?;
        Ok(self.accept_decoded(decode_record_value(value)?))
    }

    pub(super) fn accept_parsed_value(
        &mut self,
        byte_len: usize,
        value: serde_json::Value,
    ) -> Result<Option<ModelEvent>, ModelError> {
        self.record_arrival(byte_len)?;
        Ok(self.accept_decoded(decode_record_value(value)?))
    }

    fn record_arrival(&mut self, byte_len: usize) -> Result<(), ModelError> {
        self.received_bytes = self
            .received_bytes
            .checked_add(byte_len)
            .and_then(|bytes| bytes.checked_add(1))
            .ok_or_else(|| ModelError::new("model adapter response size overflowed usize"))?;
        if self.received_bytes > OUTPUT_LIMIT {
            return Err(ModelError::new("model adapter response exceeded 16 MiB"));
        }
        if self.terminal.is_some() {
            return Err(ModelError::new(
                "model adapter emitted data after its terminal record",
            ));
        }
        self.idle_deadline = tokio::time::Instant::now() + self.deadlines.idle;
        Ok(())
    }

    fn accept_decoded(&mut self, record: StreamRecord) -> Option<ModelEvent> {
        match record {
            StreamRecord::ProviderRequest { bytes } => {
                self.provider_traffic = true;
                Some(ModelEvent::ProviderRequest { bytes })
            }
            StreamRecord::ProviderResponse { status, headers } => {
                self.provider_traffic = true;
                Some(ModelEvent::ProviderResponse { status, headers })
            }
            StreamRecord::RetryAttempt {
                attempt,
                next_attempt,
                category,
                delay_ms,
                cause_code,
            } => {
                self.provider_traffic = true;
                Some(ModelEvent::RetryAttempt {
                    attempt,
                    next_attempt,
                    category,
                    delay_ms,
                    cause_code,
                })
            }
            StreamRecord::ContentDelta {
                content_index,
                delta,
            } => {
                self.first_output_seen = true;
                Some(ModelEvent::ContentDelta {
                    content_index,
                    delta: delta.into(),
                })
            }
            StreamRecord::Completed { response } => {
                self.first_output_seen = true;
                self.terminal = Some(Box::new(Ok(response)));
                None
            }
            StreamRecord::Error {
                error,
                error_kind,
                inference_outcome,
                diagnostic,
            } => {
                self.first_output_seen = true;
                self.terminal = Some(Box::new(Err(classified_error(
                    error,
                    error_kind,
                    inference_outcome,
                    diagnostic,
                ))));
                None
            }
        }
    }

    pub(super) const fn may_have_dispatched(&self) -> bool {
        self.provider_traffic || self.first_output_seen
    }

    pub(super) fn finish(self) -> Result<ReadExit, ModelError> {
        let terminal = self.terminal.ok_or_else(|| {
            ModelError::new("model adapter closed without a terminal stream record")
        })?;
        Ok(ReadExit::Finished(terminal))
    }
}

fn decode_record_value(value: serde_json::Value) -> Result<StreamRecord, ModelError> {
    if value.get("event").is_some() {
        serde_json::from_value(value)
            .map_err(|error| model_error("decode model adapter stream record", error))
    } else {
        decode_response_value(value).map(|response| StreamRecord::Completed { response })
    }
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum StreamRecord {
    ProviderRequest {
        bytes: usize,
    },
    ProviderResponse {
        status: u16,
        headers: BTreeMap<String, String>,
    },
    RetryAttempt {
        attempt: u32,
        next_attempt: u32,
        category: ModelErrorKind,
        delay_ms: u64,
        #[serde(default)]
        cause_code: Option<String>,
    },
    ContentDelta {
        content_index: usize,
        delta: BridgeDelta,
    },
    Completed {
        response: ModelResponse,
    },
    Error {
        error: String,
        #[serde(default)]
        error_kind: Option<ModelErrorKind>,
        #[serde(default)]
        inference_outcome: Option<InferenceOutcome>,
        #[serde(default)]
        diagnostic: Option<ModelFailureDiagnostic>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum BridgeDelta {
    Text {
        text: String,
    },
    Reasoning {
        text: String,
        #[serde(default)]
        summarized: bool,
    },
    ToolCallStart {
        id: String,
        name: String,
    },
    ToolCallArguments {
        json_delta: String,
    },
}

impl From<BridgeDelta> for AssistantDelta {
    fn from(delta: BridgeDelta) -> Self {
        match delta {
            BridgeDelta::Text { text } => Self::Text { text },
            BridgeDelta::Reasoning { text, summarized } => {
                if summarized {
                    Self::ReasoningSummary { text }
                } else {
                    Self::Reasoning { text }
                }
            }
            BridgeDelta::ToolCallStart { id, name } => Self::ToolCallStart { id, name },
            BridgeDelta::ToolCallArguments { json_delta } => Self::ToolCallArguments { json_delta },
        }
    }
}
