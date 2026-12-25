//! What a command's text asks of the node before it reaches the agent.
//!
//! RCP carries a command as opaque text and leaves its meaning to the harness
//! behind the node, so the Renoa node is the one place that knows `/compact`,
//! `/model`, `/reasoning`, and `/sonnet-medium` are controls and not messages.

use renoa_local::{
    AgentSession, AgentSessionConfiguration, CompactInvocation, LocalHostError, ModelChoice,
    ReasoningLevel, Speaker, compact_invocation,
};
use renoa_protocol::CommandEnvelope;
use tokio_util::sync::CancellationToken;

use crate::origin;

const SONNET_MEDIUM_MODEL: &str = "anthropic/claude-sonnet-5-6";

/// What the node runs for one command.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Request {
    /// A message for the agent.
    Turn,
    /// The owner's `/compact`: summarize the conversation now, with no reply
    /// from the agent.
    Compact,
    /// A session configuration control that replies without calling the model.
    Session(SessionControl),
}

/// An owner-only session control executed directly against the Host session.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SessionControl {
    Model(ModelControl),
    Reasoning(Option<ReasoningLevel>),
}

/// What the owner's `/model` or `/sonnet-medium` asks of the session.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ModelControl {
    Show,
    Set {
        model: String,
        reasoning: Option<ReasoningLevel>,
    },
}

/// A command the node ends as failed before it opens a session.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refusal(pub(crate) &'static str);

pub(crate) fn request(command: &CommandEnvelope) -> Result<Request, Refusal> {
    match origin::speaker(command) {
        // Controls spend or reconfigure the owner's model session, so only the
        // owner can invoke them. A guest's or another agent's slash command is
        // a message like any other.
        Speaker::Principal(_) => parse_owner_request(command.input.text()),
        Speaker::PeerAgent { .. } | Speaker::Unidentified | Speaker::Guest => Ok(Request::Turn),
    }
}

fn parse_owner_request(text: &str) -> Result<Request, Refusal> {
    match compact_invocation(text) {
        CompactInvocation::Absent => {}
        CompactInvocation::Bare => return Ok(Request::Compact),
        CompactInvocation::WithArguments => {
            return Err(Refusal(
                "/compact takes no extra words. Send /compact on its own to summarize this conversation.",
            ));
        }
    }
    let mut parts = text.split_whitespace();
    let Some(command) = parts.next() else {
        return Ok(Request::Turn);
    };
    match command {
        "/sonnet-medium" => {
            if parts.next().is_some() {
                return Err(Refusal(
                    "/sonnet-medium takes no extra words. Send /sonnet-medium on its own to switch to Claude Sonnet 5.6 at medium reasoning.",
                ));
            }
            Ok(Request::Session(SessionControl::Model(ModelControl::Set {
                model: SONNET_MEDIUM_MODEL.to_owned(),
                reasoning: Some(ReasoningLevel::Medium),
            })))
        }
        "/model" => parse_model_control(parts),
        "/reasoning" => parse_reasoning_control(parts),
        _ => Ok(Request::Turn),
    }
}

fn parse_model_control<'a>(mut parts: impl Iterator<Item = &'a str>) -> Result<Request, Refusal> {
    let Some(model) = parts.next() else {
        return Ok(Request::Session(SessionControl::Model(ModelControl::Show)));
    };
    let reasoning = match parts.next() {
        None => None,
        Some(raw) => {
            if parts.next().is_some() {
                return Err(Refusal(
                    "Usage: /model, /model <id>, or /model <id> <reasoning>.",
                ));
            }
            Some(parse_reasoning_level(raw)?)
        }
    };
    Ok(Request::Session(SessionControl::Model(ModelControl::Set {
        model: model.to_owned(),
        reasoning,
    })))
}

fn parse_reasoning_control<'a>(
    mut parts: impl Iterator<Item = &'a str>,
) -> Result<Request, Refusal> {
    let Some(raw) = parts.next() else {
        return Ok(Request::Session(SessionControl::Reasoning(None)));
    };
    if parts.next().is_some() {
        return Err(Refusal("Usage: /reasoning or /reasoning <level>."));
    }
    Ok(Request::Session(SessionControl::Reasoning(Some(
        parse_reasoning_level(raw)?,
    ))))
}

fn parse_reasoning_level(raw: &str) -> Result<ReasoningLevel, Refusal> {
    ReasoningLevel::from_id(&raw.to_ascii_lowercase()).ok_or(Refusal(
        "Unknown reasoning level. Use /reasoning to see this model's choices.",
    ))
}

