//! Host facade for the owner's Network Secrets coordinator.

use uuid::Uuid;

use super::LocalHost;
use crate::network_secrets::{CreateNetworkSecret, NetworkSecretError, NetworkSecretMeta};

impl LocalHost {
    /// Lists configured Network Secrets' metadata only.
    ///
    /// # Errors
    ///
    /// Returns when the private vault cannot be read.
    pub async fn list_network_secrets(&self) -> Result<Vec<NetworkSecretMeta>, NetworkSecretError> {
        self.config.network_secrets.list().await
    }

    /// Creates one Network Secret idempotently by `operation_id`.
    ///
    /// # Errors
    ///
    /// Returns validation, conflict, storage, certificate, or proxy failures.
    pub async fn create_network_secret(
        &self,
        request: CreateNetworkSecret,
    ) -> Result<NetworkSecretMeta, NetworkSecretError> {
        self.config.network_secrets.create(request).await
    }

    /// Deletes one Network Secret by id; returns whether it existed.
    ///
    /// # Errors
    ///
    /// Returns storage failures before any mutation is visible.
    pub async fn delete_network_secret(&self, id: Uuid) -> Result<bool, NetworkSecretError> {
        self.config.network_secrets.delete(id).await
    }
}
