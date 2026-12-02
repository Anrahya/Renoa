//! Who one prompt comes from, and what that lets its turn do.

use std::sync::Arc;

use renoa_agent::{BoxFuture, Tool, ToolCall, ToolError, ToolOutput, ToolSpec, ToolUpdates};
use renoa_agent_loop::AgentToolBinding;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const GUEST_REFUSAL: &str =
    "This message is from a guest, not the owner, so no tool can run for it. Answer in text.";

/// Who one prompt comes from. It decides the `USER.md` the turn reads and
/// edits, the plugin context it is admitted with, and whether its tool calls run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    /// A person the Host knows: the turn reads and may edit their `USER.md`
    /// and their notebook, answers their open asks, records their human
    /// activity, and may surface fresh-return nudges.
    Principal(Uuid),
    /// Another agent of `principal` delivering a request, reply, or failure
    /// inside `principal`'s conversation: shares `principal`'s `USER.md`,
    /// `MIND.md`, notebook, and tool list (preserving the prompt cache), while
    /// remaining distinct from direct human input (answers no asks, records no
    /// human activity, surfaces no fresh-return nudges).
    PeerAgent { principal: Uuid },
    /// Someone on a surface whose chat identities are not Host principals: the
    /// turn has no `USER.md` or notebook, but keeps plugin context and every tool.
    Unidentified,
    /// Someone other than the owner in a conversation the owner shares: no
    /// `USER.md` or notebook, no plugin context, and every tool call is refused.
    Guest,
}

impl Speaker {
    /// The person whose `USER.md` and notebook the turn reads and may edit.
    #[must_use]
    pub(crate) const fn principal(self) -> Option<Uuid> {
        match self {
            Self::Principal(principal) | Self::PeerAgent { principal } => Some(principal),
            Self::Unidentified | Self::Guest => None,
        }
    }

    /// The person directly authoring this message, when it came from a known
    /// human rather than a peer agent, guest, or unidentified surface.
    #[must_use]
    pub(crate) const fn direct_principal(self) -> Option<Uuid> {
        match self {
            Self::Principal(principal) => Some(principal),
            Self::PeerAgent { .. } | Self::Unidentified | Self::Guest => None,
        }
    }

    /// Whether plugins contribute context to this prompt. No plugin serves
    /// guests yet; one would have to opt in.
    #[must_use]
    pub(crate) const fn admits_plugin_context(self) -> bool {
        match self {
            Self::Principal(_) | Self::PeerAgent { .. } | Self::Unidentified => true,
            Self::Guest => false,
        }
    }

    #[must_use]
    pub(crate) const fn tool_access(self) -> ToolAccess {
        match self {
            Self::Principal(_) | Self::PeerAgent { .. } | Self::Unidentified => ToolAccess::Granted,
            Self::Guest => ToolAccess::Refused,
        }
    }
}

/// Whether a turn's tool calls run. A refused or limited turn still offers
/// every tool definition, so a history holding earlier tool calls stays valid
/// for the provider and the prompt prefix stays cached; each call it does not
/// run returns a refusal instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolAccess {
    Granted,
    Refused,
    /// A `renoa.memory` note pass: only the calls it needs run.
    NotePass,
}

impl ToolAccess {
    pub(crate) fn apply(self, bindings: Vec<AgentToolBinding>) -> Vec<AgentToolBinding> {
        match self {
            Self::Granted => bindings,
            Self::Refused => bindings.iter().map(refused).collect(),
            Self::NotePass => crate::plugins::host::memory::note_pass::guard(&bindings),
        }
    }
}

/// The same tool definition under its own revision, refusing every call. It
/// keeps the original recovery: a refusal is safe under either, and Code Mode
/// requires its nested executor to stay never-replayed.
fn refused(binding: &AgentToolBinding) -> AgentToolBinding {
    AgentToolBinding::new(
        format!("guest-refused/{}", binding.revision()),
        Arc::new(Refused {
            tool: binding.tool(),
        }),
        binding.recovery(),
    )
}

struct Refused {
    tool: Arc<dyn Tool>,
}

impl Tool for Refused {
    fn spec(&self) -> &ToolSpec {
        self.tool.spec()
    }

    fn execute(
        &self,
        _call: ToolCall,
        _cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        Box::pin(async { Err(ToolError::permission_denied(GUEST_REFUSAL)) })
    }
}

#[cfg(test)]
#[path = "speaker_tests.rs"]
mod tests;
