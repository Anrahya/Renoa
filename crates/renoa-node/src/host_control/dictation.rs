//! Short-lived Vertex AI `OAuth2` access tokens minted on the Host for client-side
//! live dictation (`gemini-3.5-transcribe-live`), keeping the GCP service account
//! key on the Host only.

use std::{
    collections::HashSet,
    fmt,
    fs::{self, File},
    io::Read as _,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose};
use renoa_local::{LocalHost, MAX_AGENT_PAGE};
use reqwest::{Url, redirect::Policy};
use ring::{
    digest::{SHA256, digest},
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::bridge::NodeError;

use super::reply::{NOT_FOUND, Reply, UNAVAILABLE, log};

const SERVICE_ACCOUNT_FILE: &str = "vertex-service-account.json";
const DEFAULT_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
const ALLOWED_TOKEN_HOST: &str = "oauth2.googleapis.com";
const VERTEX_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
const VERTEX_LOCATION: &str = "global";
const VERTEX_MODEL: &str = "gemini-3.5-transcribe-live";
const VERTEX_WS_URL: &str = "wss://aiplatform.googleapis.com/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent";
const TOKEN_LIFETIME_SECS: u64 = 3600;
const REFRESH_MARGIN_MS: u64 = 5 * 60 * 1000;
const TOKEN_HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CREDENTIAL_BYTES: u64 = 64 * 1024;
const MAX_TOKEN_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_VOCABULARY_TERMS: usize = 100;
const MAX_TERM_CHARS: usize = 64;
const BASE_VOCABULARY: &[&str] = &["Renoa", "Vertex", "OpenRouter", "MiniMax"];

pub(crate) struct DictationControl {
    credential_path: PathBuf,
    http: reqwest::Client,
    cache: Mutex<Option<CachedToken>>,
}

struct CachedToken {
    project_id: String,
    client_email: String,
    key_fingerprint: [u8; 32],
    access_token: String,
    expires_at_ms: u64,
}

impl fmt::Debug for CachedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedToken")
            .field("project_id", &self.project_id)
            .field("client_email", &self.client_email)
            .field("access_token", &"<redacted>")
            .field("expires_at_ms", &self.expires_at_ms)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct ServiceAccount {
    client_email: String,
    private_key: String,
    project_id: String,
    #[serde(default)]
    token_uri: Option<String>,
}

#[derive(Deserialize)]
struct TokenExchangeResponse {
    access_token: String,
    #[serde(default)]
    expires_in: Option<u64>,
}

#[derive(Serialize)]
struct DictationTokenReply {
    access_token: String,
    project_id: String,
    location: &'static str,
    model: &'static str,
    ws_url: &'static str,
    vocabulary: Vec<String>,
}

#[derive(Debug)]
enum TokenError {
    Missing,
    Config(String),
    Upstream(String),
}

impl fmt::Display for TokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("vertex service account is not configured"),
            Self::Config(message) | Self::Upstream(message) => f.write_str(message),
        }
    }
}

impl DictationControl {
    pub(crate) fn open(data_root: &Path) -> Result<Self, NodeError> {
        let http = reqwest::Client::builder()
            .timeout(TOKEN_HTTP_TIMEOUT)
            .redirect(Policy::none())
            .build()
            .map_err(|error| NodeError::Configuration(format!("dictation HTTP client: {error}")))?;
        Ok(Self {
            credential_path: data_root.join("credentials").join(SERVICE_ACCOUNT_FILE),
            http,
            cache: Mutex::new(None),
        })
    }

