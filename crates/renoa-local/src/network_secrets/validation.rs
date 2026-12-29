//! Validation and normalization for Network Secrets.

use std::{fmt, net::IpAddr};

use serde::{Deserialize, Serialize};

use super::NetworkSecretError;

const MAX_NAME_CHARS: usize = 120;
const MAX_SECRET_BYTES: usize = 16_384;
const MAX_HOST_RULES: usize = 32;
const PLACEHOLDER_PREFIX: &str = "renoa_secret_";
const HEX: &[u8; 16] = b"0123456789abcdef";

const RESERVED_ENV_VARS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "PWD",
    "OLDPWD",
    "TMPDIR",
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "DYLD_INSERT_LIBRARIES",
    "DYLD_LIBRARY_PATH",
    "BASH_ENV",
    "ENV",
    "IFS",
    "CDPATH",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
    "GIT_SSH_COMMAND",
    "RUSTFLAGS",
    "CARGO_HOME",
];

const FORBIDDEN_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "proxy-authorization",
    "proxy-authenticate",
    "te",
    "trailer",
    "upgrade",
    "cookie",
];

/// A secret value whose `Debug` output never reveals its contents.
#[derive(Clone, PartialEq, Eq)]
pub struct RedactedSecret(String);

impl RedactedSecret {
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl From<String> for RedactedSecret {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Debug for RedactedSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

/// How a configured secret is injected into an allowed host's requests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NetworkSecretAuthFormat {
    Bearer,
    Header { header_name: String },
    Basic,
    Query { query_param: String },
}

/// A request to create one Network Secret.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateNetworkSecret {
    pub operation_id: uuid::Uuid,
    pub name: String,
    pub secret_value: String,
    pub allowed_hosts: Vec<String>,
    pub auth_format: NetworkSecretAuthFormat,
    pub placeholder_env_var: String,
}

impl fmt::Debug for CreateNetworkSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CreateNetworkSecret")
            .field("operation_id", &self.operation_id)
            .field("name", &self.name)
            .field("secret_value", &"[REDACTED]")
            .field("allowed_hosts", &self.allowed_hosts)
            .field("auth_format", &self.auth_format)
            .field("placeholder_env_var", &self.placeholder_env_var)
            .finish()
    }
}

pub(crate) struct ValidatedCreate {
    pub(crate) name: String,
    pub(crate) secret_value: RedactedSecret,
    pub(crate) allowed_hosts: Vec<String>,
    pub(crate) auth_format: NetworkSecretAuthFormat,
    pub(crate) placeholder_env_var: String,
}

impl PartialEq for ValidatedCreate {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.secret_value == other.secret_value
            && self.allowed_hosts == other.allowed_hosts
            && self.auth_format == other.auth_format
            && self.placeholder_env_var == other.placeholder_env_var
    }
}

pub(crate) fn validate_create(
    request: &CreateNetworkSecret,
) -> Result<ValidatedCreate, NetworkSecretError> {
    let name = request.name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(NetworkSecretError::Validation(
            "name must be trimmed, non-empty, at most 120 characters, and contain no control characters"
                .to_owned(),
        ));
    }
    if request.secret_value.is_empty()
        || request.secret_value.len() > MAX_SECRET_BYTES
        || request.secret_value.contains(['\r', '\n', '\0'])
    {
        return Err(NetworkSecretError::Validation(
            "secret_value must be non-empty, at most 16384 bytes, and contain no CR, LF, or NUL characters"
                .to_owned(),
        ));
    }
    if request.allowed_hosts.is_empty() || request.allowed_hosts.len() > MAX_HOST_RULES {
        return Err(NetworkSecretError::Validation(
            "allowed_hosts must contain between 1 and 32 host rules; empty is refused".to_owned(),
        ));
    }
    let mut allowed_hosts = Vec::with_capacity(request.allowed_hosts.len());
    for raw in &request.allowed_hosts {
        allowed_hosts.push(normalize_host_rule(raw)?);
    }
    let auth_format = validate_auth_format(&request.auth_format)?;
    validate_placeholder_env_var(&request.placeholder_env_var)?;
    Ok(ValidatedCreate {
        name: name.to_owned(),
        secret_value: RedactedSecret::new(request.secret_value.clone()),
        allowed_hosts,
        auth_format,
        placeholder_env_var: request.placeholder_env_var.clone(),
    })
}

