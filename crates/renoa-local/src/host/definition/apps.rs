//! The apps an agent can use, as the owner sees and switches them: every Host
//! connection with a complete catalog, named by the plugin that serves it,
//! and whether the agent has it. Switching one off takes its tools away from
//! the agent and keeps the connection, its sign-in and its catalog, so
//! switching it back on needs no new sign-in; the plugin's skills stay, as
//! after `plugin_manage` disconnect.

use renoa_kernel::AgentId;
use rusqlite::Connection;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::{LocalHost, LocalHostError, catalog, catalog_error, store};
use crate::{
    mcp::{McpConnectionAuth, validate_identity},
    plugins::{api::SetupLinkSink, manager::ProfileAuthorizationRequest},
};

/// One Host connection, as an agent's owner sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AgentApp {
    /// The connection's id, which switching it names.
    pub connection: String,
    /// The name of the installed plugin that serves it, if any.
    pub name: Option<String>,
    /// Where the agent reaches it.
    pub endpoint: String,
    /// Whether the agent can use it now.
    pub on: bool,
}

/// What an owner-initiated connection authorization came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AppAuthorizationStatus {
    /// The owner must open a setup link before the connection is authorized.
    SetupRequired,
    /// The connection authorized without needing a link.
    Authorized,
}

/// The owner's answer to an authorization request for one connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AppAuthorization {
    /// The connection this answer is about.
    pub connection: String,
    /// What the owner does next.
    pub status: AppAuthorizationStatus,
    /// The validated setup link, when one must be opened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup_url: Option<String>,
    /// When the setup link stops working, in Unix milliseconds, when it says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
}

impl LocalHost {
    /// Lists every Host connection with a complete catalog and whether `id`
    /// can use it.
    ///
    /// # Errors
    /// Returns `AgentNotFound` for an unknown agent and catalog storage errors.
    pub async fn agent_apps(&self, id: AgentId) -> Result<Vec<AgentApp>, LocalHostError> {
        let database = self.config.database.clone();
        tokio::task::spawn_blocking(move || {
            let connection = catalog::open_verified(&database)?;
            if !store::exists(&connection, id)? {
                return Err(LocalHostError::AgentNotFound(id));
            }
            read(&connection, id)
        })
        .await?
    }

    /// Gives `id` the connection `connection_id` or takes it away, then lists
    /// the agent's apps. Either is idempotent.
    ///
    /// # Errors
    /// Rejects a malformed connection id, unknown agents or connections,
    /// turning on a connection whose catalog is not complete or whose plugin
    /// the agent cannot select, and storage failures.
    pub async fn set_agent_app(
        &self,
        id: AgentId,
        connection_id: &str,
        on: bool,
    ) -> Result<Vec<AgentApp>, LocalHostError> {
        validate_identity("connection", connection_id)?;
        if on {
            self.enable_agent_connection(id, connection_id).await?;
        } else {
            self.require_agent(id).await?;
            let catalog = self.config.mcp_catalog.clone();
            let agent = id.to_string();
            let connection_id = connection_id.to_owned();
            tokio::task::spawn_blocking(move || {
                catalog.disable_agent_connection(&agent, &connection_id)
            })
            .await??;
        }
        self.agent_apps(id).await
    }

    /// Checks that `id` can authorize `connection_id` at all, with a remote
    /// relay available to finish the browser sign-in. Every check reads only,
    /// so a refusal leaves no flow row, file or relay reservation behind.
    ///
    /// # Errors
    /// Rejects a malformed connection id, unknown agents or connections,
    /// connections that do not authorize with a browser sign-in, a Host with
    /// no OAuth relay, and plugins that are switched off or replaced for the
    /// agent.
    pub async fn validate_agent_app_authorization(
        &self,
        id: AgentId,
        connection_id: &str,
    ) -> Result<(), LocalHostError> {
        self.authorizable_app(id, connection_id).await.map(|_| ())
    }