    async fn mint(&self) -> Result<(String, String), TokenError> {
        let account = load_service_account(&self.credential_path)?;
        let token_uri = account
            .token_uri
            .as_deref()
            .unwrap_or(DEFAULT_TOKEN_URI)
            .to_owned();
        validate_token_uri(&token_uri)?;
        let key_fingerprint = key_digest(&account.private_key);

        let mut guard = self.cache.lock().await;
        let now_ms = unix_now_ms()?;
        if let Some(cached) = guard.as_ref()
            && cached.project_id == account.project_id
            && cached.client_email == account.client_email
            && cached.key_fingerprint == key_fingerprint
            && now_ms.saturating_add(REFRESH_MARGIN_MS) < cached.expires_at_ms
        {
            return Ok((cached.project_id.clone(), cached.access_token.clone()));
        }

        let assertion = sign_service_account_jwt(&account, &token_uri, now_ms / 1000)?;
        let form = format!(
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={assertion}"
        );
        let mut response = self
            .http
            .post(&token_uri)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(form)
            .send()
            .await
            .map_err(|error| TokenError::Upstream(format!("token exchange failed: {error}")))?;
        let status = response.status();
        let body = read_bounded(&mut response, MAX_TOKEN_RESPONSE_BYTES).await?;
        if !status.is_success() {
            return Err(TokenError::Upstream(format!(
                "token endpoint returned HTTP {}",
                status.as_u16()
            )));
        }
        let parsed: TokenExchangeResponse = serde_json::from_slice(&body)
            .map_err(|error| TokenError::Upstream(format!("invalid token response: {error}")))?;
        if parsed.access_token.is_empty() {
            return Err(TokenError::Upstream(
                "token endpoint returned an empty access token".to_owned(),
            ));
        }
        let lifetime_secs = parsed
            .expires_in
            .unwrap_or(TOKEN_LIFETIME_SECS)
            .clamp(60, TOKEN_LIFETIME_SECS);
        let expires_at_ms = now_ms.saturating_add(lifetime_secs.saturating_mul(1000));

        *guard = Some(CachedToken {
            project_id: account.project_id.clone(),
            client_email: account.client_email,
            key_fingerprint,
            access_token: parsed.access_token.clone(),
            expires_at_ms,
        });
        Ok((account.project_id, parsed.access_token))
    }
}

