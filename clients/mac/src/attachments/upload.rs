//! Idempotent chunked Host uploader (`PUT /v1/host/uploads/{id}` and
//! `PUT /v1/host/uploads/{id}/parts/{index}`).

use std::fmt::Write as _;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use renoa_protocol::Attachment;
use renoa_rcp_wire::HostMethod;
use ring::digest::{SHA256, digest};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};

use super::{MAX_UPLOAD_BYTES, PendingAttachment, UPLOAD_PART_BYTES};
use crate::link::{
    Command,
    host::{Answer, HostCall},
};

#[derive(Debug, Deserialize)]
struct UploadStatus {
    size: u64,
    received: u64,
    complete: bool,
}

/// Validates and uploads every staged file in order, resuming from whatever
/// byte offset the Host reports already stored for each stable `upload_id`.
pub(crate) async fn upload_all(
    commands: &mpsc::UnboundedSender<Command>,
    files: &[PendingAttachment],
    mut on_progress: impl FnMut(usize, usize),
) -> Result<Vec<Attachment>, String> {
    // Validate every attachment metadata & size bound before the first Host call.
    let mut validated = Vec::with_capacity(files.len());
    for file in files {
        if file.bytes.is_empty() {
            return Err(format!("{} is empty.", file.name));
        }
        if file.bytes.len() > MAX_UPLOAD_BYTES {
            return Err(format!(
                "{} is larger than {} MB.",
                file.name,
                MAX_UPLOAD_BYTES / (1024 * 1024)
            ));
        }
        let attachment = Attachment::new(file.upload_id, file.name.clone(), file.mime_type.clone())
            .map_err(|reason| format!("{} cannot be sent: {reason}", file.name))?;
        validated.push(attachment);
    }

    let total_parts: usize = files
        .iter()
        .map(|file| file.bytes.len().div_ceil(UPLOAD_PART_BYTES).max(1))
        .sum();
    let mut done_parts = 0usize;
    on_progress(0, total_parts);

    for file in files {
        upload_one(
            commands,
            file,
            &mut done_parts,
            total_parts,
            &mut on_progress,
        )
        .await?;
    }
    Ok(validated)
}

async fn upload_one(
    commands: &mpsc::UnboundedSender<Command>,
    file: &PendingAttachment,
    done_parts: &mut usize,
    total_parts: usize,
    on_progress: &mut impl FnMut(usize, usize),
) -> Result<(), String> {
    let bytes = file.bytes.as_slice();
    let size = bytes.len() as u64;
    let file_parts = bytes.len().div_ceil(UPLOAD_PART_BYTES).max(1);
    let base_done = *done_parts;
    let start_body = serde_json::json!({
        "size": size,
        "sha256": sha256_hex(bytes),
    })
    .to_string();

    let mut status = call_upload(
        commands,
        format!("/v1/host/uploads/{}", file.upload_id),
        start_body,
        &file.name,
    )
    .await?;

    while !status.complete {
        if status.size != size
            || status.received >= status.size
            || status.received % (UPLOAD_PART_BYTES as u64) != 0
        {
            return Err(format!(
                "Host returned an unexpected upload offset for {}. Try sending again.",
                file.name
            ));
        }
        let offset = usize::try_from(status.received)
            .map_err(|_| format!("Upload offset overflow for {}.", file.name))?;
        let end = offset.saturating_add(UPLOAD_PART_BYTES).min(bytes.len());
        let part_index = offset / UPLOAD_PART_BYTES;
        let part_body = serde_json::json!({
            "data": STANDARD.encode(&bytes[offset..end]),
        })
        .to_string();

        status = call_upload(
            commands,
            format!("/v1/host/uploads/{}/parts/{part_index}", file.upload_id),
            part_body,
            &file.name,
        )
        .await?;

        if !status.complete && status.received <= offset as u64 {
            return Err(format!(
                "Host did not advance upload progress for {}. Try sending again.",
                file.name
            ));
        }

        let parts_for_file = if status.complete {
            file_parts
        } else {
            usize::try_from(status.received / (UPLOAD_PART_BYTES as u64))
                .unwrap_or(part_index + 1)
                .min(file_parts)
        };
        *done_parts = base_done + parts_for_file;
        on_progress(*done_parts, total_parts);
    }

    *done_parts = base_done + file_parts;
    on_progress(*done_parts, total_parts);
    Ok(())
}

async fn call_upload(
    commands: &mpsc::UnboundedSender<Command>,
    path: String,
    body: String,
    name: &str,
) -> Result<UploadStatus, String> {
    let (answered, rx) = oneshot::channel();
    commands
        .send(Command::Host(HostCall {
            method: HostMethod::Put,
            path,
            body: Some(body),
            answered,
        }))
        .map_err(|_| format!("Couldn't reach your Host to upload {name}."))?;
    match rx.await.unwrap_or(Answer::Lost).read::<UploadStatus>() {
        Answer::Said(status) => Ok(status),
        Answer::Missing => Err(format!(
            "Host didn't recognize the upload for {name}. Try again."
        )),
        Answer::Conflict => Err(format!(
            "Upload conflict for {name}. Remove and re-attach it."
        )),
        Answer::Later => Err(format!(
            "Host refused {name}. Check its size and try again."
        )),
        Answer::Lost => Err(format!(
            "Connection lost while uploading {name}. Try sending again."
        )),
    }
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = digest(&SHA256, bytes);
    let mut out = String::with_capacity(64);
    for byte in digest.as_ref() {
        let _ = write!(out, "{byte:02x}");
    }
    out
}
