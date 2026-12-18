//! Process-local caching and persistent-worker coordination for model catalog
//! discovery and model description resolution.
//!
//! When the configured bridge is the compiled `model-provider-node` entrypoint
//! (`main.js` with a sibling `worker.js`), Renoa owns its exact on-disk
//! dependencies (`bridge`, `credential_store` including its SQLite header
//! change counter, and `openrouter-routing.json` for `OpenRouter`) and caches
//! per-provider catalogs (bounded TTL) and validated descriptions (bounded LRU)
//! alongside the persistent worker. Opaque custom or test bridges without a
//! sibling `worker.js` still discover providers in parallel, without caching
//! external state whose invalidation inputs Renoa does not own.

mod fingerprint;

use std::{
    collections::{HashMap, VecDeque},
    num::NonZeroU32,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use tokio_util::sync::CancellationToken;

#[cfg(test)]
use self::fingerprint::{
    BasicFileFingerprint, CredentialFingerprint, OPENROUTER_ROUTING_FILE, stat_credential_store,
};
use self::fingerprint::{
    CatalogFingerprint, DescribeFingerprint, capture_catalog_fingerprint,
    capture_describe_fingerprint, resolve_provider_config,
};
use crate::{
    ModelBridgeError, ModelChoice, ModelProvider, ReasoningLevel,
    model_bridge::{
        BridgeDescription, BridgeModel, ControlAction, ModelBridgeConfig, describe_bridge,
        run_bridge,
    },
    model_catalog::validate_catalog_response,
    model_worker::ModelWorker,
};

/// How long a cached provider catalog stays valid while on-disk files are unchanged.
const CATALOG_TTL: Duration = Duration::from_secs(60);
/// Upper bound on cached validated `BridgeDescription` entries per Host.
const MAX_DESCRIPTION_ENTRIES: usize = 128;

/// Whether catalog discovery may return a fresh cached entry or must re-query the adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiscoveryMode {
    Cached,
    Refresh,
}

/// Shared execution backend owned by one [`crate::host::HostConfig`].
pub(crate) struct ModelRuntime {
    backend: BridgeBackend,
}

enum BridgeBackend {
    ManagedWorker(Box<ManagedBackend>),
    OneShot,
}

struct ManagedBackend {
    worker: Arc<ModelWorker>,
    /// Serializes concurrent misses per provider so simultaneous opens share one
    /// fetch; map size is bounded by the finite [`ModelProvider`] enum.
    provider_locks: Mutex<HashMap<ModelProvider, Arc<tokio::sync::Mutex<()>>>>,
    /// Short-lived catalog cache keyed by the finite [`ModelProvider`] enum;
    /// never held across `.await`.
    catalogs: Mutex<HashMap<ModelProvider, CachedCatalog>>,
    /// Bounded LRU cache of validated `BridgeDescription`s; never held across `.await`.
    descriptions: Mutex<DescriptionCache>,
}

impl ModelRuntime {
    pub(crate) fn new(bridge: &Path) -> Self {
        Self::with_worker(ModelWorker::for_bridge(bridge))
    }

    pub(crate) fn with_worker(worker: Option<Arc<ModelWorker>>) -> Self {
        let backend = match worker {
            Some(worker) => BridgeBackend::ManagedWorker(Box::new(ManagedBackend {
                worker,
                provider_locks: Mutex::new(HashMap::new()),
                catalogs: Mutex::new(HashMap::new()),
                descriptions: Mutex::new(DescriptionCache::default()),
            })),
            None => BridgeBackend::OneShot,
        };
        Self { backend }
    }

    /// Discovers one provider's catalog, reusing a fresh cache entry when backed
    /// by the managed worker, `mode` is [`DiscoveryMode::Cached`], and on-disk
    /// fingerprints match.
    pub(crate) async fn discover_provider(
        &self,
        bridge: &Path,
        provider: ModelProvider,
        credential_store: &Path,
        mode: DiscoveryMode,
    ) -> Result<Vec<ModelChoice>, ModelBridgeError> {
        let BridgeBackend::ManagedWorker(managed) = &self.backend else {
            let (config, _) =
                resolve_provider_config(bridge, provider, credential_store, false).await?;
            let encoded = run_bridge(&config, ControlAction::Catalog, CancellationToken::new())
                .await
                .map_err(ModelBridgeError::ModelResolution)?;
            return validate_catalog_response(provider, &encoded);
        };
        let ManagedBackend {
            worker,
            provider_locks,
            catalogs,
            ..
        } = managed.as_ref();

        let (config, initial_fp) =
            resolve_provider_config(bridge, provider, credential_store, true).await?;
        let config = config.with_worker(Some(Arc::clone(worker)));
        if mode == DiscoveryMode::Cached
            && let Some(fp) = &initial_fp
            && let Some(hit) = cached_catalog(catalogs, provider, fp)
        {
            return Ok(hit);
        }

        let lock = provider_lock(provider_locks, provider);
        let _guard = lock.lock().await;

        let fingerprint =
            capture_catalog_fingerprint(config.bridge(), config.credential_store()).await;
        if mode == DiscoveryMode::Cached
            && let Some(fp) = &fingerprint
            && let Some(hit) = cached_catalog(catalogs, provider, fp)
        {
            return Ok(hit);
        }

        let encoded = run_bridge(&config, ControlAction::Catalog, CancellationToken::new())
            .await
            .map_err(ModelBridgeError::ModelResolution)?;
        let models = validate_catalog_response(provider, &encoded)?;

        // Re-capture after the fetch so a concurrent write during discovery is not
        // stamped with an older fingerprint.
        if let Some(after) =
            capture_catalog_fingerprint(config.bridge(), config.credential_store()).await
            && fingerprint.as_ref() == Some(&after)
        {
            let mut entries = catalogs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            entries.insert(
                provider,
                CachedCatalog {
                    fingerprint: after,
                    cached_at: Instant::now(),
                    models: models.clone(),
                },
            );
        }

        Ok(models)
    }