async fn read_bounded(
    response: &mut reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, TokenError> {
    if response
        .content_length()
        .is_some_and(|len| len > limit as u64)
    {
        return Err(TokenError::Upstream(
            "token endpoint response exceeded size limit".to_owned(),
        ));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| TokenError::Upstream(format!("token response read failed: {error}")))?
    {
        if body.len().saturating_add(chunk.len()) > limit {
            return Err(TokenError::Upstream(
                "token endpoint response exceeded size limit".to_owned(),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

pub(super) async fn token(control: &DictationControl, host: &LocalHost) -> Reply {
    match control.mint().await {
        Ok((project_id, access_token)) => {
            let vocabulary = build_vocabulary(host).await;
            Reply::json(&DictationTokenReply {
                access_token,
                project_id,
                location: VERTEX_LOCATION,
                model: VERTEX_MODEL,
                ws_url: VERTEX_WS_URL,
                vocabulary,
            })
        }
        Err(TokenError::Missing) => Reply::failure(
            NOT_FOUND,
            "dictation_unconfigured",
            "Vertex dictation is not configured on this Host.",
        ),
        Err(error) => {
            log("dictation token", &error.to_string());
            Reply::failure(
                UNAVAILABLE,
                "dictation_unavailable",
                "Could not start dictation right now. Retry in a moment.",
            )
        }
    }
}

async fn build_vocabulary(host: &LocalHost) -> Vec<String> {
    let mut terms = Vec::new();
    let mut seen = HashSet::new();
    for term in BASE_VOCABULARY {
        push_term(&mut terms, &mut seen, term);
    }
    let mut cursor = None;
    while terms.len() < MAX_VOCABULARY_TERMS {
        let Ok(page) = host.list_agent_definitions(cursor, MAX_AGENT_PAGE).await else {
            break;
        };
        for agent in page.agents {
            push_term(&mut terms, &mut seen, &agent.name);
        }
        let Some(next) = page.next_cursor else {
            break;
        };
        cursor = Some(next);
    }
    terms
}

fn push_term(terms: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str) {
    if terms.len() >= MAX_VOCABULARY_TERMS {
        return;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_TERM_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return;
    }
    if seen.insert(trimmed.to_ascii_lowercase()) {
        terms.push(trimmed.to_owned());
    }
}

fn load_service_account(path: &Path) -> Result<ServiceAccount, TokenError> {
    let link_meta = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(TokenError::Missing);
        }
        Err(error) => {
            return Err(TokenError::Config(format!(
                "cannot stat {}: {error}",
                path.display()
            )));
        }
    };
    if !link_meta.file_type().is_file() {
        return Err(TokenError::Config(format!(
            "{} must be a regular file",
            path.display()
        )));
    }
    let file = File::open(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            TokenError::Missing
        } else {
            TokenError::Config(format!("cannot open {}: {error}", path.display()))
        }
    })?;
    let opened_meta = file
        .metadata()
        .map_err(|error| TokenError::Config(format!("cannot fstat {}: {error}", path.display())))?;
    if !opened_meta.file_type().is_file() {
        return Err(TokenError::Config(format!(
            "{} must be a regular file",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        if link_meta.dev() != opened_meta.dev() || link_meta.ino() != opened_meta.ino() {
            return Err(TokenError::Config(format!(
                "{} changed while opening",
                path.display()
            )));
        }
        let mode = opened_meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(TokenError::Config(format!(
                "{} has mode {mode:04o}; service account keys must be owner-only (0600)",
                path.display()
            )));
        }
    }
    if opened_meta.len() > MAX_CREDENTIAL_BYTES {
        return Err(TokenError::Config(format!(
            "{} exceeds maximum credential size",
            path.display()
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_CREDENTIAL_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| TokenError::Config(format!("cannot read {}: {error}", path.display())))?;
    if bytes.len() as u64 > MAX_CREDENTIAL_BYTES {
        return Err(TokenError::Config(format!(
            "{} exceeds maximum credential size",
            path.display()
        )));
    }
    let account: ServiceAccount = serde_json::from_slice(&bytes)
        .map_err(|error| TokenError::Config(format!("invalid service account JSON: {error}")))?;
    if account.client_email.trim().is_empty() || !is_valid_project_id(&account.project_id) {
        return Err(TokenError::Config(
            "service account JSON is missing a valid client_email or project_id".to_owned(),
        ));
    }
    Ok(account)
}

fn is_valid_project_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    (6..=30).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && (bytes[bytes.len() - 1].is_ascii_lowercase() || bytes[bytes.len() - 1].is_ascii_digit())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

fn validate_token_uri(uri: &str) -> Result<(), TokenError> {
    let parsed = Url::parse(uri)
        .map_err(|_| TokenError::Config("service account token_uri is not a valid URL".into()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(TokenError::Config(
            "service account token_uri must not contain credentials".to_owned(),
        ));
    }
    let host = parsed.host_str().unwrap_or_default();
    if parsed.scheme() == "https" && host.eq_ignore_ascii_case(ALLOWED_TOKEN_HOST) {
        return Ok(());
    }
    #[cfg(test)]
    if parsed.scheme() == "http" && matches!(host, "127.0.0.1" | "localhost") {
        return Ok(());
    }
    Err(TokenError::Config(format!(
        "service account token_uri must use https://{ALLOWED_TOKEN_HOST}"
    )))
}

fn key_digest(private_key: &str) -> [u8; 32] {
    let hash = digest(&SHA256, private_key.as_bytes());
    let mut out = [0_u8; 32];
    out.copy_from_slice(hash.as_ref());
    out
}

fn sign_service_account_jwt(
    account: &ServiceAccount,
    token_uri: &str,
    now_secs: u64,
) -> Result<String, TokenError> {
    let der = decode_pkcs8_pem(&account.private_key)?;
    let key = RsaKeyPair::from_pkcs8(&der)
        .map_err(|_| TokenError::Config("invalid RSA PKCS#8 private_key".to_owned()))?;
    let header = general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = serde_json::json!({
        "iss": account.client_email,
        "scope": VERTEX_SCOPE,
        "aud": token_uri,
        "iat": now_secs,
        "exp": now_secs.saturating_add(TOKEN_LIFETIME_SECS),
    });
    let claims_b64 = general_purpose::URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&claims)
            .map_err(|error| TokenError::Config(format!("cannot encode JWT claims: {error}")))?,
    );
    let signing_input = format!("{header}.{claims_b64}");
    let mut signature = vec![0_u8; key.public().modulus_len()];
    let rng = SystemRandom::new();
    key.sign(
        &RSA_PKCS1_SHA256,
        &rng,
        signing_input.as_bytes(),
        &mut signature,
    )
    .map_err(|_| TokenError::Config("failed to sign service account JWT".to_owned()))?;
    let sig_b64 = general_purpose::URL_SAFE_NO_PAD.encode(&signature);
    Ok(format!("{signing_input}.{sig_b64}"))
}

fn decode_pkcs8_pem(pem: &str) -> Result<Vec<u8>, TokenError> {
    let mut body = String::new();
    let mut inside = false;
    for line in pem.lines().map(str::trim) {
        if line == "-----BEGIN PRIVATE KEY-----" {
            inside = true;
            continue;
        }
        if line == "-----END PRIVATE KEY-----" {
            break;
        }
        if inside {
            body.push_str(line);
        }
    }
    if body.is_empty() {
        return Err(TokenError::Config(
            "service account private_key is missing a PKCS#8 PEM block".to_owned(),
        ));
    }
    general_purpose::STANDARD
        .decode(body)
        .map_err(|error| TokenError::Config(format!("invalid private_key base64: {error}")))
}

fn unix_now_ms() -> Result<u64, TokenError> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| TokenError::Config("system clock is before UNIX epoch".to_owned()))?;
    u64::try_from(elapsed.as_millis())
        .map_err(|_| TokenError::Config("system clock timestamp overflow".to_owned()))
}

#[cfg(test)]
#[path = "dictation_tests.rs"]
mod tests;
