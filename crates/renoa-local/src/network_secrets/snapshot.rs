//! The immutable in-memory view of configured Network Secrets.

use uuid::Uuid;

use super::{
    NetworkSecretAuthFormat, NetworkSecretMeta,
    scrub::SecretScrubber,
    validation::{RedactedSecret, ValidatedCreate, host_matches_rule},
};

#[derive(Clone)]
pub(crate) struct SecretRecord {
    pub(crate) id: Uuid,
    pub(crate) operation_id: Uuid,
    pub(crate) name: String,
    pub(crate) secret_value: RedactedSecret,
    pub(crate) allowed_hosts: Vec<String>,
    pub(crate) auth_format: NetworkSecretAuthFormat,
    pub(crate) placeholder_env_var: String,
    pub(crate) placeholder_value: String,
    pub(crate) created_at_ms: i64,
    pub(crate) updated_at_ms: i64,
}

impl std::fmt::Debug for SecretRecord {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SecretRecord")
            .field("id", &self.id)
            .field("operation_id", &self.operation_id)
            .field("name", &self.name)
            .field("secret_value", &self.secret_value)
            .field("allowed_hosts", &self.allowed_hosts)
            .field("auth_format", &self.auth_format)
            .field("placeholder_env_var", &self.placeholder_env_var)
            .field("placeholder_value", &"[REDACTED]")
            .field("created_at_ms", &self.created_at_ms)
            .field("updated_at_ms", &self.updated_at_ms)
            .finish()
    }
}

impl SecretRecord {
    pub(crate) fn meta(&self) -> NetworkSecretMeta {
        NetworkSecretMeta {
            id: self.id,
            name: self.name.clone(),
            allowed_hosts: self.allowed_hosts.clone(),
            auth_format: self.auth_format.clone(),
            placeholder_env_var: self.placeholder_env_var.clone(),
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
        }
    }

    pub(crate) fn logical_matches(&self, candidate: &ValidatedCreate) -> bool {
        self.name == candidate.name
            && self.secret_value == candidate.secret_value
            && self.allowed_hosts == candidate.allowed_hosts
            && self.auth_format == candidate.auth_format
            && self.placeholder_env_var == candidate.placeholder_env_var
    }
}

#[derive(Clone, Default)]
pub(crate) struct SecretSnapshot {
    pub(crate) secrets: Vec<SecretRecord>,
}

impl SecretSnapshot {
    pub(crate) fn from_records(secrets: Vec<SecretRecord>) -> Self {
        Self { secrets }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.secrets.is_empty()
    }

    pub(crate) fn matches_host(&self, host: &str) -> bool {
        self.secrets.iter().any(|secret| {
            secret
                .allowed_hosts
                .iter()
                .any(|rule| host_matches_rule(host, rule))
        })
    }

    pub(crate) fn matching_secrets(&self, host: &str) -> Vec<&SecretRecord> {
        self.secrets
            .iter()
            .filter(|secret| {
                secret
                    .allowed_hosts
                    .iter()
                    .any(|rule| host_matches_rule(host, rule))
            })
            .collect()
    }

    pub(crate) fn scrubber(&self) -> SecretScrubber {
        SecretScrubber::new(
            self.secrets
                .iter()
                .map(|secret| secret.secret_value.expose()),
        )
    }
}
