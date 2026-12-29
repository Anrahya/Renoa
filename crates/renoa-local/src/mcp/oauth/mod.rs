mod browser;
mod callback;
mod callback_receiver;
mod completion;
mod interactive;
mod lock;
pub(super) mod private_secret;
mod process;
mod relay;
mod relay_http;
mod resolution;
mod scope;
mod secret;
pub(super) mod secret_store;
mod sensitive;
mod store;

#[cfg(test)]
mod tests;

use std::{path::PathBuf, time::Duration};

use renoa_kernel::{CommandId, SessionId};
use tokio_util::sync::CancellationToken;

use super::{
    McpAdapterError, McpCatalogStore, McpConnectionAuth, McpCredentialHeader,
    McpCredentialResolver, McpHostError, McpOAuthError, McpOAuthRegistration,
    credential_setup::CredentialSetupCoordinator,
};
use crate::plugins::api::SetupLinkSink;
use relay::OAuthRelayClient;
use secret_store::OAuthSecretStore;
pub(super) use sensitive::SensitiveString;
use store::OAuthFlowStore;

pub(super) use private_secret::PrivateSecretStore;
pub(crate) use scope::validate_oauth_scope;

const INTERACTIVE_LOCK_WAIT: Duration = Duration::from_secs(2);
const REFRESH_LOCK_WAIT: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub(crate) struct McpAuthorizationResolver {
    credentials: McpCredentialResolver,
    oauth: OAuthCoordinator,
    credential_setup: Option<CredentialSetupCoordinator>,
}

pub(crate) struct McpOAuthAuthorizationRequest<'a> {
    pub(crate) connection_id: &'a str,
    pub(crate) display_name: Option<&'a str>,
    pub(crate) endpoint: &'a str,
    pub(crate) reference: &'a McpConnectionAuth,
    pub(crate) operation_id: &'a str,
    pub(crate) restart: bool,
    pub(crate) requested_scope: Option<&'a str>,
    pub(crate) sink: Option<&'a SetupLinkSink>,
}

#[derive(Clone)]
struct OAuthCoordinator {
    adapter: Option<PathBuf>,
    browser: PathBuf,
    client_metadata_url: Option<String>,
    locks: PathBuf,
    secrets: OAuthSecretStore,
    flows: OAuthFlowStore,
    relay: Option<OAuthRelayClient>,
}

impl McpAuthorizationResolver {
    pub(crate) fn new(
        catalog: &McpCatalogStore,
        adapter: Option<PathBuf>,
        credentials: McpCredentialResolver,
    ) -> Self {
        let data_root = catalog
            .path()
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."));
        let oauth = OAuthCoordinator {
            adapter,
            browser: PathBuf::from("xdg-open"),
            client_metadata_url: None,
            locks: data_root.join("oauth-locks"),
            secrets: OAuthSecretStore::service(credentials.secret_tool_executable()),
            flows: OAuthFlowStore::new(catalog.path().to_path_buf()),
            relay: None,
        };
        Self {
            credentials,
            oauth,
            credential_setup: None,
        }
    }

    pub(crate) fn with_remote_oauth(
        catalog: &McpCatalogStore,
        adapter: Option<PathBuf>,
        credentials: McpCredentialResolver,
        relay_origin: &str,
        relay_credentials: &std::path::Path,
        credentials_directory: &std::path::Path,
    ) -> Result<Self, McpHostError> {
        let data_root = catalog
            .path()
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."));
        let relay = OAuthRelayClient::new(relay_origin, relay_credentials)?;
        let client_metadata_url = url::Url::parse(relay_origin)
            .map_err(|_| McpOAuthError::Invalid("OAuth relay origin is not a URL".to_owned()))?
            .join("/v1/oauth/client-metadata.json")
            .map_err(|_| McpOAuthError::Invalid("OAuth client metadata URL is invalid".to_owned()))?
            .to_string();
        let private_secrets =
            PrivateSecretStore::initialize(credentials_directory.join("oauth-secrets"))?;
        let credentials = credentials.with_private_store(private_secrets.clone());
        let credential_setup = CredentialSetupCoordinator::new(
            relay_origin,
            relay_credentials,
            private_secrets.clone(),
            data_root.join("credential-relay-state"),
        )?;
        let oauth = OAuthCoordinator {
            adapter,
            browser: PathBuf::from("xdg-open"),
            client_metadata_url: Some(client_metadata_url),
            locks: data_root.join("oauth-locks"),
            secrets: OAuthSecretStore::from_private(private_secrets),
            flows: OAuthFlowStore::new(catalog.path().to_path_buf()),
            relay: Some(relay),
        };
        Ok(Self {
            credentials,
            oauth,
            credential_setup: Some(credential_setup),
        })
    }

