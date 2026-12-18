use futures_util::future::try_join_all;

use super::{HostConfig, LocalHostError};
use crate::model_cache::DiscoveryMode;
use crate::selection::RuntimeSelection;
use crate::{ModelChoice, ModelProvider, ReasoningLevel};

/// Discovers the models one agent may use, reusing cached per-provider catalogs
/// while on-disk credentials and adapter files are unchanged.
///
/// The stored provider restriction, when present, narrows discovery to that
/// provider and fails closed when the Host does not enable it.
pub(crate) async fn discover_models_for(
    host: &HostConfig,
    restriction: Option<ModelProvider>,
) -> Result<Vec<ModelChoice>, LocalHostError> {
    discover_with_mode(host, restriction, DiscoveryMode::Cached).await
}

/// Forces a fresh parallel catalog discovery for one agent and updates the cache.
pub(crate) async fn refresh_models_for(
    host: &HostConfig,
    restriction: Option<ModelProvider>,
) -> Result<Vec<ModelChoice>, LocalHostError> {
    discover_with_mode(host, restriction, DiscoveryMode::Refresh).await
}

async fn discover_with_mode(
    host: &HostConfig,
    restriction: Option<ModelProvider>,
    mode: DiscoveryMode,
) -> Result<Vec<ModelChoice>, LocalHostError> {
    if let Some(provider) = restriction
        && !host.providers.contains(&provider)
    {
        return Err(LocalHostError::Configuration(format!(
            "this agent requires the {} provider, but it is not enabled",
            provider.name()
        )));
    }
    let providers: Vec<ModelProvider> = host
        .providers
        .iter()
        .copied()
        .filter(|provider| restriction.is_none_or(|required| required == *provider))
        .collect();
    let per_provider = try_join_all(providers.into_iter().map(|provider| {
        host.model_runtime
            .discover_provider(&host.bridge, provider, &host.credential_store, mode)
    }))
    .await?;
    let mut models = Vec::new();
    for discovered in per_provider {
        models.extend(discovered);
    }
    Ok(models)
}

pub(crate) fn initial_reasoning(
    model: &ModelChoice,
    configured_reasoning: Option<ReasoningLevel>,
) -> Result<ReasoningLevel, LocalHostError> {
    if let Some(reasoning) = configured_reasoning {
        if model.reasoning_levels().contains(&reasoning) {
            return Ok(reasoning);
        }
        return Err(LocalHostError::Configuration(format!(
            "configured {}/{} model does not support {} reasoning",
            model.provider(),
            model.id(),
            reasoning.as_str()
        )));
    }
    model.default_reasoning().ok_or_else(|| {
        LocalHostError::Configuration(format!(
            "configured {}/{} model has no supported reasoning level",
            model.provider(),
            model.id()
        ))
    })
}

fn selected_model<'a>(
    models: &'a [ModelChoice],
    provider: ModelProvider,
    id: &str,
) -> Option<&'a ModelChoice> {
    models
        .iter()
        .find(|model| model.provider() == provider && model.id() == id)
}

pub(crate) fn selected_model_by_selection_id<'a>(
    models: &'a [ModelChoice],
    selection_id: &str,
) -> Option<&'a ModelChoice> {
    models
        .iter()
        .find(|model| model.selection_id() == selection_id)
}

pub(crate) fn require_model<'a>(
    models: &'a [ModelChoice],
    provider: ModelProvider,
    id: &str,
    source: &str,
) -> Result<&'a ModelChoice, LocalHostError> {
    selected_model(models, provider, id).ok_or_else(|| {
        let name = provider.name();
        let reason = if models.iter().any(|model| model.provider() == provider) {
            format!("{name} does not list it")
        } else {
            format!("{name} offers no models; check that it is enabled and has a stored credential")
        };
        LocalHostError::Configuration(format!(
            "{source} {provider}/{id} model is not available: {reason}"
        ))
    })
}

pub(super) fn validate_selection<'a>(
    models: &'a [ModelChoice],
    selection: &RuntimeSelection,
) -> Result<&'a ModelChoice, LocalHostError> {
    let model = require_model(models, selection.provider, &selection.model, "saved")?;
    if !model.reasoning_levels().contains(&selection.reasoning) {
        return Err(LocalHostError::Configuration(format!(
            "saved {} model no longer supports {} reasoning",
            selection.model,
            selection.reasoning.as_str()
        )));
    }
    Ok(model)
}
