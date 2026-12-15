//! Strictly `GET`-only HTTP client for Upstox REST APIs.
//!
//! Redirects are disabled so the Bearer authorization header can never be
//! forwarded to a different origin, responses are size-bounded, and resolved
//! token values are redacted from errors and returned JSON (including object
//! keys) *before* any truncation or return.

use std::time::Duration;

use futures_util::StreamExt as _;
use reqwest::{
    Client, StatusCode,
    header::{ACCEPT, HeaderName, HeaderValue},
    redirect::Policy,
};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::mcp::McpCredentialHeader;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_JSON_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
const MAX_ERROR_SNIPPET_CHARS: usize = 320;
const USER_AGENT: &str = "renoa-upstox/0.1";

#[derive(Debug, thiserror::Error)]
pub(crate) enum UpstoxHttpError {
    #[error("request cancelled")]
    Cancelled,
    #[error("invalid Upstox endpoint URL: {0}")]
    InvalidUrl(String),
    #[error("Upstox authentication failed ({status}): {detail}")]
    Unauthorized { status: u16, detail: String },
    #[error("Upstox rate limit exceeded ({status}): {detail}")]
    RateLimited { status: u16, detail: String },
    #[error("Upstox API returned HTTP {status}: {detail}")]
    Http { status: u16, detail: String },
    #[error("Upstox request failed: {0}")]
    Transport(String),
    #[error("Upstox response exceeded {limit} bytes")]
    ResponseTooLarge { limit: usize },
    #[error("Upstox response was not valid JSON: {0}")]
    InvalidJson(String),
}

#[derive(Clone)]
pub(crate) struct UpstoxClient {
    http: Client,
    api_origin: String,
    assets_origin: String,
}

impl UpstoxClient {
    pub(crate) fn new(api_origin: String, assets_origin: String) -> Result<Self, UpstoxHttpError> {
        let http = Client::builder()
            .redirect(Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .user_agent(USER_AGENT)
            .build()
            .map_err(|error| UpstoxHttpError::Transport(error.to_string()))?;
        Ok(Self {
            http,
            api_origin,
            assets_origin,
        })
    }

    pub(crate) fn api_origin(&self) -> &str {
        &self.api_origin
    }

    /// Executes one strictly `GET` request against `self.api_origin`.
    pub(crate) async fn get_json(
        &self,
        path: &str,
        query: &[(&str, String)],
        credential: Option<&McpCredentialHeader>,
        cancellation: &CancellationToken,
    ) -> Result<Value, UpstoxHttpError> {
        if cancellation.is_cancelled() {
            return Err(UpstoxHttpError::Cancelled);
        }
        let url = build_origin_url(&self.api_origin, path, query)?;
        let mut request = self
            .http
            .get(url)
            .header(ACCEPT, HeaderValue::from_static("application/json"));
        if let Some(header) = credential {
            let name = HeaderName::from_bytes(header.name().as_bytes()).map_err(|_| {
                UpstoxHttpError::Unauthorized {
                    status: 401,
                    detail: "stored Upstox credential header name is invalid".to_owned(),
                }
            })?;
            let mut raw = format!("{}{}", header.prefix(), header.secret()).into_bytes();
            let value = HeaderValue::from_bytes(&raw);
            raw.fill(0);
            let mut value = value.map_err(|_| UpstoxHttpError::Unauthorized {
                status: 401,
                detail: "stored Upstox credential contains invalid HTTP header characters"
                    .to_owned(),
            })?;
            value.set_sensitive(true);
            request = request.header(name, value);
        }

        let response = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(UpstoxHttpError::Cancelled),
            sent = request.send() => sent.map_err(|error| redact_transport(&error, credential))?,
        };

        let status = response.status();
        if !status.is_success() {
            let bytes = read_error_snippet(response, cancellation).await?;
            let detail = extract_redacted_error_detail(&bytes, credential);
            return Err(match status {
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => UpstoxHttpError::Unauthorized {
                    status: status.as_u16(),
                    detail,
                },
                StatusCode::TOO_MANY_REQUESTS => UpstoxHttpError::RateLimited {
                    status: status.as_u16(),
                    detail,
                },
                _ => UpstoxHttpError::Http {
                    status: status.as_u16(),
                    detail,
                },
            });
        }
        let bytes =
            read_bounded(response, MAX_JSON_RESPONSE_BYTES, credential, cancellation).await?;

        let mut parsed: Value = serde_json::from_slice(&bytes).map_err(|error| {
            let mut msg = error.to_string();
            if let Some(header) = credential {
                header.redact_text(&mut msg);
            }
            UpstoxHttpError::InvalidJson(msg)
        })?;
        if let Some(header) = credential {
            redact_json_with_keys(header, &mut parsed);
        }
        Ok(parsed)
    }