/// Applies one owner-only session control atomically and returns the
/// confirmation text, or `Ok(None)` if `cancellation` fired before persistence.
pub(crate) async fn run_session_control(
    session: &AgentSession,
    control: SessionControl,
    cancellation: &CancellationToken,
) -> Result<Option<String>, LocalHostError> {
    match control {
        SessionControl::Model(ModelControl::Show) => show_models(session, cancellation).await,
        SessionControl::Model(ModelControl::Set { model, reasoning }) => {
            set_model_and_reasoning(session, &model, reasoning, cancellation).await
        }
        SessionControl::Reasoning(level) => handle_reasoning(session, level, cancellation).await,
    }
}

async fn show_models(
    session: &AgentSession,
    cancellation: &CancellationToken,
) -> Result<Option<String>, LocalHostError> {
    let Some(configuration) = session
        .refresh_configuration_with_cancellation(cancellation)
        .await?
    else {
        return Ok(None);
    };
    let selected = selected_model(&configuration)?;
    let levels = format_levels(selected);
    let mut response = format!(
        "Current model: {} ({})\nReasoning: {} ({levels})\n\nAvailable models:",
        selected.name(),
        selected.selection_id(),
        configuration.reasoning.name()
    );
    for model in &configuration.models {
        response.push_str("\n- ");
        response.push_str(model.name());
        response.push_str(" — ");
        response.push_str(&model.selection_id());
    }
    response.push_str("\n\nUse /model <id> [reasoning] or /sonnet-medium to change it.");
    Ok(Some(response))
}

async fn set_model_and_reasoning(
    session: &AgentSession,
    requested_model: &str,
    requested_reasoning: Option<ReasoningLevel>,
    cancellation: &CancellationToken,
) -> Result<Option<String>, LocalHostError> {
    let Some(configuration) = session
        .set_model_and_reasoning_with_cancellation(
            requested_model,
            requested_reasoning,
            cancellation,
        )
        .await?
    else {
        return Ok(None);
    };
    let selected = selected_model(&configuration)?;
    Ok(Some(format!(
        "Model set to {} ({}).\nReasoning: {}.",
        selected.name(),
        selected.selection_id(),
        configuration.reasoning.name()
    )))
}

async fn handle_reasoning(
    session: &AgentSession,
    requested: Option<ReasoningLevel>,
    cancellation: &CancellationToken,
) -> Result<Option<String>, LocalHostError> {
    if let Some(level) = requested {
        let Some(configuration) = session
            .set_reasoning_with_cancellation(level, cancellation)
            .await?
        else {
            return Ok(None);
        };
        let selected = selected_model(&configuration)?;
        return Ok(Some(format!(
            "Reasoning changed to {} for {}.",
            configuration.reasoning.name(),
            selected.name()
        )));
    }
    let Some(configuration) = session
        .refresh_configuration_with_cancellation(cancellation)
        .await?
    else {
        return Ok(None);
    };
    let selected = selected_model(&configuration)?;
    Ok(Some(format!(
        "Current reasoning: {}.\nAvailable for {}: {}.\n\nUse /reasoning <level> to change it.",
        configuration.reasoning.name(),
        selected.name(),
        format_levels(selected)
    )))
}

fn selected_model(
    configuration: &AgentSessionConfiguration,
) -> Result<&ModelChoice, LocalHostError> {
    configuration
        .models
        .iter()
        .find(|model| model.selection_id() == configuration.model)
        .ok_or_else(|| {
            LocalHostError::Configuration(
                "active model is missing from the refreshed provider catalog".to_owned(),
            )
        })
}