fn validate_auth_format(
    format: &NetworkSecretAuthFormat,
) -> Result<NetworkSecretAuthFormat, NetworkSecretError> {
    match format {
        NetworkSecretAuthFormat::Bearer => Ok(NetworkSecretAuthFormat::Bearer),
        NetworkSecretAuthFormat::Basic => Ok(NetworkSecretAuthFormat::Basic),
        NetworkSecretAuthFormat::Header { header_name } => {
            let lower = header_name.to_ascii_lowercase();
            if !is_valid_header_name(&lower) || FORBIDDEN_HEADERS.contains(&lower.as_str()) {
                return Err(NetworkSecretError::Validation(
                    "auth_format.header_name must be a valid HTTP header name and not a forbidden framing, proxy, or cookie header"
                        .to_owned(),
                ));
            }
            Ok(NetworkSecretAuthFormat::Header { header_name: lower })
        }
        NetworkSecretAuthFormat::Query { query_param } => {
            if !is_valid_query_param(query_param) {
                return Err(NetworkSecretError::Validation(
                    "auth_format.query_param must be a non-empty ASCII query parameter name without &, =, #, ?, whitespace, or control characters"
                        .to_owned(),
                ));
            }
            Ok(NetworkSecretAuthFormat::Query {
                query_param: query_param.clone(),
            })
        }
    }
}

fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn is_valid_query_param(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'&' | b'=' | b'#' | b'?'))
}

pub(crate) fn validate_placeholder_env_var(name: &str) -> Result<(), NetworkSecretError> {
    let mut bytes = name.bytes();
    let valid_shape = bytes
        .next()
        .is_some_and(|first| first.is_ascii_uppercase() || first == b'_')
        && name.len() <= 128
        && name
            .bytes()
            .skip(1)
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_');
    if !valid_shape {
        return Err(NetworkSecretError::Validation(
            "placeholder_env_var must match ^[A-Z_][A-Z0-9_]{0,127}$".to_owned(),
        ));
    }
    if RESERVED_ENV_VARS.contains(&name) || name.starts_with("RENOA_") {
        return Err(NetworkSecretError::Validation(
            "placeholder_env_var is reserved for the Host, OS, or proxy configuration".to_owned(),
        ));
    }
    Ok(())
}

pub(crate) fn normalize_host_rule(raw: &str) -> Result<String, NetworkSecretError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(NetworkSecretError::Validation(
            "allowed_hosts entries must be non-empty".to_owned(),
        ));
    }
    if trimmed
        .bytes()
        .any(|byte| !byte.is_ascii_graphic() || byte == 0x7f)
    {
        return Err(NetworkSecretError::Validation(
            "allowed host contains whitespace, control, or non-ASCII characters".to_owned(),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Ok(ip) = lower.parse::<IpAddr>() {
        return Ok(ip.to_string());
    }
    if let Some(rest) = lower.strip_prefix("*.") {
        if rest.contains('*')
            || rest.parse::<IpAddr>().is_ok()
            || !is_valid_dns_hostname(rest)
            || rest.split('.').count() < 2
        {
            return Err(NetworkSecretError::Validation(
                "wildcard allowed host must be `*.<domain>` with at least two domain labels and no IP wildcards"
                    .to_owned(),
            ));
        }
        return Ok(format!("*.{rest}"));
    }
    if lower.contains('*') || !is_valid_dns_hostname(&lower) {
        return Err(NetworkSecretError::Validation(
            "allowed host must be an exact hostname, an exact IP literal, or a single-label wildcard `*.example.com`"
                .to_owned(),
        ));
    }
    Ok(lower)
}

pub(crate) fn is_valid_dns_hostname(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

/// Returns whether `host` matches one normalized allowed-host rule.
///
/// Matching is case-insensitive. A wildcard `*.example.com` matches only
/// hosts with one or more labels before `.example.com`; it never matches the
/// bare domain and never matches a look-alike suffix such as
/// `evilexample.com`.
#[must_use]
pub fn host_matches_rule(host: &str, rule: &str) -> bool {
    let Ok(rule) = normalize_host_rule(rule) else {
        return false;
    };
    let raw_host = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    let host = if let Ok(ip) = raw_host.parse::<IpAddr>() {
        ip.to_string()
    } else if is_valid_dns_hostname(&raw_host) {
        raw_host
    } else {
        return false;
    };
    if let Some(suffix) = rule.strip_prefix("*.") {
        let Some(prefix) = host.strip_suffix(&format!(".{suffix}")) else {
            return false;
        };
        return !prefix.is_empty()
            && prefix.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && label
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                    && !label.starts_with('-')
                    && !label.ends_with('-')
            });
    }
    if let Ok(rule_ip) = rule.parse::<IpAddr>() {
        return host
            .parse::<IpAddr>()
            .is_ok_and(|host_ip| host_ip == rule_ip);
    }
    host == rule
}

pub(crate) fn generate_placeholder_value() -> Result<String, NetworkSecretError> {
    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|error| {
        NetworkSecretError::Internal(format!("placeholder generation failed: {error}"))
    })?;
    let mut placeholder = String::with_capacity(PLACEHOLDER_PREFIX.len() + random.len() * 2);
    placeholder.push_str(PLACEHOLDER_PREFIX);
    for byte in random {
        placeholder.push(HEX[usize::from(byte >> 4)] as char);
        placeholder.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    Ok(placeholder)
}
