//! Short-lived Vertex AI `OAuth2` access tokens minted on the Host for client-side
//! live dictation (`gemini-3.5-transcribe-live`), keeping the GCP service account
//! key on the Host only.

mod credentials;

use std::{
    collections::HashSet,
    fmt,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use renoa_local::{LocalHost, MAX_AGENT_PAGE};
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::bridge::NodeError;

use super::reply::{NOT_FOUND, Reply, UNAVAILABLE, log};
use credentials::{key_digest, load_service_account, sign_service_account_jwt, validate_token_uri};

const SERVICE_ACCOUNT_FILE: &str = "vertex-service-account.json";
const DEFAULT_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
const VERTEX_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
const VERTEX_LOCATION: &str = "global";
const VERTEX_MODEL: &str = "gemini-3.5-transcribe-live";
const VERTEX_WS_URL: &str = "wss://aiplatform.googleapis.com/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent";
const TOKEN_LIFETIME_SECS: u64 = 3600;
const REFRESH_MARGIN_MS: u64 = 5 * 60 * 1000;
const TOKEN_HTTP_TIMEOUT: Duration = Duration::from_secs(10);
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
struct TokenExchangeResponse {
    access_token: String,
    #[serde(default)]
    expires_in: Option<u64>,
}

struct MintedToken {
    project_id: String,
    access_token: String,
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

    async fn mint(&self) -> Result<MintedToken, TokenError> {
        let path = self.credential_path.clone();
        let account = tokio::task::spawn_blocking(move || load_service_account(&path))
            .await
            .map_err(|error| {
                TokenError::Config(format!("credential load task failed: {error}"))
            })??;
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
            return Ok(MintedToken {
                project_id: cached.project_id.clone(),
                access_token: cached.access_token.clone(),
            });
        }

        let project_id = account.project_id.clone();
        let client_email = account.client_email.clone();
        let uri_for_sign = token_uri.clone();
        let assertion = tokio::task::spawn_blocking(move || {
            sign_service_account_jwt(&account, &uri_for_sign, now_ms / 1000)
        })
        .await
        .map_err(|error| TokenError::Config(format!("JWT signing task failed: {error}")))??;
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
            project_id: project_id.clone(),
            client_email,
            key_fingerprint,
            access_token: parsed.access_token.clone(),
            expires_at_ms,
        });
        Ok(MintedToken {
            project_id,
            access_token: parsed.access_token,
        })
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
        Ok(MintedToken {
            project_id,
            access_token,
        }) => {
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