    pub(crate) async fn ensure_credentials(
        &self,
        reference: &McpConnectionAuth,
        operation_id: &str,
        sink: Option<&SetupLinkSink>,
        cancellation: CancellationToken,
    ) -> Result<(), McpHostError> {
        let Some(setup) = &self.credential_setup else {
            return Ok(());
        };
        setup
            .ensure(reference, operation_id, sink, cancellation)
            .await
    }

    /// Prompts through the credential setup relay to replace an existing
    /// stored credential without discarding the old value until the
    /// replacement is stored.
    pub(crate) async fn replace_credentials(
        &self,
        reference: &McpConnectionAuth,
        operation_id: &str,
        sink: Option<&SetupLinkSink>,
        cancellation: CancellationToken,
    ) -> Result<(), McpHostError> {
        let Some(setup) = &self.credential_setup else {
            return Err(McpHostError::Invalid(
                "interactive credential rotation requires the Host credential setup relay; update the stored secret in your local keyring directly".to_owned(),
            ));
        };
        setup
            .replace(reference, operation_id, sink, cancellation)
            .await
    }

    pub(crate) async fn automatic_oauth(
        &self,
        connection_id: &str,
        endpoint: &str,
        cancellation: CancellationToken,
    ) -> Result<McpConnectionAuth, McpHostError> {
        self.oauth
            .automatic_reference(connection_id, endpoint, cancellation)
            .await
    }

    pub(crate) async fn resolve(
        &self,
        connection_id: &str,
        endpoint: &str,
        reference: &McpConnectionAuth,
        operation_id: &str,
        cancellation: CancellationToken,
    ) -> Result<Option<McpCredentialHeader>, McpHostError> {
        if reference.oauth_credential_id().is_some() {
            return self
                .oauth
                .resolve(
                    connection_id,
                    endpoint,
                    reference,
                    operation_id,
                    cancellation,
                )
                .await
                .map(Some);
        }
        self.credentials
            .resolve(reference, cancellation)
            .await
            .map_err(McpAdapterError::from)
            .map_err(McpHostError::from)
    }

    /// Whether this Host has a remote OAuth relay, the only way an
    /// owner-initiated browser sign-in can finish without a local browser.
    pub(crate) fn has_oauth_relay(&self) -> bool {
        self.oauth.relay.is_some()
    }

    /// Whether an OAuth connection's pre-registered client is already stored.
    /// An owner-initiated reconnect cannot show a credential-setup link and
    /// resume sign-in later, so callers refuse before starting a dead-end.
    pub(crate) async fn oauth_client_ready(
        &self,
        reference: &McpConnectionAuth,
        cancellation: CancellationToken,
    ) -> Result<bool, McpHostError> {
        let Some(McpOAuthRegistration::PreRegistered { credential_id, .. }) =
            reference.oauth_registration()
        else {
            return Ok(true);
        };
        self.oauth
            .secrets
            .has_pre_registered_client(credential_id, cancellation)
            .await
    }

    /// Removes a waiting interactive flow, its pending bundle and its relay
    /// reservation. A flow whose exchange may have dispatched stays so its
    /// uncertain outcome is never erased.
    pub(crate) async fn abandon_interactive_flow(
        &self,
        connection_id: &str,
        operation_id: &str,
        credential_id: Option<&str>,
    ) -> Result<(), McpHostError> {
        self.oauth
            .abandon_saved_flow(connection_id, operation_id, credential_id, false)
            .await
    }

    /// Whether `operation_id` showed a sign-in link for `connection_id` that
    /// is still saved, so its callback can be waited for without a turn.
    pub(crate) async fn shown_by(
        &self,
        connection_id: &str,
        operation_id: &str,
    ) -> Result<bool, McpHostError> {
        Ok(self
            .oauth
            .flows
            .load(connection_id)
            .await?
            .is_some_and(|flow| flow.operation_id == operation_id))
    }

    pub(crate) async fn authorize(
        &self,
        request: McpOAuthAuthorizationRequest<'_>,
        cancellation: CancellationToken,
    ) -> Result<McpCredentialHeader, McpHostError> {
        if request.reference.oauth_credential_id().is_none() {
            return Err(McpOAuthError::Invalid(format!(
                "connection '{}' is not configured for OAuth",
                request.connection_id
            ))
            .into());
        }
        self.oauth.authorize(request, cancellation).await
    }
}

