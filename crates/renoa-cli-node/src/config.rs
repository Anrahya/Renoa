//! Declarative JSON configuration for `renoa-cli-node`.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use renoa_protocol::{TargetCard, TargetRef};
use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::NodeError;

/// Validates that `endpoint` uses `wss://`, or `ws://` strictly on loopback.
///
/// # Errors
///
/// Returns [`NodeError::Configuration`] for malformed URLs, unsupported
/// schemes, or non-loopback plaintext `ws://` endpoints.
pub fn validate_endpoint(endpoint: &str) -> Result<(), NodeError> {
    let parsed = Url::parse(endpoint).map_err(|error| {
        NodeError::Configuration(format!(
            "invalid coordinator endpoint `{endpoint}`: {error}"
        ))
    })?;
    match parsed.scheme() {
        "wss" => Ok(()),
        "ws" => {
            let is_loopback = match parsed.host() {
                Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
                Some(Host::Ipv4(addr)) => addr.is_loopback(),
                Some(Host::Ipv6(addr)) => addr.is_loopback(),
                None => false,
            };
            if is_loopback {
                Ok(())
            } else {
                Err(NodeError::Configuration(format!(
                    "plaintext ws:// endpoint `{endpoint}` is allowed only for loopback; use wss:// for remote coordinators"
                )))
            }
        }
        scheme => Err(NodeError::Configuration(format!(
            "coordinator endpoint `{endpoint}` must use wss:// (or loopback ws://), not `{scheme}://`"
        ))),
    }
}

/// Top-level JSON configuration file passed to `renoa-cli-node serve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeConfig {
    pub endpoint: String,
    pub targets: Vec<TargetConfig>,
}

/// One advertised CLI target backed by a pluggable [`HarnessKind`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetConfig {
    /// Opaque target identifier advertised on RCP, e.g. `cli:claude-analyst`.
    pub id: String,
    /// Display name shown in Renoa Desktop & Android sidebars.
    pub name: String,
    /// Optional single-line description shown on the target card.
    #[serde(default)]
    pub purpose: Option<String>,
    /// Which CLI backend adapter to run.
    pub harness: HarnessKind,
    /// Path or executable name of the CLI binary (defaults per harness).
    #[serde(default)]
    pub binary: Option<PathBuf>,
    /// Working directory where the CLI process executes.
    pub workspace: PathBuf,
    /// Optional model override forwarded to the CLI (`--model`).
    #[serde(default)]
    pub model: Option<String>,
    /// Auto-approve tool permissions in headless mode (`--dangerously-skip-permissions`).
    #[serde(default)]
    pub turbo: bool,
    /// Additional literal CLI flags appended before the prompt.
    #[serde(default)]
    pub extra_args: Vec<String>,
}

/// Pluggable CLI harness backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessKind {
    ClaudeCode,
    Agy,
}

impl HarnessKind {
    #[must_use]
    pub const fn default_binary(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Agy => "agy",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Agy => "agy",
        }
    }
}

impl TargetConfig {
    /// Executable path to spawn for this target.
    #[must_use]
    pub fn executable(&self) -> &Path {
        self.binary
            .as_deref()
            .unwrap_or_else(|| Path::new(self.harness.default_binary()))
    }

    /// Advertised RCP [`TargetCard`] for this target.
    #[must_use]
    pub fn card(&self) -> TargetCard {
        TargetCard::new(TargetRef::new(self.id.clone()), &self.name)
            .with_purpose(self.purpose.as_deref())
    }
}

impl NodeConfig {
    /// Loads and validates a JSON configuration file from disk.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be read, parsed, or fails validation.
    pub fn load(path: &Path) -> Result<Self, NodeError> {
        let bytes = std::fs::read(path).map_err(|error| {
            NodeError::Configuration(format!("cannot read {}: {error}", path.display()))
        })?;
        let config: Self = serde_json::from_slice(&bytes).map_err(|error| {
            NodeError::Configuration(format!("invalid JSON in {}: {error}", path.display()))
        })?;
        config.validate()?;
        Ok(config)
    }

    /// Validates all fields before any irreversible side effect or network connect.
    ///
    /// # Errors
    ///
    /// Returns [`NodeError::Configuration`] on invalid endpoint, duplicate/invalid
    /// target IDs, missing workspace directories, or invalid target cards.
    pub fn validate(&self) -> Result<(), NodeError> {
        validate_endpoint(&self.endpoint)?;
        if self.targets.is_empty() {
            return Err(NodeError::Configuration(
                "at least one target must be configured".to_owned(),
            ));
        }
        let mut seen = HashSet::new();
        for target in &self.targets {
            if !TargetCard::label_is_valid(&target.id) {
                return Err(NodeError::Configuration(format!(
                    "target id `{}` is not a valid RCP target label",
                    target.id
                )));
            }
            if target.id.starts_with("agent:") {
                return Err(NodeError::Configuration(format!(
                    "target id `{}` must not use the reserved `agent:` Host prefix",
                    target.id
                )));
            }
            if !seen.insert(target.id.as_str()) {
                return Err(NodeError::Configuration(format!(
                    "duplicate target id `{}`",
                    target.id
                )));
            }
            if !TargetCard::label_is_valid(&target.name) {
                return Err(NodeError::Configuration(format!(
                    "target `{}` has an invalid display name",
                    target.id
                )));
            }
            if let Some(purpose) = &target.purpose
                && !TargetCard::purpose_is_valid(purpose)
            {
                return Err(NodeError::Configuration(format!(
                    "target `{}` has an invalid purpose summary",
                    target.id
                )));
            }
            if !target.workspace.is_dir() {
                return Err(NodeError::Configuration(format!(
                    "workspace `{}` for target `{}` does not exist or is not a directory",
                    target.workspace.display(),
                    target.id
                )));
            }
            if target.executable().as_os_str().is_empty() {
                return Err(NodeError::Configuration(format!(
                    "binary path for target `{}` must not be empty",
                    target.id
                )));
            }
        }
        Ok(())
    }
}
