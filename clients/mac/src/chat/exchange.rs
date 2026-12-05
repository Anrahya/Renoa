//! Data types for compact, expandable agent-to-agent exchanges in a chat.

use serde::{Deserialize, Serialize};

/// What kind of agent-to-agent exchange a compact pill represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExchangeKind {
    /// This chat's agent sent a message to `peer` via `message_agent`.
    Sent,
    /// `peer` sent a request to this chat's agent; responses on that command
    /// fold into [`AgentExchange::replies`] so the main chat stays quiet.
    Received,
    /// `peer` replied to an earlier message from this chat's agent.
    Replied,
    /// `peer` could not answer an earlier message from this chat's agent.
    Failed,
}

/// One folded reply turn inside an [`AgentExchange`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExchangeTurn {
    pub text: String,
    pub failed: bool,
}

/// Compact summary and expandable thread of an agent-to-agent exchange.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentExchange {
    pub peer: String,
    pub kind: ExchangeKind,
    pub replies: Vec<ExchangeTurn>,
}

impl AgentExchange {
    /// Short one-line label for the collapsed pill.
    pub fn pill_label(&self, self_name: &str) -> String {
        let self_name = self_name.trim();
        match self.kind {
            ExchangeKind::Sent => {
                if self_name.is_empty() {
                    format!("Messaged {}", self.peer)
                } else {
                    format!("{self_name} messaged {}", self.peer)
                }
            }
            ExchangeKind::Received => {
                if self_name.is_empty() {
                    format!("{} messaged", self.peer)
                } else {
                    format!("{} messaged {self_name}", self.peer)
                }
            }
            ExchangeKind::Replied => format!("{} replied", self.peer),
            ExchangeKind::Failed => format!("{} couldn't answer", self.peer),
        }
    }
}

pub(super) fn parse_message_agent_args(arguments: &serde_json::Value) -> Option<(String, String)> {
    let to = arguments.get("to")?.as_str()?.trim();
    if to.is_empty() {
        return None;
    }
    let text = arguments
        .get("text")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim();
    Some((to.to_owned(), text.to_owned()))
}