impl OAuthCoordinator {
    fn adapter(&self) -> Result<&std::path::Path, McpHostError> {
        self.adapter.as_deref().ok_or_else(|| {
            McpHostError::Adapter(McpAdapterError::Protocol(
                "RENOA_MCP_ADAPTER must be set before MCP OAuth can run".to_owned(),
            ))
        })
    }

    fn credential_id(reference: &McpConnectionAuth) -> Result<&str, McpHostError> {
        reference.oauth_credential_id().ok_or_else(|| {
            McpOAuthError::Invalid("connection credential kind is not OAuth".to_owned()).into()
        })
    }

    async fn automatic_reference(
        &self,
        connection_id: &str,
        endpoint: &str,
        cancellation: CancellationToken,
    ) -> Result<McpConnectionAuth, McpHostError> {
        let discovery = process::discover(self.adapter()?, endpoint, cancellation.clone()).await?;
        let credential_id = automatic_client_credential_id(&discovery.issuer);
        let has_pre_registered = self
            .secrets
            .has_pre_registered_client(&credential_id, cancellation)
            .await?;
        let registration = select_automatic_registration(
            &discovery,
            self.client_metadata_url.as_deref(),
            &credential_id,
            has_pre_registered,
        )?;
        McpConnectionAuth::oauth(connection_id, endpoint, registration)
    }

    async fn adapter_registration(
        &self,
        reference: &McpConnectionAuth,
        cancellation: CancellationToken,
    ) -> Result<process::OAuthRegistration, McpHostError> {
        match reference.oauth_registration().ok_or_else(|| {
            McpOAuthError::Invalid("connection credential kind is not OAuth".to_owned())
        })? {
            McpOAuthRegistration::Dynamic => Ok(process::OAuthRegistration::Dynamic),
            McpOAuthRegistration::ClientMetadata { url } => {
                Ok(process::OAuthRegistration::ClientMetadata {
                    client_metadata_url: url.clone(),
                })
            }
            McpOAuthRegistration::PreRegistered {
                credential_id,
                issuer,
            } => {
                let client = self
                    .secrets
                    .load_pre_registered_client(credential_id, cancellation)
                    .await?;
                if issuer
                    .as_ref()
                    .is_some_and(|issuer| *issuer != client.issuer)
                {
                    return Err(McpOAuthError::Invalid(format!(
                        "pre-registered OAuth credential '{credential_id}' belongs to a different authorization server"
                    ))
                    .into());
                }
                Ok(process::OAuthRegistration::PreRegistered {
                    issuer: client.issuer,
                    client_id: client.client_id,
                    client_secret: client.client_secret,
                })
            }
        }
    }
}

fn automatic_client_credential_id(issuer: &str) -> String {
    let mut identity = b"renoa automatic OAuth client v1\0".to_vec();
    identity.extend_from_slice(issuer.as_bytes());
    format!("oauth-client.{}", crate::mcp::hex_sha256(&identity))
}

fn select_automatic_registration(
    discovery: &process::OAuthDiscovery,
    client_metadata_url: Option<&str>,
    credential_id: &str,
    has_pre_registered: bool,
) -> Result<McpOAuthRegistration, McpHostError> {
    if has_pre_registered {
        return McpOAuthRegistration::pre_registered_for_issuer(credential_id, &discovery.issuer);
    }
    // DCR precedes CIMD: a server may advertise CIMD yet accept documents only
    // from origins it trusts, and it refuses others in the browser, after the
    // Host can no longer choose again.
    if discovery.dynamic_registration_supported {
        return Ok(McpOAuthRegistration::dynamic());
    }
    if discovery.client_metadata_supported
        && let Some(url) = client_metadata_url
    {
        return McpOAuthRegistration::client_metadata(url);
    }
    McpOAuthRegistration::pre_registered_for_issuer(credential_id, &discovery.issuer)
}

fn adapter_may_have_dispatched(error: &McpAdapterError) -> bool {
    !matches!(
        error,
        McpAdapterError::Resolve(_)
            | McpAdapterError::NotFile(_)
            | McpAdapterError::Encode(_)
            | McpAdapterError::InputLimit
            | McpAdapterError::Start(_)
    )
}

pub(crate) fn operation_id(
    session_id: SessionId,
    command_id: Option<CommandId>,
    call_id: &str,
) -> String {
    match command_id {
        Some(command_id) => format!("{session_id}/{command_id}/{call_id}"),
        None => format!("{session_id}/configuration/{call_id}"),
    }
}
