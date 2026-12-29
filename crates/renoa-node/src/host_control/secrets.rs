//! Owner routes for Network Secrets metadata and write-only secret creation.

use renoa_local::{CreateNetworkSecret, LocalHost, NetworkSecretError};
use serde_json::json;
use uuid::Uuid;

use super::reply::{BAD_REQUEST, CONFLICT, Reply, UNAVAILABLE, UNPROCESSABLE, decode, log};

pub(super) const BODY_LIMIT: usize = 64 * 1024;
const CREATE_HINT: &str = "Send a valid Network Secret creation request as JSON.";

pub(super) async fn list(host: &LocalHost) -> Reply {
    match host.list_network_secrets().await {
        Ok(secrets) => Reply::json(&json!({ "secrets": secrets })),
        Err(error) => failure(&error),
    }
}

pub(super) async fn create(host: &LocalHost, body: Option<&str>) -> Reply {
    let request: CreateNetworkSecret = match decode(body, BODY_LIMIT, CREATE_HINT) {
        Ok(request) => request,
        Err(reply) => return reply,
    };
    match host.create_network_secret(request).await {
        Ok(meta) => Reply::json(&meta),
        Err(error) => failure(&error),
    }
}

pub(super) async fn delete(host: &LocalHost, id: &str) -> Reply {
    let Ok(id) = Uuid::parse_str(id) else {
        return Reply::failure(
            BAD_REQUEST,
            "invalid_request",
            "A Network Secret id is a UUID.",
        );
    };
    match host.delete_network_secret(id).await {
        Ok(deleted) => Reply::json(&json!({ "id": id.to_string(), "deleted": deleted })),
        Err(error) => failure(&error),
    }
}

fn failure(error: &NetworkSecretError) -> Reply {
    match error {
        NetworkSecretError::Validation(message) => {
            Reply::failure(UNPROCESSABLE, "invalid_secret", message)
        }
        NetworkSecretError::Conflict { code, message } => Reply::failure(CONFLICT, code, message),
        _ => {
            log("secrets", &error.to_string());
            Reply::failure(
                UNAVAILABLE,
                "secrets_unavailable",
                "Network secrets are temporarily unavailable. Retry in a moment.",
            )
        }
    }
}
