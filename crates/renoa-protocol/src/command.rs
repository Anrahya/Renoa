use serde::{Deserialize, Serialize};

use crate::{Attachment, CommandId, PrincipalId, attachment};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SurfaceRef(String);

impl SurfaceRef {
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TargetRef(String);

impl TargetRef {
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One agent a node can execute for, as the node describes it when it
/// advertises: the opaque target, the name its owner sees and other agents
/// address it by, an optional short purpose summary, and whether it is its
/// Host's primary (main) agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetCard {
    pub target: TargetRef,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub primary: bool,
}

impl TargetCard {
    /// The most bytes a target or a name may have.
    pub const MAX_LABEL_BYTES: usize = 256;
    /// The most bytes a single-line advertised purpose summary may have.
    pub const MAX_PURPOSE_BYTES: usize = 256;

    /// Whether a target or name is acceptable on the wire: 1 to
    /// [`Self::MAX_LABEL_BYTES`] bytes with no control character.
    #[must_use]
    pub fn label_is_valid(label: &str) -> bool {
        !label.is_empty()
            && label.len() <= Self::MAX_LABEL_BYTES
            && !label.chars().any(char::is_control)
    }

    /// Whether a purpose summary is acceptable on the wire: non-blank, at most
    /// [`Self::MAX_PURPOSE_BYTES`] bytes, with no control or line-separator
    /// characters.
    #[must_use]
    pub fn purpose_is_valid(purpose: &str) -> bool {
        !purpose.trim().is_empty()
            && purpose.len() <= Self::MAX_PURPOSE_BYTES
            && !purpose.chars().any(is_disallowed_line_char)
    }

    /// A card for `target` named `name`, with the name made acceptable: control
    /// characters become spaces and an overlong name is cut at a character
    /// boundary. A name left blank is the target itself.
    #[must_use]
    pub fn new(target: TargetRef, name: &str) -> Self {
        let name = sanitize_line(name, Self::MAX_LABEL_BYTES);
        let name = if name.is_empty() {
            target.as_str().to_owned()
        } else {
            name
        };
        Self {
            target,
            name,
            purpose: None,
            primary: false,
        }
    }

    /// Attaches a sanitized, bounded single-line purpose summary when non-blank.
    #[must_use]
    pub fn with_purpose(mut self, purpose: Option<&str>) -> Self {
        self.purpose = purpose
            .map(|text| sanitize_line(text, Self::MAX_PURPOSE_BYTES))
            .filter(|text| !text.is_empty());
        self
    }

    /// Marks whether this target is the owner's primary (main) agent on its Host.
    #[must_use]
    pub const fn with_primary(mut self, primary: bool) -> Self {
        self.primary = primary;
        self
    }
}

fn is_disallowed_line_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

fn sanitize_line(value: &str, max_bytes: usize) -> String {
    let cleaned = value
        .chars()
        .map(|c| if is_disallowed_line_char(c) { ' ' } else { c })
        .collect::<String>();
    let trimmed = cleaned.trim();
    let mut end = trimmed.len().min(max_bytes);
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].trim_end().to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CommandInput {
    Text {
        text: String,
        /// Where the surface received the text, such as the conversation it
        /// was written in, described by that surface for the agent. The executor decides whether
        /// to show it; RCP only carries it with the command.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<String>,
        /// Who wrote the text, as the submitting surface knows them.
        #[serde(default, skip_serializing_if = "Author::is_principal")]
        author: Author,
        /// Whether what the command's execution writes wakes no one, so only
        /// what it asks for itself, with `request_wake`, reaches the owner. A
        /// heartbeat's run is quiet. Omitted on the wire when it is not.
        #[serde(default, skip_serializing_if = "is_loud")]
        quiet: bool,
        /// Whether the text should join the turn already running on its task,
        /// before that turn's next model call, instead of waiting for it to
        /// end. The executor decides whether it can; text it does not take
        /// in runs as its own command afterward. Omitted on the wire when not.
        #[serde(default, skip_serializing_if = "is_queued")]
        steer: bool,
        /// Files the principal uploaded to its Host for this text. Omitted on
        /// the wire when there are none.
        #[serde(
            default,
            skip_serializing_if = "Vec::is_empty",
            deserialize_with = "attachment::bounded"
        )]
        attachments: Vec<Attachment>,
    },
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes the field by reference"
)]
const fn is_loud(quiet: &bool) -> bool {
    !*quiet
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes the field by reference"
)]
const fn is_queued(steer: &bool) -> bool {
    !*steer
}

