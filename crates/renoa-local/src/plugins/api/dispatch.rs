use std::path::Path;

use renoa_agent::ToolUpdates;
use renoa_kernel::AgentId;
use tokio_util::sync::CancellationToken;

use super::{PluginRequest, PluginSource, inventory::PluginInventoryPage};
use crate::mcp::McpCatalogSnapshot;
use crate::plugins::{
    InstalledPlugin, PluginAddOutcome, PluginConnectionRequest, PluginCredential, PluginError,
    PluginInspection, PluginManager, intake,
    manager::{ProfileAuthorizationRequest, ProfileConnectionRequest},
};

/// A caller-owned stable operation identity and its cancellable progress channel.
/// Reuse `operation_id` when resuming the same interrupted authorization operation.
pub struct PluginInvocation<'a> {
    pub operation_id: &'a str,
    pub updates: Option<&'a ToolUpdates>,
    pub cancellation: CancellationToken,
}

/// Typed lifecycle outcomes shared by Host controls and the agent tool adapter.
pub enum PluginOutcome {
    Inspected(PluginInspection),
    Installed(InstalledPlugin),
    Added(Box<PluginAddOutcome>),
    Listed(PluginInventoryPage),
    Activation(crate::plugins::PluginActivation),
    HostActivation(crate::plugins::host::state::HostPluginActivation),
    HostSettings(crate::plugins::host::settings::HostPluginSettings),
    Connected {
        package_digest: String,
        server: String,
        connection: String,
        snapshot: McpCatalogSnapshot,
    },
    Authorized {
        connection: String,
        snapshot: McpCatalogSnapshot,
    },
    Disconnected {
        connection: String,
        catalog_retained: bool,
    },
    Enabled {
        connection: String,
    },
}