    /// Resolves and validates a [`BridgeModel`], reusing a cached validated
    /// [`BridgeDescription`] when backed by the managed worker and on-disk
    /// fingerprints match.
    pub(crate) async fn load_model(
        &self,
        config: ModelBridgeConfig,
        max_output_tokens: NonZeroU32,
    ) -> Result<BridgeModel, ModelBridgeError> {
        let BridgeBackend::ManagedWorker(managed) = &self.backend else {
            let description = Box::pin(describe_bridge(&config))
                .await
                .map_err(ModelBridgeError::ModelResolution)?;
            return BridgeModel::from_description(config, description, max_output_tokens);
        };
        let ManagedBackend {
            worker,
            descriptions,
            ..
        } = managed.as_ref();

        let config = config.with_worker(Some(Arc::clone(worker)));
        let key = DescriptionKey {
            provider: config.provider().to_owned(),
            model: config.model().map(str::to_owned),
            model_spec: config.model_spec().map(str::to_owned),
            reasoning: config.reasoning(),
        };
        let is_openrouter = config.provider() == ModelProvider::OpenRouter.as_str();
        let fingerprint =
            capture_describe_fingerprint(config.bridge(), config.credential_store(), is_openrouter)
                .await;

        if let Some(fp) = &fingerprint
            && let Some(cached) = cached_description(descriptions, &key, fp)
        {
            return BridgeModel::from_description(config, cached, max_output_tokens);
        }

        let description = Box::pin(describe_bridge(&config))
            .await
            .map_err(ModelBridgeError::ModelResolution)?;
        let cacheable = fingerprint.is_some().then(|| description.clone());
        let validated = BridgeModel::from_description(config, description, max_output_tokens)?;

        if let Some(to_cache) = cacheable
            && let Some(after) = capture_describe_fingerprint(
                validated.bridge_config().bridge(),
                validated.bridge_config().credential_store(),
                is_openrouter,
            )
            .await
            && fingerprint.as_ref() == Some(&after)
        {
            let mut cache = descriptions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.insert(key, after, to_cache);
        }

        Ok(validated)
    }
}

fn cached_catalog(
    catalogs: &Mutex<HashMap<ModelProvider, CachedCatalog>>,
    provider: ModelProvider,
    fingerprint: &CatalogFingerprint,
) -> Option<Vec<ModelChoice>> {
    let entries = catalogs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries.get(&provider)?;
    if entry.fingerprint == *fingerprint && entry.cached_at.elapsed() < CATALOG_TTL {
        Some(entry.models.clone())
    } else {
        None
    }
}

fn provider_lock(
    provider_locks: &Mutex<HashMap<ModelProvider, Arc<tokio::sync::Mutex<()>>>>,
    provider: ModelProvider,
) -> Arc<tokio::sync::Mutex<()>> {
    let mut locks = provider_locks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(locks.entry(provider).or_default())
}

fn cached_description(
    descriptions: &Mutex<DescriptionCache>,
    key: &DescriptionKey,
    fingerprint: &DescribeFingerprint,
) -> Option<BridgeDescription> {
    let mut cache = descriptions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.get(key, fingerprint)
}

struct CachedCatalog {
    fingerprint: CatalogFingerprint,
    cached_at: Instant,
    models: Vec<ModelChoice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct DescriptionKey {
    provider: String,
    model: Option<String>,
    model_spec: Option<String>,
    reasoning: Option<ReasoningLevel>,
}

#[derive(Default)]
struct DescriptionCache {
    entries: HashMap<DescriptionKey, (DescribeFingerprint, BridgeDescription)>,
    order: VecDeque<DescriptionKey>,
}

impl DescriptionCache {
    fn get(
        &mut self,
        key: &DescriptionKey,
        fingerprint: &DescribeFingerprint,
    ) -> Option<BridgeDescription> {
        let (stored_fp, description) = self.entries.get(key)?;
        if stored_fp != fingerprint {
            return None;
        }
        let cloned = description.clone();
        self.touch(key);
        Some(cloned)
    }

    fn insert(
        &mut self,
        key: DescriptionKey,
        fingerprint: DescribeFingerprint,
        description: BridgeDescription,
    ) {
        if self.entries.contains_key(&key) {
            self.touch(&key);
        } else {
            if self.entries.len() >= MAX_DESCRIPTION_ENTRIES
                && let Some(oldest) = self.order.pop_front()
            {
                self.entries.remove(&oldest);
            }
            self.order.push_back(key.clone());
        }
        self.entries.insert(key, (fingerprint, description));
    }

    fn touch(&mut self, key: &DescriptionKey) {
        if let Some(position) = self.order.iter().position(|existing| existing == key) {
            self.order.remove(position);
            self.order.push_back(key.clone());
        }
    }
}

#[cfg(test)]
mod tests;