    /// Downloads one public gzipped BOD instrument asset from `self.assets_origin`.
    pub(crate) async fn get_public_bytes(
        &self,
        path: &str,
        limit: usize,
        cancellation: &CancellationToken,
    ) -> Result<Vec<u8>, UpstoxHttpError> {
        if cancellation.is_cancelled() {
            return Err(UpstoxHttpError::Cancelled);
        }
        let url = build_origin_url(&self.assets_origin, path, &[])?;
        let response = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(UpstoxHttpError::Cancelled),
            sent = self.http.get(url).send() => {
                sent.map_err(|error| UpstoxHttpError::Transport(error.to_string()))?
            }
        };
        let status = response.status();
        if !status.is_success() {
            let bytes = read_error_snippet(response, cancellation).await?;
            return Err(UpstoxHttpError::Http {
                status: status.as_u16(),
                detail: extract_redacted_error_detail(&bytes, None),
            });
        }
        read_bounded(response, limit, None, cancellation).await
    }
}

fn redact_transport(
    error: &reqwest::Error,
    credential: Option<&McpCredentialHeader>,
) -> UpstoxHttpError {
    let mut msg = error.to_string();
    if let Some(header) = credential {
        header.redact_text(&mut msg);
    }
    UpstoxHttpError::Transport(msg)
}

fn redact_json_with_keys(header: &McpCredentialHeader, value: &mut Value) {
    let secret = header.secret();
    if secret.is_empty() {
        return;
    }
    match value {
        Value::String(text) => header.redact_text(text),
        Value::Array(items) => {
            for item in items {
                redact_json_with_keys(header, item);
            }
        }
        Value::Object(map) => {
            let has_secret_key = map.keys().any(|k| k.contains(secret));
            if has_secret_key {
                let old = std::mem::take(map);
                let mut rebuilt = Map::with_capacity(old.len());
                for (mut k, mut v) in old {
                    header.redact_text(&mut k);
                    redact_json_with_keys(header, &mut v);
                    rebuilt.insert(k, v);
                }
                *map = rebuilt;
            } else {
                for v in map.values_mut() {
                    redact_json_with_keys(header, v);
                }
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn build_origin_url(
    origin: &str,
    path: &str,
    query: &[(&str, String)],
) -> Result<Url, UpstoxHttpError> {
    let base =
        Url::parse(origin).map_err(|error| UpstoxHttpError::InvalidUrl(error.to_string()))?;
    if !path.starts_with('/') {
        return Err(UpstoxHttpError::InvalidUrl(
            "Upstox request path must start with `/`".to_owned(),
        ));
    }
    let mut url = base
        .join(path)
        .map_err(|error| UpstoxHttpError::InvalidUrl(error.to_string()))?;
    if url.origin() != base.origin() {
        return Err(UpstoxHttpError::InvalidUrl(
            "Upstox request path escaped configured origin".to_owned(),
        ));
    }
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in query {
            pairs.append_pair(key, value);
        }
    }
    Ok(url)
}

async fn read_bounded(
    response: reqwest::Response,
    limit: usize,
    credential: Option<&McpCredentialHeader>,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>, UpstoxHttpError> {
    if let Some(len) = response.content_length()
        && len > u64::try_from(limit).unwrap_or(u64::MAX)
    {
        return Err(UpstoxHttpError::ResponseTooLarge { limit });
    }
    let mut stream = response.bytes_stream();
    let mut out = Vec::new();
    while let Some(chunk) = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(UpstoxHttpError::Cancelled),
        next = stream.next() => next,
    } {
        let chunk = chunk.map_err(|error| redact_transport(&error, credential))?;
        if out.len().saturating_add(chunk.len()) > limit {
            return Err(UpstoxHttpError::ResponseTooLarge { limit });
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Reads up to [`MAX_ERROR_BODY_BYTES`] of a non-2xx error body without failing
/// on oversized bodies, while preserving [`UpstoxHttpError::Cancelled`].
async fn read_error_snippet(
    response: reqwest::Response,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>, UpstoxHttpError> {
    let mut stream = response.bytes_stream();
    let mut out = Vec::new();
    while out.len() < MAX_ERROR_BODY_BYTES {
        let next = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(UpstoxHttpError::Cancelled),
            next = stream.next() => next,
        };
        let Some(Ok(chunk)) = next else {
            break;
        };
        let remaining = MAX_ERROR_BODY_BYTES - out.len();
        out.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
    }
    Ok(out)
}

/// Redacts any secret occurrences on the full error text *before* truncating so
/// long JWT tokens (>320 chars) can never leak partial prefixes.
fn extract_redacted_error_detail(bytes: &[u8], credential: Option<&McpCredentialHeader>) -> String {
    let mut raw = if let Ok(value) = serde_json::from_slice::<Value>(bytes)
        && let Some(errors) = value.get("errors").and_then(Value::as_array)
    {
        let messages: Vec<String> = errors
            .iter()
            .filter_map(|item| {
                let msg = item.get("message").and_then(Value::as_str)?;
                let code = item.get("errorCode").and_then(Value::as_str);
                Some(match code {
                    Some(code) => format!("{code}: {msg}"),
                    None => msg.to_owned(),
                })
            })
            .collect();
        if messages.is_empty() {
            String::from_utf8_lossy(bytes).trim().to_owned()
        } else {
            messages.join("; ")
        }
    } else {
        String::from_utf8_lossy(bytes).trim().to_owned()
    };

    if let Some(header) = credential {
        header.redact_text(&mut raw);
    }
    if raw.is_empty() {
        "empty error response".to_owned()
    } else {
        truncate_chars(&raw, MAX_ERROR_SNIPPET_CHARS)
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}
