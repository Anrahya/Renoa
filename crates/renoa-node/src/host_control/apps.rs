//! The apps an agent can use, listed, switched and re-authorized by the owner.
//! Switching one off takes its tools away and keeps its sign-in; switching it
//! on again needs none.

use std::sync::Arc;

use renoa_local::{
    AgentApp, AppAuthorizationStatus, LocalHost, LocalHostError, McpHostError, PluginError,
};
use serde::Deserialize;

use super::{
    owner_authorize::OwnerAuthorizations,
    reply::{CONFLICT, NOT_FOUND, Reply, UNAVAILABLE, UNPROCESSABLE, agent_id, log},
};

/// The state asked for. Asking twice is the same as asking once.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Switch {
    enabled: bool,
}

pub(super) async fn list(host: &LocalHost, id: &str) -> Reply {
    match agent_id(id) {
        Ok(agent) => answer(host.agent_apps(agent).await),
        Err(reply) => reply,
    }
}

pub(super) async fn set(host: &LocalHost, id: &str, connection: &str, switch: Switch) -> Reply {
    match agent_id(id) {
        Ok(agent) => answer(host.set_agent_app(agent, connection, switch.enabled).await),
        Err(reply) => reply,
    }
}

/// Starts or resumes the connection's own authorization flow at the owner's
/// request, returning the setup link the person must open or an already
/// authorized outcome.
pub(super) async fn authorize(
    host: Arc<LocalHost>,
    watches: &OwnerAuthorizations,
    id: &str,
    connection: &str,
) -> Reply {
    let agent = match agent_id(id) {
        Ok(agent) => agent,
        Err(reply) => return reply,
    };
    if let Err(error) = host
        .validate_agent_app_authorization(agent, connection)
        .await
    {
        return failure(&error);
    }
    // A retry replaces any pending watch and waits for it to clean up the
    // abandoned flow before the new flow starts.
    watches.replace(connection).await;
    let operation_id = format!("host-authorize.{}", uuid::Uuid::new_v4());
    match host
        .authorize_agent_app(agent, connection, &operation_id)
        .await
    {
        Ok(authorization) => {
            if authorization.status == AppAuthorizationStatus::SetupRequired {
                watches
                    .watch(
                        Arc::clone(&host),
                        agent,
                        connection.to_owned(),
                        operation_id,
                    )
                    .await;
            }
            Reply::json(&authorization)
        }
        Err(error) => failure(&error),
    }
}

fn answer(outcome: Result<Vec<AgentApp>, LocalHostError>) -> Reply {
    #[derive(serde::Serialize)]
    struct Apps {
        apps: Vec<AgentApp>,
    }
    match outcome {
        Ok(apps) => Reply::json(&Apps { apps }),
        Err(error) => failure(&error),
    }
}

fn failure(error: &LocalHostError) -> Reply {
    match error {
        LocalHostError::AgentNotFound(_) => {
            Reply::failure(NOT_FOUND, "not_found", "This agent no longer exists.")
        }
        LocalHostError::Mcp(mcp) | LocalHostError::Plugin(PluginError::Mcp(mcp)) => match mcp {
            // An unknown connection, or one whose sign-in never finished.
            McpHostError::NotFound(_) => Reply::failure(
                NOT_FOUND,
                "app_not_found",
                "This app is not set up any more. Ask an agent to connect it again.",
            ),
            McpHostError::Invalid(reason) => Reply::failure(UNPROCESSABLE, "invalid_app", reason),
            // The plugin that serves it is switched off, replaced or not
            // admitted for this agent.
            McpHostError::Conflict(reason) => Reply::failure(CONFLICT, "app_unavailable", reason),
            _ => unavailable(error),
        },
        LocalHostError::Plugin(PluginError::Invalid(reason)) => {
            Reply::failure(UNPROCESSABLE, "invalid_app", reason)
        }
        LocalHostError::Plugin(PluginError::Conflict(reason)) => {
            Reply::failure(CONFLICT, "app_unavailable", reason)
        }
        _ => unavailable(error),
    }
}

fn unavailable(error: &LocalHostError) -> Reply {
    log("apps", &error.to_string());
    Reply::failure(
        UNAVAILABLE,
        "host_unavailable",
        "The apps could not be read or changed. Retry the same request.",
    )
}
