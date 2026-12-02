//! The command a Host admits for one operation, and its stored wire shape.

use renoa_agent::ContentBlock;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{
    turn_context::{TurnContext, TurnContextError},
    turn_timing::TurnTiming,
};

/// Command content consumed by the model/tool loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCommand {
    kind: AgentCommandKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AgentCommandKind {
    Prompt {
        content: Vec<ContentBlock>,
        observation: Observation,
    },
    Compact,
}

/// When the Host admitted a prompt, and what it admitted with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Observation {
    Unobserved,
    /// Admitted before per-message context existed. Kept so a stored command
    /// decodes and re-encodes byte-identically.
    Timed(TurnTiming),
    Observed {
        observed_at_unix_ms: i64,
        context: TurnContext,
        /// Admitted on behalf of a non-direct speaker (such as another agent)
        /// rather than direct human input.
        indirect: bool,
    },
    /// A prompt the Host admitted on its own behalf, not a message from
    /// anyone. Every later request shows the operation it starts as one
    /// receipt in place of its exchange (see [`crate::ContextStrategy::receipt`]).
    /// It carries no time or context, so it never counts as the previous
    /// message of the next prompt.
    Receipted,
}

#[derive(Serialize)]
#[serde(untagged)]
enum AgentCommandRef<'a> {
    Prompt(PromptCommandRef<'a>),
    Control(ControlCommand),
}

#[derive(Serialize)]
#[serde(deny_unknown_fields)]
struct PromptCommandRef<'a> {
    content: &'a [ContentBlock],
    #[serde(skip_serializing_if = "Option::is_none")]
    turn_timing: Option<&'a TurnTiming>,
    #[serde(skip_serializing_if = "Option::is_none")]
    observed_at_unix_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<&'a TurnContext>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    indirect: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    receipted: bool,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AgentCommandWire {
    Prompt(PromptCommand),
    Control(ControlCommand),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PromptCommand {
    content: Vec<ContentBlock>,
    turn_timing: Option<TurnTiming>,
    observed_at_unix_ms: Option<i64>,
    context: Option<TurnContext>,
    #[serde(default)]
    indirect: bool,
    #[serde(default)]
    receipted: bool,
}