/// Who wrote a command's text. The coordinator authenticates only the
/// submitting surface's principal; a surface shared with other people marks
/// their text as a guest's, and the executor decides what a guest may do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Author {
    /// The authenticated principal. Omitted on the wire, and never read from
    /// it: the only author a surface can name is a guest.
    #[default]
    #[serde(skip_deserializing)]
    Principal,
    /// Someone else in a conversation the surface shares with the principal.
    Guest,
}

impl Author {
    #[must_use]
    pub const fn is_principal(&self) -> bool {
        matches!(self, Self::Principal)
    }
}

impl CommandInput {
    /// The principal's own text, with no surface context.
    #[must_use]
    pub fn from_text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            context: None,
            author: Author::Principal,
            quiet: false,
            steer: false,
            attachments: Vec::new(),
        }
    }

    #[must_use]
    pub fn attachments(&self) -> &[Attachment] {
        match self {
            Self::Text { attachments, .. } => attachments,
        }
    }

    #[must_use]
    pub fn text(&self) -> &str {
        match self {
            Self::Text { text, .. } => text,
        }
    }

    #[must_use]
    pub fn context(&self) -> Option<&str> {
        match self {
            Self::Text { context, .. } => context.as_deref(),
        }
    }

    #[must_use]
    pub const fn author(&self) -> Author {
        match self {
            Self::Text { author, .. } => *author,
        }
    }

    #[must_use]
    pub const fn quiet(&self) -> bool {
        match self {
            Self::Text { quiet, .. } => *quiet,
        }
    }

    #[must_use]
    pub const fn steer(&self) -> bool {
        match self {
            Self::Text { steer, .. } => *steer,
        }
    }

    /// This input, submitted quiet when `quiet` is.
    #[must_use]
    pub fn quiet_if(mut self, quiet: bool) -> Self {
        match &mut self {
            Self::Text { quiet: input, .. } => *input = quiet,
        }
        self
    }
}

/// Why a command exists when another agent caused it. Only the coordinator
/// writes it, from facts it holds: no surface can submit one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentOrigin {
    /// The sending agent's command that caused this one. For a reply or a
    /// failure it is the request being answered.
    pub from_command: CommandId,
    /// The sending agent's target.
    pub from: TargetRef,
    /// The sending agent's name when the coordinator admitted the command.
    pub name: String,
    /// Whether the sending agent was its Host's primary (main) agent when the
    /// coordinator admitted the command.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub primary: bool,
    /// Agent-to-agent steps since a command no agent caused.
    pub depth: u32,
    pub kind: AgentMessageKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMessageKind {
    /// An agent asked this one something. Its execution is answered to the
    /// asker's task.
    Request,
    /// The answer to a request: the last assistant message of its execution.
    Reply,
    /// The request's execution failed or was cancelled; the text says why.
    Failure,
}

impl AgentMessageKind {
    /// Whether the execution of a command of this kind is answered to its
    /// sender. A reply and a failure start nothing by themselves.
    #[must_use]
    pub const fn expects_reply(self) -> bool {
        matches!(self, Self::Request)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandEnvelope {
    pub command_id: CommandId,
    pub principal_id: PrincipalId,
    pub surface: SurfaceRef,
    pub target: TargetRef,
    pub input: CommandInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<AgentOrigin>,
}
