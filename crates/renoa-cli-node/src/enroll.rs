//! One-time RCP node enrollment matching `renoa-node enroll`.

use std::{
    fs::{self, OpenOptions},
    io::Write as _,
    os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _},
    path::Path,
};

use futures_util::{SinkExt as _, StreamExt as _};
use renoa_rcp_wire::{
    ClientMessage, DeviceCredentials, EnrollmentToken, JSON_WS_VERSION, ServerMessage,
};
use serde::Deserialize;
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

use crate::NodeError;

const MAX_ENROLLMENT_MESSAGE_BYTES: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnrollmentDocument {
    token: EnrollmentToken,
}

/// Claims a coordinator node enrollment token and writes the issued device
/// credentials to a new `0600` file at `output_path`.
///
/// # Errors
///
/// Fails if `output_path` already exists (including as a dangling symlink),
/// the enrollment file is unreadable or malformed, or the coordinator rejects
/// enrollment.
pub async fn enroll(
    endpoint: &str,
    enrollment_path: &Path,
    output_path: &Path,
) -> Result<(), NodeError> {
    if fs::symlink_metadata(output_path).is_ok() {
        return Err(NodeError::Configuration(format!(
            "credentials output `{}` already exists",
            output_path.display()
        )));
    }
    let bytes = read_private_file(enrollment_path)?;
    let doc: EnrollmentDocument = serde_json::from_slice(&bytes)?;
    let ws_config = WebSocketConfig::default()
        .max_message_size(Some(MAX_ENROLLMENT_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_ENROLLMENT_MESSAGE_BYTES));
    let (mut socket, _) = connect_async_with_config(endpoint, Some(ws_config), false)
        .await
        .map_err(|error| NodeError::Transport(error.to_string()))?;
    let request = serde_json::to_string(&ClientMessage::Enroll {
        version: JSON_WS_VERSION,
        token: doc.token,
    })?;
    socket
        .send(Message::Text(request.into()))
        .await
        .map_err(|error| NodeError::Transport(error.to_string()))?;

    let credentials = loop {
        match socket.next().await {
            Some(Ok(Message::Text(json))) => match serde_json::from_str::<ServerMessage>(&json)? {
                ServerMessage::Enrolled {
                    version,
                    credentials,
                } if version == JSON_WS_VERSION => break credentials,
                ServerMessage::Error { code, message, .. } => {
                    return Err(NodeError::Rejected { code, message });
                }
                other => {
                    return Err(NodeError::Protocol(format!(
                        "unexpected enrollment response: {other:?}"
                    )));
                }
            },
            Some(Ok(Message::Ping(payload))) => {
                socket
                    .send(Message::Pong(payload))
                    .await
                    .map_err(|error| NodeError::Transport(error.to_string()))?;
            }
            Some(Ok(Message::Pong(_))) => {}
            Some(Ok(Message::Close(_))) | None => {
                return Err(NodeError::Transport(
                    "coordinator closed connection during enrollment".to_owned(),
                ));
            }
            Some(Ok(Message::Binary(_) | Message::Frame(_))) => {
                return Err(NodeError::Protocol(
                    "unexpected non-text enrollment frame".to_owned(),
                ));
            }
            Some(Err(error)) => return Err(NodeError::Transport(error.to_string())),
        }
    };

    write_credentials(output_path, &credentials)?;
    let _ = socket.close(None).await;
    Ok(())
}

/// Reads previously enrolled credentials from an owner-only regular file (or a
/// systemd `LoadCredential` file inside `CREDENTIALS_DIRECTORY`).
///
/// # Errors
///
/// Fails if the file is a symlink, group/world-accessible, unreadable, or
/// malformed.
pub fn load_credentials(path: &Path) -> Result<DeviceCredentials, NodeError> {
    let bytes = read_private_file(path)?;
    serde_json::from_slice(&bytes).map_err(|error| {
        NodeError::Configuration(format!(
            "invalid device credentials in {}: {error}",
            path.display()
        ))
    })
}

fn read_private_file(path: &Path) -> Result<Vec<u8>, NodeError> {
    let meta = fs::symlink_metadata(path).map_err(|error| {
        NodeError::Configuration(format!("cannot stat {}: {error}", path.display()))
    })?;
    if !meta.file_type().is_file() {
        return Err(NodeError::Configuration(format!(
            "`{}` must be a regular file, not a symlink or directory",
            path.display()
        )));
    }
    let mode = meta.permissions().mode() & 0o777;
    #[allow(
        clippy::verbose_bit_mask,
        reason = "octal Unix permission masks are clearer than trailing_zeros"
    )]
    let allowed = if in_systemd_credentials_dir(path) {
        mode & 0o037 == 0
    } else {
        mode & 0o077 == 0
    };
    if !allowed {
        return Err(NodeError::Configuration(format!(
            "`{}` has mode {mode:04o}; secret files must be owner-only (0600)",
            path.display()
        )));
    }
    fs::read(path).map_err(|error| {
        NodeError::Configuration(format!("cannot read {}: {error}", path.display()))
    })
}

fn in_systemd_credentials_dir(path: &Path) -> bool {
    std::env::var_os("CREDENTIALS_DIRECTORY").is_some_and(|dir| path.starts_with(Path::new(&dir)))
}

fn write_credentials(path: &Path, credentials: &DeviceCredentials) -> Result<(), NodeError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut encoded = serde_json::to_vec(credentials)?;
    encoded.push(b'\n');
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    if let Err(error) = file.write_all(&encoded).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error.into());
    }
    Ok(())
}