    /// Starts the connection's existing plugin authorization flow for an
    /// owner-initiated reconnect under `operation_id`.
    ///
    /// A connection whose stored credential already resolves without
    /// interaction is reported as authorized without starting a flow. When a
    /// setup link is returned, the owner's Host keeps watching under the same
    /// `operation_id` with [`Self::complete_agent_app_authorization`].
    ///
    /// # Errors
    /// Rejects a malformed operation or connection id, unknown agents or
    /// connections, connections that do not authorize with a browser sign-in,
    /// a Host with no OAuth relay, plugins that are switched off or replaced
    /// for the agent, and storage or authorization failures.
    pub async fn authorize_agent_app(
        &self,
        id: AgentId,
        connection_id: &str,
        operation_id: &str,
    ) -> Result<AppAuthorization, LocalHostError> {
        validate_authorization_operation(operation_id)?;
        let config = self.authorizable_app(id, connection_id).await?;
        let resolve_operation = format!("host-resolve.{}", uuid::Uuid::new_v4());
        let resolved = self
            .config
            .mcp_authorizations
            .resolve(
                connection_id,
                &config.endpoint,
                &config.auth,
                &resolve_operation,
                CancellationToken::new(),
            )
            .await;
        if resolved.is_ok() {
            return Ok(AppAuthorization {
                connection: connection_id.to_owned(),
                status: AppAuthorizationStatus::Authorized,
                setup_url: None,
                expires_at_ms: None,
            });
        }
        let (captured, sink) = SetupLinkSink::capture();
        let outcome = self
            .config
            .plugins
            .authorize_profile(
                ProfileAuthorizationRequest {
                    agent_id: &id,
                    connection_id,
                    operation_id,
                    restart: true,
                    requested_scope: None,
                    sink: Some(&sink),
                },
                CancellationToken::new(),
            )
            .await;
        match outcome {
            Ok(_snapshot) => Ok(AppAuthorization {
                connection: connection_id.to_owned(),
                status: AppAuthorizationStatus::Authorized,
                setup_url: None,
                expires_at_ms: None,
            }),
            Err(crate::plugins::PluginError::Mcp(crate::mcp::McpHostError::AwaitingPerson {
                ..
            })) => {
                let Some(link) = captured.take() else {
                    self.abandon_owner_authorization(connection_id, operation_id)
                        .await;
                    return Err(crate::mcp::McpHostError::Invalid(
                        "the authorization flow finished without a usable setup link".to_owned(),
                    )
                    .into());
                };
                Ok(AppAuthorization {
                    connection: connection_id.to_owned(),
                    status: AppAuthorizationStatus::SetupRequired,
                    setup_url: Some(link.url.to_string()),
                    expires_at_ms: link.expires_at_ms,
                })
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Waits on the saved authorization flow `operation_id` holds and finishes
    /// it when the owner answers through the relay: exchanges the token,
    /// stores it, refreshes the connection's catalog and removes the waiting
    /// flow. When the wait stops without completing (expiry, cancellation or
    /// drain), the waiting flow, its pending bundle and its relay reservation
    /// are abandoned; an exchange that may have dispatched is kept.
    ///
    /// # Errors
    /// Returns the authorization failure that ended the wait.
    pub async fn complete_agent_app_authorization(
        &self,
        id: AgentId,
        connection_id: &str,
        operation_id: &str,
        cancellation: CancellationToken,
    ) -> Result<(), LocalHostError> {
        let outcome = self
            .config
            .plugins
            .authorize_profile(
                ProfileAuthorizationRequest {
                    agent_id: &id,
                    connection_id,
                    operation_id,
                    restart: false,
                    requested_scope: None,
                    sink: None,
                },
                cancellation,
            )
            .await;
        match outcome {
            Ok(_snapshot) => Ok(()),
            Err(error) => {
                self.abandon_owner_authorization(connection_id, operation_id)
                    .await;
                Err(error.into())
            }
        }
    }

    async fn authorizable_app(
        &self,
        id: AgentId,
        connection_id: &str,
    ) -> Result<crate::mcp::McpConnectionConfig, LocalHostError> {
        validate_identity("connection", connection_id)?;
        let database = self.config.database.clone();
        tokio::task::spawn_blocking(move || -> Result<(), LocalHostError> {
            let connection = catalog::open_verified(&database)?;
            if !store::exists(&connection, id)? {
                return Err(LocalHostError::AgentNotFound(id));
            }
            Ok(())
        })
        .await??;
        let catalog = self.config.mcp_catalog.clone();
        let connection = connection_id.to_owned();
        let config =
            tokio::task::spawn_blocking(move || catalog.connection_config(&connection)).await??;
        if config.stdio.is_some() {
            return Err(crate::mcp::McpHostError::Invalid(
                "stdio MCP connections do not use OAuth authorization".to_owned(),
            )
            .into());
        }
        if !matches!(config.auth, McpConnectionAuth::OAuth { .. }) {
            return Err(crate::mcp::McpHostError::Invalid(
                "this connection does not authorize with a browser sign-in".to_owned(),
            )
            .into());
        }
        if !self.config.mcp_authorizations.has_oauth_relay() {
            return Err(crate::mcp::McpHostError::Conflict(
                "this Host has no OAuth relay, so a browser sign-in cannot finish; configure adapters.oauthRelay on the node"
                    .to_owned(),
            )
            .into());
        }
        match self
            .config
            .mcp_authorizations
            .oauth_client_ready(&config.auth, CancellationToken::new())
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                return Err(crate::mcp::McpHostError::Conflict(
                    "this connection's pre-registered OAuth client is not set up yet; ask the agent to set it up before reconnecting"
                        .to_owned(),
                )
                .into());
            }
            Err(error) => {
                return Err(crate::mcp::McpHostError::Conflict(format!(
                    "this connection's pre-registered OAuth client cannot be used ({error}); ask the agent to set it up before reconnecting"
                ))
                .into());
            }
        }
        self.config
            .plugins
            .preflight_account(&id, connection_id)
            .await?;
        Ok(config)
    }

    async fn abandon_owner_authorization(&self, connection_id: &str, operation_id: &str) {
        let catalog = self.config.mcp_catalog.clone();
        let connection = connection_id.to_owned();
        let credential_id =
            match tokio::task::spawn_blocking(move || catalog.connection_config(&connection)).await
            {
                Ok(Ok(config)) => config.auth.oauth_credential_id().map(str::to_owned),
                Ok(Err(error)) => {
                    cleanup_warning("connection lookup failed", &error.to_string());
                    None
                }
                Err(error) => {
                    cleanup_warning("connection lookup task failed", &error.to_string());
                    None
                }
            };
        if let Err(error) = self
            .config
            .mcp_authorizations
            .abandon_interactive_flow(connection_id, operation_id, credential_id.as_deref())
            .await
        {
            cleanup_warning("flow abandonment failed", &error.to_string());
        }
    }
}

fn validate_authorization_operation(operation_id: &str) -> Result<(), LocalHostError> {
    if operation_id.is_empty()
        || operation_id.len() > 256
        || operation_id.chars().any(char::is_control)
    {
        return Err(LocalHostError::InvalidRequest(
            "operation id must be a nonempty bounded identity".to_owned(),
        ));
    }
    Ok(())
}

fn cleanup_warning(reason: &str, error: &str) {
    renoa_telemetry::event(
        "renoa.host",
        "warn",
        "oauth_flow_cleanup_failed",
        &serde_json::json!({ "reason": reason, "error": error }),
    );
}

fn read(connection: &Connection, id: AgentId) -> Result<Vec<AgentApp>, LocalHostError> {
    // At most one plugin serves an integration: `plugin_mcp_servers` keeps
    // `integration_id` unique.
    let mut statement = connection
        .prepare(
            "SELECT configured.connection_id, plugin.name, integration.endpoint,
                    EXISTS(
                        SELECT 1 FROM host_agent_enabled_mcp_connections AS binding
                        WHERE binding.agent_id = ?1
                          AND binding.connection_id = configured.connection_id
                    )
             FROM mcp_connections AS configured
             JOIN mcp_integrations AS integration
               ON integration.integration_id = configured.integration_id
             JOIN mcp_catalogs AS complete
               ON complete.connection_id = configured.connection_id
             LEFT JOIN plugin_mcp_servers AS server
               ON server.integration_id = configured.integration_id
             LEFT JOIN installed_plugins AS plugin
               ON plugin.plugin_digest = server.plugin_digest
             ORDER BY configured.connection_id",
        )
        .map_err(catalog_error)?;
    statement
        .query_map([id.to_string()], |row| {
            Ok(AgentApp {
                connection: row.get(0)?,
                name: row.get(1)?,
                endpoint: row.get(2)?,
                on: row.get(3)?,
            })
        })
        .map_err(catalog_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(catalog_error)
}
