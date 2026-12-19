use std::num::NonZeroU32;

use renoa_agent::TokenUsage;
use renoa_kernel::{Checkpoint, LoopError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    code_mode::{CodeCallBatch, CodeRun},
    configuration::CHECKPOINT_SCHEMA_VERSION,
    pending_tools::{ActiveToolBatch, PendingToolCalls},
    usage::add_usage,
};

const HEX: &[u8; 16] = b"0123456789abcdef";

/// Token usage accumulated across prior failed compaction attempts in one
/// operation, carried into the eventual activated context checkpoint.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum CompactionUsage {
    #[default]
    None,
    Known(TokenUsage),
    Unknown,
}

impl CompactionUsage {
    pub(crate) fn record(self, usage: Option<TokenUsage>) -> Self {
        let Some(usage) = usage else {
            return Self::Unknown;
        };
        match self {
            Self::None => Self::Known(usage),
            Self::Known(existing) => add_usage(existing, usage).map_or(Self::Unknown, Self::Known),
            Self::Unknown => Self::Unknown,
        }
    }

    pub(crate) const fn into_option(self) -> Option<TokenUsage> {
        match self {
            Self::Known(usage) => Some(usage),
            Self::None | Self::Unknown => None,
        }
    }
}

/// The exact decision state needed to resume one unfinished operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum LoopPhase {
    NeedModel {
        model_turns: u32,
    },
    AwaitingModel {
        model_turns: u32,
        request_digest: String,
    },
    AwaitingCompaction {
        model_turns: u32,
        covered_through_sequence: u64,
        request_digest: String,
        max_attempts: NonZeroU32,
        attempt: NonZeroU32,
        prior_usage: CompactionUsage,
    },
    AwaitingExplicitCompaction {
        covered_through_sequence: u64,
        request_digest: String,
        max_attempts: NonZeroU32,
        attempt: NonZeroU32,
        prior_usage: CompactionUsage,
    },
    NeedTool {
        model_turns: u32,
        pending: PendingToolCalls,
    },
    AwaitingTool {
        model_turns: u32,
        batch: ActiveToolBatch,
    },
    AwaitingCodeStep {
        model_turns: u32,
        pending: PendingToolCalls,
        run: CodeRun,
        request_digest: String,
    },
    AwaitingCodeCalls {
        model_turns: u32,
        pending: PendingToolCalls,
        run: CodeRun,
        snapshot: String,
        calls: CodeCallBatch,
    },
    Terminal,
}

pub(crate) fn checkpoint(phase: LoopPhase) -> Result<Checkpoint, LoopError> {
    serde_json::to_value(phase)
        .map(|state| Checkpoint::new(CHECKPOINT_SCHEMA_VERSION, state))
        .map_err(|error| LoopError::new(format!("agent checkpoint encoding failed: {error}")))
}

pub(crate) fn decode_checkpoint(checkpoint: &Checkpoint) -> Result<LoopPhase, LoopError> {
    let phase = LoopPhase::deserialize(checkpoint.state())
        .map_err(|error| LoopError::new(format!("agent checkpoint is invalid: {error}")))?;
    let compaction = match &phase {
        LoopPhase::AwaitingCompaction {
            request_digest,
            max_attempts,
            attempt,
            ..
        }
        | LoopPhase::AwaitingExplicitCompaction {
            request_digest,
            max_attempts,
            attempt,
            ..
        } => Some((request_digest, attempt, max_attempts)),
        _ => None,
    };
    if let Some((request_digest, attempt, max_attempts)) = compaction {
        if attempt > max_attempts {
            return Err(LoopError::new(
                "agent checkpoint compaction attempt exceeds its maximum",
            ));
        }
        require_sha256_hex(request_digest)?;
    }
    match &phase {
        LoopPhase::AwaitingModel { request_digest, .. } => {
            require_sha256_hex(request_digest)?;
        }
        LoopPhase::NeedTool { pending, .. } => {
            pending.validate()?;
        }
        LoopPhase::AwaitingTool { batch, .. } => {
            batch.validate()?;
        }
        LoopPhase::AwaitingCodeStep {
            pending,
            run,
            request_digest,
            ..
        } => {
            pending.validate()?;
            run.validate_budget()?;
            require_sha256_hex(request_digest)?;
        }
        LoopPhase::AwaitingCodeCalls {
            pending,
            run,
            snapshot,
            calls,
            ..
        } => {
            pending.validate()?;
            run.validate_call_wave(snapshot, calls)?;
        }
        _ => {}
    }
    Ok(phase)
}

/// Computes a deterministic SHA-256 hex digest of a JSON value without copying
/// large string payloads or depending on map iteration order.
pub(crate) fn digest_json_value(value: &serde_json::Value) -> String {
    let mut hasher = Sha256::new();
    hash_json_value(&mut hasher, value);
    format_sha256_hex(hasher.finalize().into())
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    format_sha256_hex(Sha256::digest(bytes).into())
}

fn format_sha256_hex(digest: [u8; 32]) -> String {
    let mut output = String::with_capacity(64);
    for byte in digest {
        output.push(char::from(HEX[usize::from(byte >> 4)]));
        output.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    output
}

fn require_sha256_hex(digest: &str) -> Result<(), LoopError> {
    let valid = digest.len() == 64
        && digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    if valid {
        Ok(())
    } else {
        Err(LoopError::new(
            "agent checkpoint request digest is not a valid SHA-256 hex string",
        ))
    }
}

fn hash_len(hasher: &mut Sha256, len: usize) {
    let encoded = u64::try_from(len).unwrap_or(u64::MAX);
    hasher.update(encoded.to_le_bytes());
}

fn hash_json_value(hasher: &mut Sha256, value: &serde_json::Value) {
    match value {
        serde_json::Value::Null => hasher.update(b"null;"),
        serde_json::Value::Bool(true) => hasher.update(b"true;"),
        serde_json::Value::Bool(false) => hasher.update(b"false;"),
        serde_json::Value::Number(number) => {
            hasher.update(b"num:");
            let text = number.to_string();
            hash_len(hasher, text.len());
            hasher.update(text.as_bytes());
        }
        serde_json::Value::String(text) => {
            hasher.update(b"str:");
            hash_len(hasher, text.len());
            hasher.update(text.as_bytes());
        }
        serde_json::Value::Array(items) => {
            hasher.update(b"arr:");
            hash_len(hasher, items.len());
            for item in items {
                hash_json_value(hasher, item);
            }
        }
        serde_json::Value::Object(entries) => {
            hasher.update(b"obj:");
            hash_len(hasher, entries.len());
            let mut sorted: Vec<(&str, &serde_json::Value)> = entries
                .iter()
                .map(|(key, val)| (key.as_str(), val))
                .collect();
            sorted.sort_unstable_by_key(|(left, _)| *left);
            for (key, val) in sorted {
                hash_len(hasher, key.len());
                hasher.update(key.as_bytes());
                hash_json_value(hasher, val);
            }
        }
    }
}
