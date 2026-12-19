use std::collections::VecDeque;

use renoa_agent::{ToolCall, validate_tool_call_ids};
use renoa_kernel::LoopError;
use serde::{Deserialize, Serialize};

/// The next top-level call and the calls that still follow it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PendingToolCalls {
    current: ToolCall,
    remaining: VecDeque<ToolCall>,
}

impl PendingToolCalls {
    pub(crate) fn new(calls: Vec<ToolCall>) -> Result<Self, LoopError> {
        let mut calls = calls.into_iter();
        let current = calls
            .next()
            .ok_or_else(|| LoopError::new("tool checkpoint has no pending call"))?;
        let pending = Self {
            current,
            remaining: calls.collect(),
        };
        pending.validate()?;
        Ok(pending)
    }

    pub(crate) fn from_deque(mut remaining: VecDeque<ToolCall>) -> Option<Self> {
        remaining
            .pop_front()
            .map(|current| Self { current, remaining })
    }

    pub(crate) fn validate(&self) -> Result<(), LoopError> {
        validate_tool_call_ids(self.iter().map(|call| call.id.as_str()))
            .map_err(|error| LoopError::new(format!("tool checkpoint {error}")))
    }

    pub(crate) const fn current(&self) -> &ToolCall {
        &self.current
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &ToolCall> {
        std::iter::once(&self.current).chain(self.remaining.iter())
    }

    pub(crate) fn remaining(&self) -> impl Iterator<Item = &ToolCall> {
        self.remaining.iter()
    }

    pub(crate) fn advance(self) -> Option<Self> {
        Self::from_deque(self.remaining)
    }

    /// Takes the maximal leading run of consecutive parallel-safe calls as one
    /// active batch, or just the single `current` call when it is exclusive.
    pub(crate) fn take_active_batch(
        mut self,
        mut is_parallel_safe: impl FnMut(&ToolCall) -> bool,
    ) -> ActiveToolBatch {
        if !is_parallel_safe(&self.current) {
            return ActiveToolBatch {
                active: vec![self.current],
                remaining: self.remaining,
            };
        }
        let mut active = vec![self.current];
        while self.remaining.front().is_some_and(&mut is_parallel_safe) {
            if let Some(call) = self.remaining.pop_front() {
                active.push(call);
            }
        }
        ActiveToolBatch {
            active,
            remaining: self.remaining,
        }
    }
}

/// One or more top-level tool calls currently in flight as one kernel effect
/// batch, plus the calls still queued behind that batch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActiveToolBatch {
    active: Vec<ToolCall>,
    remaining: VecDeque<ToolCall>,
}

impl ActiveToolBatch {
    #[cfg(test)]
    pub(crate) fn new(
        active: Vec<ToolCall>,
        remaining: VecDeque<ToolCall>,
    ) -> Result<Self, LoopError> {
        let batch = Self { active, remaining };
        batch.validate()?;
        Ok(batch)
    }

    pub(crate) fn validate(&self) -> Result<(), LoopError> {
        if self.active.is_empty() {
            return Err(LoopError::new("tool batch checkpoint has no active call"));
        }
        validate_tool_call_ids(self.iter().map(|call| call.id.as_str()))
            .map_err(|error| LoopError::new(format!("tool batch checkpoint {error}")))
    }

    pub(crate) fn active(&self) -> &[ToolCall] {
        &self.active
    }

    pub(crate) fn remaining(&self) -> impl Iterator<Item = &ToolCall> {
        self.remaining.iter()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &ToolCall> {
        self.active.iter().chain(self.remaining.iter())
    }

    pub(crate) fn advance(self) -> Option<PendingToolCalls> {
        PendingToolCalls::from_deque(self.remaining)
    }
}
