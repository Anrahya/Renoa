mod process;

use std::{
    io,
    num::{NonZeroU32, NonZeroU64},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use renoa_agent::{Model, ModelError, ModelEventStream, ModelRequest};
use thiserror::Error;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use self::process::sha256_hex;
pub(crate) use self::process::{
    BridgeAction, BridgeDescription, CapturedOutput, ControlAction, classified_error,
    decode_response, decode_response_value, describe_bridge, drain, join_output, model_error,
    run_bridge, stop_bridge_child,
};
use crate::{
    model_catalog::ReasoningLevel, model_worker::ModelWorker, process::configure_process_group,
};

pub(crate) const OUTPUT_LIMIT: usize = 16 * 1_024 * 1_024;
pub(crate) const CONTROL_ACTION_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ModelBridgeError {
    #[error("model adapter cannot be resolved: {0}")]
    Bridge(#[source] io::Error),
    #[error("credential store cannot be resolved: {0}")]
    CredentialStore(#[source] io::Error),
    #[error("model adapter is not a file: {0}")]
    BridgeNotFile(PathBuf),
    #[error("credential store is not a file: {0}")]
    CredentialStoreNotFile(PathBuf),
    #[error("unsupported model provider: {0}")]
    UnsupportedProvider(String),
    #[error("model id must not be empty")]
    EmptyModel,
    #[error("model adapter could not resolve the selected model: {0}")]
    ModelResolution(#[source] ModelError),
    #[error("model adapter reported a zero-token context window")]
    ZeroContextWindow,
    #[error("model adapter reported a zero-token output limit")]
    ZeroProviderOutputLimit,
    #[error("model adapter returned an invalid model specification")]
    InvalidModelSpec,
    #[error("model adapter returned an invalid model binding id")]
    InvalidModelBindingId,
    #[error("model adapter returned an invalid model catalog")]
    InvalidModelCatalog,
}

/// A process-boundary provider adapter for one exact Renoa model request.
pub struct BridgeModel {
    config: ModelBridgeConfig,
    binding_id: String,
    context_window_tokens: NonZeroU64,
    max_output_tokens: NonZeroU32,
    reasoning: ReasoningLevel,
}

#[derive(Clone)]
pub(crate) struct ModelBridgeConfig {
    bridge: PathBuf,
    provider: String,
    model: Option<String>,
    credential_store: PathBuf,
    model_spec: Option<String>,
    reasoning: Option<ReasoningLevel>,
    session_id: Option<renoa_kernel::SessionId>,
    worker: Option<Arc<ModelWorker>>,
}

impl BridgeModel {
    /// Sets durable conversation context for provider cache routing.
    /// `OpenCode` Go refuses streams without a Session ID.
    #[must_use]
    pub fn with_session(mut self, session_id: Option<renoa_kernel::SessionId>) -> Self {
        self.config.session_id = session_id;
        self
    }

    /// Resolves and validates the selected model before accepting work.
    ///
    /// # Errors
    ///
    /// Returns an error when configuration, credentials, or model limits are invalid.
    pub async fn load(
        bridge: impl Into<PathBuf>,
        provider: impl Into<String>,
        model: impl Into<String>,
        credential_store: impl Into<PathBuf>,
        reasoning: Option<ReasoningLevel>,
        max_output_tokens: NonZeroU32,
    ) -> Result<Self, ModelBridgeError> {
        Self::load_with_spec(
            bridge,
            provider,
            model,
            credential_store,
            None,
            reasoning,
            max_output_tokens,
        )
        .await
    }

    pub(crate) async fn load_with_spec(
        bridge: impl Into<PathBuf>,
        provider: impl Into<String>,
        model: impl Into<String>,
        credential_store: impl Into<PathBuf>,
        model_spec: Option<String>,
        reasoning: Option<ReasoningLevel>,
        max_output_tokens: NonZeroU32,
    ) -> Result<Self, ModelBridgeError> {
        let config = ModelBridgeConfig::new(
            bridge,
            provider,
            model,
            credential_store,
            model_spec,
            reasoning,
        )?;
        let description = Box::pin(describe_bridge(&config))
            .await
            .map_err(ModelBridgeError::ModelResolution)?;
        Self::from_description(config, description, max_output_tokens)
    }

    pub(crate) fn from_description(
        mut config: ModelBridgeConfig,
        description: BridgeDescription,
        max_output_tokens: NonZeroU32,
    ) -> Result<Self, ModelBridgeError> {
        let context_window_tokens = NonZeroU64::new(description.context_window_tokens)
            .ok_or(ModelBridgeError::ZeroContextWindow)?;
        let provider_output_limit = NonZeroU64::new(description.max_output_tokens)
            .ok_or(ModelBridgeError::ZeroProviderOutputLimit)?;
        let max_output_tokens = NonZeroU32::try_from(provider_output_limit)
            .map_or(max_output_tokens, |provider_output_limit| {
                max_output_tokens.min(provider_output_limit)
            });
        serde_json::from_str::<serde_json::Value>(&description.model_spec)
            .ok()
            .filter(serde_json::Value::is_object)
            .ok_or(ModelBridgeError::InvalidModelSpec)?;
        if description.model_binding_id.len() != 64
            || !description
                .model_binding_id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            || description.model_binding_id != sha256_hex(description.model_spec.as_bytes())
        {
            return Err(ModelBridgeError::InvalidModelBindingId);
        }
        config.model_spec = Some(description.model_spec);
        config.reasoning = Some(description.reasoning_level);
        Ok(Self {
            config,
            binding_id: description.model_binding_id,
            context_window_tokens,
            max_output_tokens,
            reasoning: description.reasoning_level,
        })
    }

    #[must_use]
    pub const fn context_window_tokens(&self) -> NonZeroU64 {
        self.context_window_tokens
    }

    #[must_use]
    pub const fn max_output_tokens(&self) -> NonZeroU32 {
        self.max_output_tokens
    }

    #[must_use]
    pub(crate) const fn with_max_output_tokens(mut self, max_output_tokens: NonZeroU32) -> Self {
        self.max_output_tokens = max_output_tokens;
        self
    }

    #[must_use]
    pub fn binding_id(&self) -> &str {
        &self.binding_id
    }

    #[must_use]
    pub const fn reasoning(&self) -> ReasoningLevel {
        self.reasoning
    }

    pub(crate) const fn bridge_config(&self) -> &ModelBridgeConfig {
        &self.config
    }
}

impl ModelBridgeConfig {
    pub(crate) fn new(
        bridge: impl Into<PathBuf>,
        provider: impl Into<String>,
        model: impl Into<String>,
        credential_store: impl Into<PathBuf>,
        model_spec: Option<String>,
        reasoning: Option<ReasoningLevel>,
    ) -> Result<Self, ModelBridgeError> {
        let mut config = Self::for_provider(bridge, provider, credential_store)?;
        let model = model.into();
        if model.is_empty() {
            return Err(ModelBridgeError::EmptyModel);
        }
        config.model = Some(model);
        if let Some(model_spec) = model_spec {
            serde_json::from_str::<serde_json::Value>(&model_spec)
                .ok()
                .filter(serde_json::Value::is_object)
                .ok_or(ModelBridgeError::InvalidModelSpec)?;
            config.model_spec = Some(model_spec);
        }
        config.reasoning = reasoning;
        Ok(config)
    }

    pub(crate) fn for_provider(
        bridge: impl Into<PathBuf>,
        provider: impl Into<String>,
        credential_store: impl Into<PathBuf>,
    ) -> Result<Self, ModelBridgeError> {
        let bridge = std::fs::canonicalize(bridge.into()).map_err(ModelBridgeError::Bridge)?;
        if !bridge.is_file() {
            return Err(ModelBridgeError::BridgeNotFile(bridge));
        }
        let credential_store = std::fs::canonicalize(credential_store.into())
            .map_err(ModelBridgeError::CredentialStore)?;
        if !credential_store.is_file() {
            return Err(ModelBridgeError::CredentialStoreNotFile(credential_store));
        }
        let provider = provider.into();
        if crate::ModelProvider::from_id(&provider).is_none() {
            return Err(ModelBridgeError::UnsupportedProvider(provider));
        }
        Ok(Self {
            bridge,
            provider,
            model: None,
            credential_store,
            model_spec: None,
            reasoning: None,
            session_id: None,
            worker: None,
        })
    }

    pub(crate) fn with_worker(mut self, worker: Option<Arc<ModelWorker>>) -> Self {
        self.worker = worker;
        self
    }

    pub(crate) fn bridge(&self) -> &Path {
        &self.bridge
    }

    pub(crate) fn provider(&self) -> &str {
        &self.provider
    }

    pub(crate) fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    pub(crate) fn credential_store(&self) -> &Path {
        &self.credential_store
    }

    pub(crate) fn model_spec(&self) -> Option<&str> {
        self.model_spec.as_deref()
    }

    pub(crate) const fn reasoning(&self) -> Option<ReasoningLevel> {
        self.reasoning
    }

    pub(crate) const fn session_id(&self) -> Option<renoa_kernel::SessionId> {
        self.session_id
    }

    pub(crate) fn worker(&self) -> Option<&Arc<ModelWorker>> {
        self.worker.as_ref()
    }

    pub(crate) fn command(
        &self,
        action: BridgeAction,
        max_output_tokens: Option<NonZeroU32>,
    ) -> Command {
        let mut command = Command::new("node");
        command
            .arg("--dns-result-order=ipv4first")
            .arg(&self.bridge)
            .env("RENOA_MODEL_ACTION", action.as_str())
            .env("RENOA_MODEL_PROVIDER", &self.provider)
            .env("RENOA_MODEL_AUTH_STORE", &self.credential_store)
            .env_remove("RENOA_MODEL_SESSION_ID")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if let Some(model) = &self.model {
            command.env("RENOA_MODEL", model);
        }
        if action == BridgeAction::Stream
            && let Some(session_id) = self.session_id
        {
            command.env("RENOA_MODEL_SESSION_ID", session_id.to_string());
        }
        if let Some(limit) = max_output_tokens {
            command.env("RENOA_MODEL_MAX_OUTPUT_TOKENS", limit.get().to_string());
        }
        if let Some(model_spec) = &self.model_spec {
            command.env("RENOA_MODEL_SPEC", model_spec);
        }
        if let Some(reasoning) = self.reasoning {
            command.env("RENOA_MODEL_REASONING", reasoning.as_str());
        }
        configure_process_group(&mut command);
        command
    }
}

impl Model for BridgeModel {
    fn stream(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> ModelEventStream<'_> {
        crate::model_stream::stream_model(
            self.config.clone(),
            self.max_output_tokens,
            &request,
            cancellation,
        )
    }
}

impl renoa_agent_loop::ContextSizer for BridgeModel {
    fn estimate_input_tokens(&self, request: &ModelRequest) -> u64 {
        crate::model_context::estimate_input_tokens(request)
    }
}