fn format_levels(model: &ModelChoice) -> String {
    model
        .reasoning_levels()
        .iter()
        .map(|level| level.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use renoa_local::ReasoningLevel;
    use renoa_protocol::{
        AgentMessageKind, AgentOrigin, Author, CommandEnvelope, CommandId, CommandInput,
        PrincipalId, SurfaceRef, TargetRef,
    };

    use super::{ModelControl, Refusal, Request, SONNET_MEDIUM_MODEL, SessionControl, request};

    fn text(text: &str, author: Author) -> CommandEnvelope {
        CommandEnvelope {
            command_id: CommandId::new(),
            principal_id: PrincipalId::new(),
            surface: SurfaceRef::new("test"),
            target: TargetRef::new("agent:test"),
            input: CommandInput::Text {
                text: text.to_owned(),
                context: None,
                author,
                quiet: false,
                steer: false,
                attachments: Vec::new(),
            },
            origin: None,
        }
    }

    #[test]
    fn only_the_owners_bare_compact_is_a_control() {
        assert_eq!(
            request(&text(" /compact\n", Author::Principal)),
            Ok(Request::Compact)
        );
        assert_eq!(
            request(&text("/compact", Author::Guest)),
            Ok(Request::Turn),
            "a guest cannot spend the owner's model calls"
        );
        assert_eq!(
            request(&text("/compactly", Author::Principal)),
            Ok(Request::Turn)
        );
        assert_eq!(
            request(&text("summarize please", Author::Principal)),
            Ok(Request::Turn)
        );
    }

    #[test]
    fn the_owners_compact_with_words_is_refused_and_a_guests_is_not() {
        assert!(matches!(
            request(&text("/compact now", Author::Principal)),
            Err(Refusal(reason)) if reason.contains("on its own")
        ));
        assert_eq!(
            request(&text("/compact now", Author::Guest)),
            Ok(Request::Turn)
        );
    }

    #[test]
    fn another_agents_controls_are_messages() {
        for body in ["/compact", "/sonnet-medium", "/model", "/reasoning low"] {
            let mut command = text(body, Author::Principal);
            command.origin = Some(AgentOrigin {
                from_command: CommandId::new(),
                from: TargetRef::new("agent:sender"),
                name: "Sender".to_owned(),
                primary: false,
                depth: 1,
                kind: AgentMessageKind::Request,
            });
            assert_eq!(
                request(&command),
                Ok(Request::Turn),
                "peer agent message `{body}` must not invoke owner controls"
            );
        }
    }

    #[test]
    fn sonnet_medium_shortcut_is_owner_only() {
        assert_eq!(
            request(&text(" /sonnet-medium \n", Author::Principal)),
            Ok(Request::Session(SessionControl::Model(ModelControl::Set {
                model: SONNET_MEDIUM_MODEL.to_owned(),
                reasoning: Some(ReasoningLevel::Medium),
            })))
        );
        assert!(matches!(
            request(&text("/sonnet-medium now", Author::Principal)),
            Err(Refusal(reason)) if reason.contains("on its own")
        ));
        assert_eq!(
            request(&text("/sonnet-medium", Author::Guest)),
            Ok(Request::Turn)
        );
        assert_eq!(
            request(&text("/sonnet-medium-extra", Author::Principal)),
            Ok(Request::Turn)
        );
    }

    #[test]
    fn model_and_reasoning_controls_parse_and_validate_arguments() {
        assert_eq!(
            request(&text("/model", Author::Principal)),
            Ok(Request::Session(SessionControl::Model(ModelControl::Show)))
        );
        assert_eq!(
            request(&text(
                "/model anthropic/claude-sonnet-5-6",
                Author::Principal
            )),
            Ok(Request::Session(SessionControl::Model(ModelControl::Set {
                model: "anthropic/claude-sonnet-5-6".to_owned(),
                reasoning: None,
            })))
        );
        assert_eq!(
            request(&text(
                "/model anthropic/claude-sonnet-5-6 MEDIUM",
                Author::Principal
            )),
            Ok(Request::Session(SessionControl::Model(ModelControl::Set {
                model: "anthropic/claude-sonnet-5-6".to_owned(),
                reasoning: Some(ReasoningLevel::Medium),
            })))
        );
        assert!(request(&text("/model foo banana", Author::Principal)).is_err());
        assert!(request(&text("/model a low extra", Author::Principal)).is_err());
        assert_eq!(
            request(&text("/modeling", Author::Principal)),
            Ok(Request::Turn)
        );
        assert_eq!(
            request(&text("/model anthropic/claude-sonnet-5-6", Author::Guest)),
            Ok(Request::Turn)
        );

        assert_eq!(
            request(&text("/reasoning", Author::Principal)),
            Ok(Request::Session(SessionControl::Reasoning(None)))
        );
        assert_eq!(
            request(&text("/reasoning Low", Author::Principal)),
            Ok(Request::Session(SessionControl::Reasoning(Some(
                ReasoningLevel::Low
            ))))
        );
        assert!(request(&text("/reasoning ultra", Author::Principal)).is_err());
        assert!(request(&text("/reasoning low high", Author::Principal)).is_err());
        assert_eq!(
            request(&text("/reasoning low", Author::Guest)),
            Ok(Request::Turn)
        );
    }
}