impl PluginManager {
    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive dispatch table owns the lifecycle actions"
    )]
    pub(crate) async fn invoke(
        &self,
        agent_id: &AgentId,
        workspace: &Path,
        request: PluginRequest,
        invocation: PluginInvocation<'_>,
    ) -> Result<PluginOutcome, PluginError> {
        intake::require_active(&invocation.cancellation)?;
        if invocation.operation_id.is_empty()
            || invocation.operation_id.len() > 256
            || invocation.operation_id.chars().any(char::is_control)
        {
            return Err(PluginError::Invalid(
                "operation_id must be a nonempty bounded stable identity".to_owned(),
            ));
        }
        if let PluginRequest::Deactivate { plugin_id } | PluginRequest::EnablePlugin { plugin_id } =
            &request
            && let Some(plugin) = crate::plugins::host::HostPluginId::parse(plugin_id)
        {
            let enabled = matches!(request, PluginRequest::EnablePlugin { .. });
            let database = self.mcp_catalog().path().to_path_buf();
            let agent = *agent_id;
            let operation = invocation.operation_id.to_owned();
            return Ok(PluginOutcome::HostActivation(
                tokio::task::spawn_blocking(move || {
                    crate::plugins::host::state::change(
                        &database, agent, plugin, enabled, &operation,
                    )
                })
                .await??,
            ));
        }
        match request {
            PluginRequest::Inspect { source } => {
                intake::validate_inspect(&source)?;
                let inspected = match source {
                    PluginSource::Installed { package_digest } => {
                        let store = self.store.clone();
                        let installed =
                            tokio::task::spawn_blocking(move || store.load(&package_digest))
                                .await??;
                        super::super::PluginInspection {
                            digest: installed.digest,
                            source: None,
                            metadata: installed.metadata,
                            mcp_servers: installed.mcp_servers,
                            notices: installed.notices,
                        }
                    }
                    source => {
                        self.capture_source_for_inspect(source, workspace, invocation.cancellation)
                            .await?
                            .inspection
                    }
                };
                Ok(PluginOutcome::Inspected(inspected))
            }
            PluginRequest::Install {
                source,
                expected_digest,
            } => {
                let installed = self
                    .install_source(source, workspace, &expected_digest, invocation.cancellation)
                    .await?;
                Ok(PluginOutcome::Installed(installed))
            }
            PluginRequest::Add {
                source,
                expected_digest,
                server,
                connection,
                credential,
                replace,
            } => {
                intake::validate_pinned(&source)?;
                let connection = if server.is_some()
                    || connection.is_some()
                    || credential.is_some()
                    || replace
                {
                    Some(PluginConnectionRequest::new(
                        connection,
                        server,
                        credential.map_or(PluginCredential::None, Into::into),
                        replace,
                    ))
                } else {
                    None
                };
                Ok(PluginOutcome::Added(Box::new(
                    self.add_to_profile(
                        crate::plugins::manager::AddOperationContext {
                            agent_id,
                            workspace,
                            operation_id: invocation.operation_id,
                            updates: invocation.updates,
                        },
                        source,
                        expected_digest,
                        connection,
                        invocation.cancellation,
                    )
                    .await?,
                )))
            }
            PluginRequest::List { cursor, limit } => {
                if !(1..=super::MAX_PLUGIN_PAGE).contains(&limit) {
                    return Err(PluginError::Invalid(format!(
                        "list limit must be between 1 and {}",
                        super::MAX_PLUGIN_PAGE
                    )));
                }
                let packages = self.list_report().await?;
                let snapshot = self.agent_snapshot(agent_id).await?;
                Ok(PluginOutcome::Listed(PluginInventoryPage::new(
                    &packages,
                    &snapshot.connections,
                    &snapshot.skills,
                    &snapshot.activations,
                    &crate::plugins::host::HostPluginId::ALL
                        .into_iter()
                        .map(|plugin| {
                            let catalog = self.mcp_catalog();
                            let database = catalog.path();
                            let activation = crate::plugins::host::state::HostPluginActivation {
                                plugin_id: plugin.id().to_owned(),
                                enabled: crate::plugins::host::state::enabled(
                                    database, *agent_id, plugin,
                                )?,
                            };
                            let settings = crate::plugins::host::settings::configurable(plugin)
                                .then(|| {
                                    crate::plugins::host::settings::read(
                                        database, *agent_id, plugin,
                                    )
                                })
                                .transpose()?;
                            Ok((activation, settings))
                        })
                        .collect::<Result<Vec<_>, PluginError>>()?,
                    cursor.as_deref(),
                    limit,
                )?))
            }
            PluginRequest::ConfigurePlugin {
                plugin_id,
                settings,
            } => {
                let plugin =
                    crate::plugins::host::HostPluginId::parse(&plugin_id).ok_or_else(|| {
                        PluginError::Invalid(format!("{plugin_id} is not a compiled Host plugin"))
                    })?;
                let value = serde_json::Value::Object(settings);
                let database = self.mcp_catalog().path().to_path_buf();
                let agent = *agent_id;
                let operation = invocation.operation_id.to_owned();
                if plugin == crate::plugins::host::HostPluginId::Upstox {
                    let parsed =
                        crate::plugins::host::upstox::UpstoxSettings::validate(value.clone())?;
                    let preflight_db = database.clone();
                    let preflight_val = value.clone();
                    let preflight_op = operation.clone();
                    if let Some(replayed) = tokio::task::spawn_blocking(move || {
                        crate::plugins::host::settings::preflight_configure(
                            &preflight_db,
                            agent,
                            plugin,
                            preflight_val,
                            &preflight_op,
                        )
                    })
                    .await??
                    {
                        return Ok(PluginOutcome::HostSettings(replayed));
                    }
                    let auth = crate::mcp::McpConnectionAuth::SecretServiceBearer {
                        credential_id: crate::plugins::host::upstox::CREDENTIAL_ID.to_owned(),
                    };
                    if parsed.replace_token {
                        self.authorizations()
                            .replace_credentials(
                                &auth,
                                invocation.operation_id,
                                invocation.updates,
                                invocation.cancellation.clone(),
                            )
                            .await?;
                    } else {
                        self.authorizations()
                            .ensure_credentials(
                                &auth,
                                invocation.operation_id,
                                invocation.updates,
                                invocation.cancellation.clone(),
                            )
                            .await?;
                    }
                }
                Ok(PluginOutcome::HostSettings(
                    tokio::task::spawn_blocking(move || {
                        crate::plugins::host::settings::configure(
                            &database, agent, plugin, value, &operation,
                        )
                    })
                    .await??,
                ))
            }
            PluginRequest::Activate { package_digest } => Ok(PluginOutcome::Activation(
                self.change_activation(
                    agent_id,
                    crate::plugins::activation::ActivationChange::Activate { package_digest },
                    invocation.operation_id,
                )
                .await?,
            )),
            PluginRequest::Deactivate { plugin_id } => Ok(PluginOutcome::Activation(
                self.change_activation(
                    agent_id,
                    crate::plugins::activation::ActivationChange::Deactivate { plugin_id },
                    invocation.operation_id,
                )
                .await?,
            )),
            PluginRequest::EnablePlugin { plugin_id } => Ok(PluginOutcome::Activation(
                self.change_activation(
                    agent_id,
                    crate::plugins::activation::ActivationChange::Enable { plugin_id },
                    invocation.operation_id,
                )
                .await?,
            )),
            PluginRequest::ReplacePlugin {
                plugin_id,
                package_digest,
                expected_digest,
            } => Ok(PluginOutcome::Activation(
                self.change_activation(
                    agent_id,
                    crate::plugins::activation::ActivationChange::Replace {
                        plugin_id,
                        package_digest,
                        expected_digest,
                    },
                    invocation.operation_id,
                )
                .await?,
            )),
            PluginRequest::Connect {
                package_digest,
                server,
                connection,
                credential,
                replace,
                restart,
                required_scope,
            } => {
                let snapshot = self
                    .connect_profile_operation(
                        ProfileConnectionRequest {
                            agent_id,
                            package_digest: &package_digest,
                            server_id: &server,
                            connection_id: &connection,
                            credential: credential.map_or(PluginCredential::None, Into::into),
                            replace,
                            restart,
                            requested_scope: required_scope.as_deref(),
                            operation_id: invocation.operation_id,
                            updates: invocation.updates,
                        },
                        invocation.cancellation,
                    )
                    .await?;
                Ok(PluginOutcome::Connected {
                    package_digest,
                    server,
                    connection,
                    snapshot,
                })
            }
            PluginRequest::Authorize {
                connection,
                restart,
                required_scope,
            } => {
                let snapshot = self
                    .authorize_profile(
                        ProfileAuthorizationRequest {
                            agent_id,
                            connection_id: &connection,
                            operation_id: invocation.operation_id,
                            restart,
                            requested_scope: required_scope.as_deref(),
                            updates: invocation.updates,
                        },
                        invocation.cancellation,
                    )
                    .await?;
                Ok(PluginOutcome::Authorized {
                    connection,
                    snapshot,
                })
            }
            PluginRequest::Disconnect { connection } => {
                let catalog_retained = self.disconnect_agent(agent_id, connection.clone()).await?;
                Ok(PluginOutcome::Disconnected {
                    connection,
                    catalog_retained,
                })
            }
            PluginRequest::Enable { connection } => {
                self.enable_agent(agent_id, connection.clone()).await?;
                Ok(PluginOutcome::Enabled { connection })
            }
        }
    }

    pub(crate) async fn install_source(
        &self,
        source: PluginSource,
        workspace: &Path,
        expected_digest: &str,
        cancellation: CancellationToken,
    ) -> Result<InstalledPlugin, PluginError> {
        intake::validate_pinned(&source)?;
        super::super::store::validate_digest(expected_digest)?;
        let installed = if let PluginSource::Installed { package_digest } = &source {
            if package_digest != expected_digest {
                return Err(PluginError::Conflict(
                    "installed source and expected_digest differ".to_owned(),
                ));
            }
            self.load_available(package_digest).await?
        } else {
            // Reuse verified published content even if its source disappeared.
            match self.load_local(expected_digest).await {
                Ok(installed) => installed,
                Err(PluginError::NotFound(_)) => {
                    let captured = self
                        .capture_source(source, workspace, cancellation.clone())
                        .await?;
                    if captured.inspection.digest != expected_digest {
                        return Err(PluginError::Conflict(format!(
                            "plugin source changed after inspection: expected {expected_digest}, found {}",
                            captured.inspection.digest
                        )));
                    }
                    intake::require_active(&cancellation)?;
                    let store = self.store.clone();
                    tokio::task::spawn_blocking(move || store.install_captured(&captured)).await??
                }
                Err(error) => return Err(error),
            }
        };
        // Explicit install re-admits verified retained revisions. Ordinary reads
        // keep the library's admission state unchanged.
        let store = self.store.clone();
        let verified = installed.clone();
        tokio::task::spawn_blocking(move || store.record(&verified)).await??;
        self.synchronize_installed(&installed).await?;
        Ok(installed)
    }
}