impl PromptCommand {
    fn observation(&self) -> Result<Observation, &'static str> {
        if self.receipted {
            return match (
                &self.turn_timing,
                self.observed_at_unix_ms,
                &self.context,
                self.indirect,
            ) {
                (None, None, None, false) => Ok(Observation::Receipted),
                _ => Err("a receipted prompt carries no time, context, or speaker metadata"),
            };
        }
        match (
            &self.turn_timing,
            self.observed_at_unix_ms,
            &self.context,
            self.indirect,
        ) {
            (None, None, None, false) => Ok(Observation::Unobserved),
            (Some(timing), None, None, false) => Ok(Observation::Timed(timing.clone())),
            (None, Some(at), context, indirect) if at >= 0 => Ok(Observation::Observed {
                observed_at_unix_ms: at,
                context: context.clone().unwrap_or_default(),
                indirect,
            }),
            (None, Some(_), _, _) => Err("a prompt cannot be observed before the Unix epoch"),
            (None, None, Some(_), _) => Err("turn context requires observed_at_unix_ms"),
            (_, None, None, true) => Err("indirect prompt requires observed_at_unix_ms"),
            (Some(_), ..) => Err("turn_timing cannot be combined with turn context"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlCommand {
    control: ControlKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ControlKind {
    Compact,
}

impl AgentCommand {
    #[must_use]
    pub fn new(content: Vec<ContentBlock>) -> Self {
        Self {
            kind: AgentCommandKind::Prompt {
                content,
                observation: Observation::Unobserved,
            },
        }
    }

    /// Creates a prompt the Host admitted at `observed_at_unix_ms` with the
    /// context it computed then. Retries reuse this command unchanged.
    ///
    /// # Errors
    ///
    /// Rejects a time before the Unix epoch.
    pub fn observed(
        content: Vec<ContentBlock>,
        observed_at_unix_ms: i64,
        turn_context: TurnContext,
    ) -> Result<Self, TurnContextError> {
        Self::observed_with_speaker(content, observed_at_unix_ms, turn_context, false)
    }

    /// Creates an observed prompt admitted on behalf of a non-direct speaker
    /// (such as another agent) rather than direct human input.
    ///
    /// # Errors
    ///
    /// Rejects a time before the Unix epoch.
    pub fn observed_indirect(
        content: Vec<ContentBlock>,
        observed_at_unix_ms: i64,
        turn_context: TurnContext,
    ) -> Result<Self, TurnContextError> {
        Self::observed_with_speaker(content, observed_at_unix_ms, turn_context, true)
    }

    fn observed_with_speaker(
        content: Vec<ContentBlock>,
        observed_at_unix_ms: i64,
        turn_context: TurnContext,
        indirect: bool,
    ) -> Result<Self, TurnContextError> {
        if observed_at_unix_ms < 0 {
            return Err(TurnContextError::BeforeUnixEpoch);
        }
        Ok(Self {
            kind: AgentCommandKind::Prompt {
                content,
                observation: Observation::Observed {
                    observed_at_unix_ms,
                    context: turn_context,
                    indirect,
                },
            },
        })
    }

    /// Creates a prompt the Host admits on its own behalf. Later requests show
    /// the operation it starts only as the receipt its context strategy
    /// renders from that operation's messages.
    #[must_use]
    pub const fn receipted(content: Vec<ContentBlock>) -> Self {
        Self {
            kind: AgentCommandKind::Prompt {
                content,
                observation: Observation::Receipted,
            },
        }
    }

    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::new(vec![ContentBlock::text(text)])
    }

    #[must_use]
    pub const fn compact() -> Self {
        Self {
            kind: AgentCommandKind::Compact,
        }
    }

    /// Returns the model-visible prompt content, or an empty slice for a
    /// control command that deliberately contributes no conversation message.
    #[must_use]
    pub fn content(&self) -> &[ContentBlock] {
        match &self.kind {
            AgentCommandKind::Prompt { content, .. } => content,
            AgentCommandKind::Compact => &[],
        }
    }

    /// Returns prompt content while preserving the distinction from a control command.
    #[must_use]
    pub fn prompt_content(&self) -> Option<&[ContentBlock]> {
        match &self.kind {
            AgentCommandKind::Prompt { content, .. } => Some(content),
            AgentCommandKind::Compact => None,
        }
    }

    /// When the Host admitted this prompt, if it recorded one.
    #[must_use]
    pub const fn observed_at_unix_ms(&self) -> Option<i64> {
        match &self.kind {
            AgentCommandKind::Prompt {
                observation: Observation::Timed(timing),
                ..
            } => Some(timing.observed_at_unix_ms()),
            AgentCommandKind::Prompt {
                observation:
                    Observation::Observed {
                        observed_at_unix_ms,
                        ..
                    },
                ..
            } => Some(*observed_at_unix_ms),
            AgentCommandKind::Prompt {
                observation: Observation::Unobserved | Observation::Receipted,
                ..
            }
            | AgentCommandKind::Compact => None,
        }
    }

    /// Whether this prompt was admitted on behalf of a non-direct speaker
    /// (such as another agent) rather than direct human input.
    #[must_use]
    pub const fn is_indirect(&self) -> bool {
        matches!(
            self.kind,
            AgentCommandKind::Prompt {
                observation: Observation::Observed { indirect: true, .. },
                ..
            }
        )
    }

    /// The context admitted with this prompt; empty when none was.
    #[must_use]
    pub fn context(&self) -> &[crate::ContextContribution] {
        match &self.kind {
            AgentCommandKind::Prompt {
                observation: Observation::Observed { context, .. },
                ..
            } => context.entries(),
            AgentCommandKind::Prompt { .. } | AgentCommandKind::Compact => &[],
        }
    }

    pub(crate) fn into_kind(self) -> AgentCommandKind {
        self.kind
    }
}

impl Serialize for AgentCommand {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match &self.kind {
            AgentCommandKind::Prompt {
                content,
                observation,
            } => {
                let (turn_timing, observed_at_unix_ms, context, indirect) = match observation {
                    Observation::Unobserved | Observation::Receipted => (None, None, None, false),
                    Observation::Timed(timing) => (Some(timing), None, None, false),
                    Observation::Observed {
                        observed_at_unix_ms,
                        context,
                        indirect,
                    } => (
                        None,
                        Some(*observed_at_unix_ms),
                        (!context.is_empty()).then_some(context),
                        *indirect,
                    ),
                };
                AgentCommandRef::Prompt(PromptCommandRef {
                    content,
                    turn_timing,
                    observed_at_unix_ms,
                    context,
                    indirect,
                    receipted: matches!(observation, Observation::Receipted),
                })
                .serialize(serializer)
            }
            AgentCommandKind::Compact => AgentCommandRef::Control(ControlCommand {
                control: ControlKind::Compact,
            })
            .serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for AgentCommand {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match AgentCommandWire::deserialize(deserializer)? {
            AgentCommandWire::Prompt(command) => {
                let observation = command.observation().map_err(serde::de::Error::custom)?;
                Ok(Self {
                    kind: AgentCommandKind::Prompt {
                        content: command.content,
                        observation,
                    },
                })
            }
            AgentCommandWire::Control(ControlCommand {
                control: ControlKind::Compact,
            }) => Ok(Self::compact()),
        }
    }
}
