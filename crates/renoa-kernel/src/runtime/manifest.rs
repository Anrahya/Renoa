use std::{collections::BTreeMap, sync::Arc};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{Checkpoint, EffectAdapter, LoopPlugin};
use crate::KernelError;

/// The frozen identity of all execution behavior required by an operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeManifest {
    pub loop_binding: String,
    pub loop_revision: String,
    pub checkpoint_schema_version: u32,
    pub effect_bindings: BTreeMap<String, String>,
    pub config_digest: String,
}

pub(crate) fn require_compatible_checkpoint(
    manifest: &RuntimeManifest,
    checkpoint: Option<&Checkpoint>,
) -> Result<(), KernelError> {
    let Some(checkpoint) = checkpoint else {
        return Ok(());
    };
    let expected = manifest.checkpoint_schema_version;
    let found = checkpoint.schema_version();
    if found == expected {
        Ok(())
    } else {
        Err(KernelError::CheckpointSchemaMismatch { expected, found })
    }
}

/// A concrete loop implementation with its host-managed compatibility identity.
pub struct LoopBinding {
    name: String,
    revision: String,
    plugin: Arc<dyn LoopPlugin>,
}

impl LoopBinding {
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        revision: impl Into<String>,
        plugin: Arc<dyn LoopPlugin>,
    ) -> Self {
        Self {
            name: name.into(),
            revision: revision.into(),
            plugin,
        }
    }
}

/// A concrete effect implementation with its host-managed compatibility identity.
pub struct EffectBinding {
    name: String,
    revision: String,
    adapter: Arc<dyn EffectAdapter>,
}

impl EffectBinding {
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        revision: impl Into<String>,
        adapter: Arc<dyn EffectAdapter>,
    ) -> Self {
        Self {
            name: name.into(),
            revision: revision.into(),
            adapter,
        }
    }
}

/// A fully resolved agent runtime offered by a host to the durable kernel.
pub struct Runtime {
    manifest: RuntimeManifest,
    pub(crate) plugin: Arc<dyn LoopPlugin>,
    pub(crate) effects: BTreeMap<String, EffectBinding>,
}

impl Runtime {
    /// Builds a runtime and its exact frozen manifest.
    ///
    /// # Errors
    ///
    /// Rejects empty or duplicate binding identities and empty configuration
    /// digests before any operation can freeze them.
    pub fn new(
        loop_binding: LoopBinding,
        checkpoint_schema_version: u32,
        config_digest: impl Into<String>,
        effects: Vec<EffectBinding>,
    ) -> Result<Self, RuntimeError> {
        require_text(&loop_binding.name, "loop binding")?;
        require_text(&loop_binding.revision, "loop revision")?;
        if checkpoint_schema_version == 0 {
            return Err(RuntimeError::ZeroCheckpointSchema);
        }
        let config_digest = config_digest.into();
        require_text(&config_digest, "configuration digest")?;
        let mut effect_bindings = BTreeMap::new();
        let mut resolved_effects = BTreeMap::new();
        for effect in effects {
            require_text(&effect.name, "effect binding")?;
            require_text(&effect.revision, "effect revision")?;
            if effect_bindings
                .insert(effect.name.clone(), effect.revision.clone())
                .is_some()
            {
                return Err(RuntimeError::DuplicateEffectBinding(effect.name));
            }
            resolved_effects.insert(effect.name.clone(), effect);
        }
        Ok(Self {
            manifest: RuntimeManifest {
                loop_binding: loop_binding.name,
                loop_revision: loop_binding.revision,
                checkpoint_schema_version,
                effect_bindings,
                config_digest,
            },
            plugin: loop_binding.plugin,
            effects: resolved_effects,
        })
    }

    #[must_use]
    pub const fn manifest(&self) -> &RuntimeManifest {
        &self.manifest
    }

    pub(crate) fn resolve_effect(
        &self,
        name: &str,
        revision: &str,
    ) -> Option<Arc<dyn EffectAdapter>> {
        self.effects
            .get(name)
            .filter(|binding| binding.revision == revision)
            .map(|binding| Arc::clone(&binding.adapter))
    }
}

fn require_text(value: &str, field: &'static str) -> Result<(), RuntimeError> {
    if value.is_empty() {
        Err(RuntimeError::EmptyIdentity(field))
    } else {
        Ok(())
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum RuntimeError {
    #[error("{0} cannot be empty")]
    EmptyIdentity(&'static str),
    #[error("checkpoint schema version must be non-zero")]
    ZeroCheckpointSchema,
    #[error("effect binding `{0}` is configured more than once")]
    DuplicateEffectBinding(String),
}
