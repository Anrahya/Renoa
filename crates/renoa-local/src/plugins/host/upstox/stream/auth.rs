//! WebSocket V3 authorization, redirect URL origin validation, and token
//! scrubbing for `renoa.upstox`.

use renoa_kernel::{CommandId, SessionId};
use tokio_util::sync::CancellationToken;
use url::{Host, Url};

use super::state::token_fingerprint;
use crate::{
    mcp::{McpAuthorizationResolver, McpConnectionAuth, McpCredentialHeader},
    plugins::host::upstox::{
        API_ORIGIN, CREDENTIAL_ID, PLUGIN_ID,
        client::{UpstoxClient, UpstoxHttpError},
    },
};

const AUTHORIZE_PATH: &str = "/v3/feed/market-data-feed/authorize";
const MIN_STANDALONE_QUERY_VALUE_LEN: usize = 6;

pub(super) enum AuthOutcome {
    Cancelled,
    AuthFailed {
        reason: String,
        token_hash: Option<[u8; 32]>,
    },
    Retryable(String),
}

pub(super) async fn authorize_ws(
    client: &UpstoxClient,
    authorizations: &McpAuthorizationResolver,
    cancel: &CancellationToken,
) -> Result<(String, String), AuthOutcome> {
    let cred = resolve_stream_credential(authorizations, client.api_origin(), cancel)
        .await
        .map_err(|err| match err {
            CredErr::Cancelled => AuthOutcome::Cancelled,
            CredErr::Unavailable(reason) => AuthOutcome::AuthFailed {
                reason,
                token_hash: None,
            },
        })?;
    let token_hash = token_fingerprint(cred.secret());
    let body = client
        .get_json(AUTHORIZE_PATH, &[], Some(&cred), cancel)
        .await
        .map_err(|err| match err {
            UpstoxHttpError::Cancelled => AuthOutcome::Cancelled,
            UpstoxHttpError::Unauthorized { .. } => {
                let mut reason = format!(
                    "{err}. Run plugin_manage configure_plugin with plugin_id `renoa.upstox` and settings {{\"replace_token\": true}} to rotate the Analytics Token."
                );
                cred.redact_text(&mut reason);
                AuthOutcome::AuthFailed {
                    reason,
                    token_hash: Some(token_hash),
                }
            }
            other => {
                let mut reason = other.to_string();
                cred.redact_text(&mut reason);
                AuthOutcome::Retryable(reason)
            }
        })?;
    let uri = body
        .pointer("/data/authorized_redirect_uri")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            AuthOutcome::Retryable(
                "Upstox authorize response omitted authorized_redirect_uri".to_owned(),
            )
        })?;
    validate_and_scrub_ws_url(uri, client.api_origin()).map_err(AuthOutcome::Retryable)
}

enum CredErr {
    Cancelled,
    Unavailable(String),
}

async fn resolve_stream_credential(
    authorizations: &McpAuthorizationResolver,
    api_origin: &str,
    cancel: &CancellationToken,
) -> Result<McpCredentialHeader, CredErr> {
    if cancel.is_cancelled() {
        return Err(CredErr::Cancelled);
    }
    let auth = McpConnectionAuth::SecretServiceBearer {
        credential_id: CREDENTIAL_ID.to_owned(),
    };
    let op_id = format!("upstox:stream:{}:{}", SessionId::new(), CommandId::new());
    let header = authorizations
        .resolve(PLUGIN_ID, api_origin, &auth, &op_id, cancel.clone())
        .await
        .map_err(|err| {
            CredErr::Unavailable(format!(
                "Upstox Analytics Token (`{CREDENTIAL_ID}`) is unavailable: {err}"
            ))
        })?;
    header.ok_or_else(|| {
        CredErr::Unavailable(format!(
            "Upstox Analytics Token (`{CREDENTIAL_ID}`) is missing"
        ))
    })
}

/// Validates the authorized WebSocket redirect URI and returns `(raw_url, scrubbed_url)`
/// where `scrubbed_url` strips query parameters so one-time WS auth tokens are
/// never exposed in logs, status fields, or error messages.
pub(crate) fn validate_and_scrub_ws_url(
    raw: &str,
    api_origin: &str,
) -> Result<(String, String), String> {
    let parsed = Url::parse(raw).map_err(|_| "invalid WebSocket redirect URL".to_owned())?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("refused WebSocket redirect URL containing userinfo".to_owned());
    }
    if parsed.fragment().is_some() {
        return Err("refused WebSocket redirect URL containing fragment".to_owned());
    }
    let host_str = parsed
        .host_str()
        .ok_or_else(|| "WebSocket redirect URL has no host".to_owned())?;
    let is_prod = api_origin == API_ORIGIN;
    let allowed = if is_prod {
        let lower = host_str.to_ascii_lowercase();
        parsed.scheme() == "wss"
            && parsed.port().is_none_or(|port| port == 443)
            && !lower.starts_with('.')
            && !lower.contains("..")
            && (lower == "upstox.com" || lower.ends_with(".upstox.com"))
    } else {
        matches!(parsed.scheme(), "ws" | "wss")
            && match parsed.host() {
                Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
                Some(Host::Ipv4(ip)) => ip.is_loopback(),
                Some(Host::Ipv6(ip)) => ip.is_loopback(),
                None => false,
            }
    };
    if !allowed {
        return Err(format!(
            "refused WebSocket redirect to disallowed origin {}://{host_str}",
            parsed.scheme()
        ));
    }
    let scrubbed = format!("{}://{host_str}{}", parsed.scheme(), parsed.path());
    Ok((raw.to_owned(), scrubbed))
}

/// Scrubs the full redirect URL, raw query string, individual `key=value`
/// segments, decoded secret query values, and any fragment from error text.
pub(crate) fn scrub_url_from_error(message: &str, raw_url: &str, scrubbed_url: &str) -> String {
    let mut out = message.replace(raw_url, scrubbed_url);
    if let Ok(parsed) = Url::parse(raw_url) {
        if let Some(query) = parsed.query()
            && !query.is_empty()
        {
            out = out.replace(query, "[redacted]");
            for segment in query.split('&') {
                if !segment.is_empty() {
                    out = out.replace(segment, "[redacted]");
                }
            }
        }
        for (_, value) in parsed.query_pairs() {
            if value.len() >= MIN_STANDALONE_QUERY_VALUE_LEN {
                out = out.replace(value.as_ref(), "[redacted]");
            }
        }
        if let Some(fragment) = parsed.fragment()
            && !fragment.is_empty()
        {
            out = out.replace(fragment, "[redacted]");
        }
    }
    out
}
