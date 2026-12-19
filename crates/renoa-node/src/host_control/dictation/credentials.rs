//! GCP service-account credential loading, token-endpoint validation, and RS256 JWT signing.

use std::{
    fs::{self, File},
    io::Read as _,
    path::Path,
};

use aws_lc_rs::{
    digest::{SHA256, digest},
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use base64::{Engine as _, engine::general_purpose};
use reqwest::Url;
use serde::{Deserialize, Serialize};

use super::{TOKEN_LIFETIME_SECS, TokenError, VERTEX_SCOPE};

const ALLOWED_TOKEN_HOST: &str = "oauth2.googleapis.com";
const MAX_CREDENTIAL_BYTES: u64 = 64 * 1024;

#[derive(Deserialize)]
pub(super) struct ServiceAccount {
    pub(super) client_email: String,
    pub(super) private_key: String,
    pub(super) project_id: String,
    #[serde(default)]
    pub(super) token_uri: Option<String>,
}

#[derive(Serialize)]
struct JwtClaims<'a> {
    iss: &'a str,
    scope: &'static str,
    aud: &'a str,
    iat: u64,
    exp: u64,
}

pub(super) fn load_service_account(path: &Path) -> Result<ServiceAccount, TokenError> {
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

pub(super) fn validate_token_uri(uri: &str) -> Result<(), TokenError> {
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

pub(super) fn key_digest(private_key: &str) -> [u8; 32] {
    let hash = digest(&SHA256, private_key.as_bytes());
    let mut out = [0_u8; 32];
    out.copy_from_slice(hash.as_ref());
    out
}

pub(super) fn sign_service_account_jwt(
    account: &ServiceAccount,
    token_uri: &str,
    now_secs: u64,
) -> Result<String, TokenError> {
    let der = decode_pkcs8_pem(&account.private_key)?;
    let key = RsaKeyPair::from_pkcs8(&der)
        .map_err(|_| TokenError::Config("invalid RSA PKCS#8 private_key".to_owned()))?;
    let header = general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = JwtClaims {
        iss: &account.client_email,
        scope: VERTEX_SCOPE,
        aud: token_uri,
        iat: now_secs,
        exp: now_secs.saturating_add(TOKEN_LIFETIME_SECS),
    };
    let claims_b64 = general_purpose::URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&claims)
            .map_err(|error| TokenError::Config(format!("cannot encode JWT claims: {error}")))?,
    );
    let signing_input = format!("{header}.{claims_b64}");
    let mut signature = vec![0_u8; key.public_modulus_len()];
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
