//! Atomic session model and reasoning configuration updates.

use std::sync::Arc;
use tokio_util::sync::CancellationToken;

use crate::{
    LocalHostError, LocalWorkspace, ModelChoice, ReasoningLevel,
    host::{
        RuntimeRequest, initial_reasoning, refresh_models_for, require_model, resolve_runtime,
        selected_model_by_selection_id,
    },
    selection::{RuntimeSelection, append_selection},
    speaker::ToolAccess,
};

use super::{AgentSession, AgentSessionConfiguration, claim::Waited};

impl AgentSession {
    /// Refreshes this agent's provider catalog without changing the active selection.
    ///
    /// # Errors
    ///
    /// Rejects concurrent work and preserves the previous catalog if discovery or
    /// validation fails.
    pub async fn refresh_configuration(&self) -> Result<AgentSessionConfiguration, LocalHostError> {
        let _claim = self.host.claims.surface_uncancelled(self.id).await?;
        self.refresh_configuration_claimed().await
    }

    /// Refreshes this agent's provider catalog, returning `Ok(None)` if `cancellation`
    /// fires before the refresh finishes.
    ///
    /// # Errors
    ///
    /// Rejects concurrent work and preserves the previous catalog if discovery or
    /// validation fails.
    pub async fn refresh_configuration_with_cancellation(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<Option<AgentSessionConfiguration>, LocalHostError> {
        let Some(_claim) = self.claim_for_configuration(cancellation).await? else {
            return Ok(None);
        };
        if cancellation.is_cancelled() {
            return Ok(None);
        }
        let configuration = self.refresh_configuration_claimed().await?;
        if cancellation.is_cancelled() {
            return Ok(None);
        }
        Ok(Some(configuration))
    }

    /// Selects and durably records one supported reasoning level.
    ///
    /// # Errors
    ///
    /// Rejects unsupported or concurrent changes and preserves the prior selection on failure.
    pub async fn set_reasoning(&self, reasoning: ReasoningLevel) -> Result<(), LocalHostError> {
        let _claim = self.host.claims.surface_uncancelled(self.id).await?;
        let _ = self
            .set_reasoning_claimed(reasoning, &CancellationToken::new())
            .await?;
        Ok(())
    }

    /// Selects and durably records one supported reasoning level, returning `Ok(None)`
    /// without mutating session state if `cancellation` fires before persistence.
    ///
    /// # Errors
    ///
    /// Rejects unsupported or concurrent changes and preserves the prior selection on failure.
    pub async fn set_reasoning_with_cancellation(
        &self,
        reasoning: ReasoningLevel,
        cancellation: &CancellationToken,
    ) -> Result<Option<AgentSessionConfiguration>, LocalHostError> {
        let Some(_claim) = self.claim_for_configuration(cancellation).await? else {
            return Ok(None);
        };
        self.set_reasoning_claimed(reasoning, cancellation).await
    }

    /// Selects and durably records one discovered provider model.
    ///
    /// # Errors
    ///
    /// Rejects unknown or concurrent changes and preserves the prior selection on failure.
    pub async fn set_model(&self, model_id: &str) -> Result<(), LocalHostError> {
        let _claim = self.host.claims.surface_uncancelled(self.id).await?;
        let _ = self
            .set_model_and_reasoning_claimed(model_id, None, &CancellationToken::new())
            .await?;
        Ok(())
    }

    /// Atomically selects and durably records a discovered provider model and an
    /// optional reasoning level in one validation and persistence step.
    ///
    /// Returns `Ok(None)` without mutating session state if `cancellation` fires
    /// before persistence.
    ///
    /// # Errors
    ///
    /// Rejects unknown models, unsupported reasoning levels, runtime validation
    /// errors, or concurrent changes while leaving the prior selection untouched.
    pub async fn set_model_and_reasoning_with_cancellation(
        &self,
        model_id: &str,
        requested_reasoning: Option<ReasoningLevel>,
        cancellation: &CancellationToken,
    ) -> Result<Option<AgentSessionConfiguration>, LocalHostError> {
        let Some(_claim) = self.claim_for_configuration(cancellation).await? else {
            return Ok(None);
        };
        self.set_model_and_reasoning_claimed(model_id, requested_reasoning, cancellation)
            .await
    }

    async fn claim_for_configuration(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<Option<super::claim::Claim>, LocalHostError> {
        if cancellation.is_cancelled() {
            return Ok(None);
        }
        match self.host.claims.surface(self.id, cancellation).await {
            Ok(claim) => {
                if cancellation.is_cancelled() {
                    Ok(None)
                } else {
                    Ok(Some(claim))
                }
            }
            Err(Waited::Cancelled) => Ok(None),
            Err(Waited::TimedOut) => Err(LocalHostError::PassStillRunning),
        }
    }

    async fn refresh_configuration_claimed(
        &self,
    ) -> Result<AgentSessionConfiguration, LocalHostError> {
        let guard = self.begin_configuration()?;
        let (provider, model_id, reasoning) = {
            let state = self.state()?;
            (state.provider, state.model.clone(), state.reasoning)
        };
        let definition = self.definition().await?;
        let models = refresh_models_for(&self.host, definition.provider_restriction()).await?;
        let model = require_model(&models, provider, &model_id, "active")?;
        if !model.reasoning_levels().contains(&reasoning) {
            return Err(LocalHostError::Configuration(format!(
                "active {model_id} model no longer supports {} reasoning",
                reasoning.as_str()
            )));
        }
        let configuration = AgentSessionConfiguration {
            models: models.clone(),
            model: model.selection_id(),
            reasoning,
        };
        self.state()?.models = models;
        drop(guard);
        Ok(configuration)
    }

    async fn set_reasoning_claimed(
        &self,
        reasoning: ReasoningLevel,
        cancellation: &CancellationToken,
    ) -> Result<Option<AgentSessionConfiguration>, LocalHostError> {
        let guard = self.begin_configuration()?;
        let (model, current) = {
            let state = self.state()?;
            (
                require_model(&state.models, state.provider, &state.model, "active")?.clone(),
                state.reasoning,
            )
        };
        if current == reasoning {
            let configuration = self.configuration()?;
            drop(guard);
            return Ok(Some(configuration));
        }
        if !model.reasoning_levels().contains(&reasoning) {
            return Err(LocalHostError::InvalidRequest(format!(
                "{} does not support {} reasoning (available: {})",
                model.id(),
                reasoning.as_str(),
                format_reasoning_levels(&model)
            )));
        }
        self.validate_runtime(&model, reasoning).await?;
        if cancellation.is_cancelled() {
            return Ok(None);
        }
        self.persist_selection(&model, reasoning).await?;
        let configuration = {
            let mut state = self.state()?;
            state.reasoning = reasoning;
            AgentSessionConfiguration {
                models: state.models.clone(),
                model: model.selection_id(),
                reasoning,
            }
        };
        drop(guard);
        Ok(Some(configuration))
    }

    async fn set_model_and_reasoning_claimed(
        &self,
        model_id: &str,
        requested_reasoning: Option<ReasoningLevel>,
        cancellation: &CancellationToken,
    ) -> Result<Option<AgentSessionConfiguration>, LocalHostError> {
        let guard = self.begin_configuration()?;
        let (current_provider, current_model, current_reasoning, current_selection) = {
            let state = self.state()?;
            let current_selection =
                require_model(&state.models, state.provider, &state.model, "active")
                    .ok()
                    .map(ModelChoice::selection_id);
            (
                state.provider,
                state.model.clone(),
                state.reasoning,
                current_selection,
            )
        };
        if current_selection.as_deref() == Some(model_id)
            && requested_reasoning.is_none_or(|level| level == current_reasoning)
        {
            let configuration = self.configuration()?;
            drop(guard);
            return Ok(Some(configuration));
        }
        let definition = self.definition().await?;
        if cancellation.is_cancelled() {
            return Ok(None);
        }
        let models = refresh_models_for(&self.host, definition.provider_restriction()).await?;
        if cancellation.is_cancelled() {
            return Ok(None);
        }
        let model = resolve_requested_model(&models, model_id)?.clone();
        let reasoning = match requested_reasoning {
            Some(level) => {
                if !model.reasoning_levels().contains(&level) {
                    return Err(LocalHostError::InvalidRequest(format!(
                        "{} does not support {} reasoning (available: {})",
                        model.id(),
                        level.as_str(),
                        format_reasoning_levels(&model)
                    )));
                }
                level
            }
            None if model.reasoning_levels().contains(&current_reasoning) => current_reasoning,
            None => initial_reasoning(&model, None)?,
        };
        let unchanged = model.provider() == current_provider
            && model.id() == current_model
            && reasoning == current_reasoning;
        if !unchanged {
            self.validate_runtime(&model, reasoning).await?;
            if cancellation.is_cancelled() {
                return Ok(None);
            }
            self.persist_selection(&model, reasoning).await?;
        }
        let selection_id = model.selection_id();
        let configuration = {
            let mut state = self.state()?;
            state.models.clone_from(&models);
            state.provider = model.provider();
            model.id().clone_into(&mut state.model);
            state.reasoning = reasoning;
            AgentSessionConfiguration {
                models,
                model: selection_id,
                reasoning,
            }
        };
        drop(guard);
        Ok(Some(configuration))
    }

    async fn validate_runtime(
        &self,
        model: &ModelChoice,
        reasoning: ReasoningLevel,
    ) -> Result<(), LocalHostError> {
        let workspace = LocalWorkspace::open(&self.workspace)?
            .with_network_secrets(Arc::clone(&self.host.network_secrets));
        let definition = self.definition().await?;
        resolve_runtime(
            &self.host,
            RuntimeRequest {
                definition: &definition,
                session_id: renoa_kernel::SessionId::from_uuid(self.id),
                command_id: None,
                peer_command_id: None,
                direct_principal: None,
                model,
                reasoning,
                workspace: &workspace,
                events: None,
                tools: ToolAccess::Granted,
            },
        )
        .await?;
        Ok(())
    }

    async fn persist_selection(
        &self,
        model: &ModelChoice,
        reasoning: ReasoningLevel,
    ) -> Result<(), LocalHostError> {
        append_selection(
            self.selection_path.clone(),
            RuntimeSelection {
                provider: model.provider(),
                model: model.id().to_owned(),
                reasoning,
            },
        )
        .await
    }
}

fn resolve_requested_model<'a>(
    models: &'a [ModelChoice],
    model_id: &str,
) -> Result<&'a ModelChoice, LocalHostError> {
    if let Some(model) = selected_model_by_selection_id(models, model_id) {
        return Ok(model);
    }
    let mut matching = models.iter().filter(|model| model.id() == model_id);
    let model = matching.next().ok_or_else(|| {
        LocalHostError::InvalidRequest(format!(
            "model `{model_id}` is not available for this agent"
        ))
    })?;
    if matching.next().is_some() {
        return Err(LocalHostError::InvalidRequest(format!(
            "model id `{model_id}` exists under more than one provider; use its provider-qualified id"
        )));
    }
    Ok(model)
}

fn format_reasoning_levels(model: &ModelChoice) -> String {
    model
        .reasoning_levels()
        .iter()
        .map(|level| level.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}
