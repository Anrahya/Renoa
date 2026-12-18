//! File, folder, and clipboard image attachments staged for chat messages and
//! uploaded to the Host in 512 KiB parts (`/v1/host/uploads/{id}`).

mod folder;
pub(crate) mod upload;

use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read as _},
    path::{Path, PathBuf},
    sync::Arc,
};

#[cfg(test)]
use gpui_kit::{ClipboardEntry, ClipboardItem};
use gpui_kit::{Image, ImageFormat};
use renoa_protocol::Attachment;
use uuid::Uuid;

/// Host upload chunk size: every part except the last is 512 KiB.
pub(crate) const UPLOAD_PART_BYTES: usize = 512 * 1024;

/// Maximum bytes accepted per uploaded attachment (50 parts = 25 MiB).
pub(crate) const MAX_UPLOAD_BYTES: usize = 50 * UPLOAD_PART_BYTES;

/// Maximum attachments allowed on a single chat message.
pub(crate) const MAX_ATTACHMENTS: usize = Attachment::MAX_PER_COMMAND;

/// One local file (or packed folder archive) waiting in the composer.
///
/// Its `upload_id` is generated once on stage so retrying a failed send
/// resumes the same upload idempotently on the Host.
#[derive(Clone)]
pub(crate) struct PendingAttachment {
    pub(crate) upload_id: Uuid,
    pub(crate) name: String,
    pub(crate) mime_type: String,
    pub(crate) bytes: Arc<Vec<u8>>,
    pub(crate) preview: Option<Arc<Image>>,
    pub(crate) detail: Option<String>,
}

impl PendingAttachment {
    /// Builds a staged attachment from in-memory bytes, deriving a GPUI image
    /// preview when the media type is a renderable raster image.
    pub(crate) fn from_bytes(
        name: String,
        mime_type: String,
        bytes: Vec<u8>,
        detail: Option<String>,
    ) -> Self {
        let preview = image_format_for_mime(&mime_type)
            .map(|format| Arc::new(Image::from_bytes(format, bytes.clone())));
        Self {
            upload_id: Uuid::new_v4(),
            name,
            mime_type,
            bytes: Arc::new(bytes),
            preview,
            detail,
        }
    }

    pub(crate) fn size_bytes(&self) -> usize {
        self.bytes.len()
    }

    pub(crate) fn is_image(&self) -> bool {
        self.mime_type.starts_with("image/")
    }

    pub(crate) fn is_archive(&self) -> bool {
        self.mime_type == "application/x-tar" || self.name.ends_with(".tar")
    }

    /// Compact secondary caption shown inside a staged file pill.
    pub(crate) fn caption(&self) -> String {
        let size = format_bytes(self.size_bytes());
        match &self.detail {
            Some(detail) => format!("{detail} · {size}"),
            None => size,
        }
    }
}

/// Outcome of loading one or more files, folders, or clipboard items.
#[derive(Default)]
pub(crate) struct LoadReport {
    pub(crate) items: Vec<PendingAttachment>,
    pub(crate) notice: Option<String>,
}

/// Loads local files and folders into staged attachments, respecting `room`
/// remaining attachment slots and the Host's 25 MiB per-file limit.
pub(crate) fn load_paths(paths: &[PathBuf], room: usize) -> LoadReport {
    let mut report = LoadReport::default();
    let mut notices: Vec<String> = Vec::new();
    let mut left = room;

    for path in paths {
        if left == 0 {
            notices.push(format!("A message holds {MAX_ATTACHMENTS} files at most."));
            break;
        }
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(_) => {
                notices.push(format!("Couldn't open {}.", display_name(path)));
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            notices.push(format!("Skipped symlink {}.", display_name(path)));
            continue;
        }
        if meta.is_dir() {
            match folder::load_folder(path, left) {
                Ok(folder_report) => {
                    let added = folder_report.items.len();
                    left = left.saturating_sub(added);
                    report.items.extend(folder_report.items);
                    if let Some(note) = folder_report.notice {
                        notices.push(note);
                    }
                }
                Err(reason) => notices.push(reason),
            }
            continue;
        }
        if !meta.is_file() {
            notices.push(format!("{} isn't a regular file.", display_name(path)));
            continue;
        }
        match load_regular_file(path) {
            Ok(item) => {
                left -= 1;
                report.items.push(item);
            }
            Err(reason) => notices.push(reason),
        }
    }

    report.notice = summarize_notices(notices);
    report
}

/// Opens `path` read-only without following a final symlink component on Unix,
/// closing the symlink TOCTOU gap between metadata checks and file reads.
pub(super) fn open_no_follow(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

/// Converts clipboard image entries into staged attachments without cloning the
/// surrounding [`gpui_kit::ClipboardItem`].
pub(crate) fn load_clipboard_images<'a>(
    images: impl IntoIterator<Item = &'a Image>,
    room: usize,
) -> LoadReport {
    let mut report = LoadReport::default();
    let mut notices: Vec<String> = Vec::new();
    let mut left = room;

    for (idx, image) in images.into_iter().enumerate() {
        if left == 0 {
            notices.push(format!("A message holds {MAX_ATTACHMENTS} files at most."));
            break;
        }
        if image.bytes.is_empty() {
            notices.push("Pasted image is empty.".to_owned());
            continue;
        }
        if image.bytes.len() > MAX_UPLOAD_BYTES {
            notices.push(format!(
                "Pasted image is larger than {} MB.",
                MAX_UPLOAD_BYTES / (1024 * 1024)
            ));
            continue;
        }
        let (ext, mime_type) = clipboard_image_info(image.format);
        let name = if idx == 0 {
            format!("pasted-image.{ext}")
        } else {
            format!("pasted-image-{}.{ext}", idx + 1)
        };
        report.items.push(PendingAttachment {
            upload_id: Uuid::new_v4(),
            name,
            mime_type: mime_type.to_owned(),
            bytes: Arc::new(image.bytes.clone()),
            preview: Some(Arc::new(image.clone())),
            detail: None,
        });
        left -= 1;
    }

    report.notice = summarize_notices(notices);
    report
}

/// Inspects a clipboard paste payload for pasted images or copied file paths.
///
/// Returns `None` when the clipboard holds only plain text so the composer lets
/// normal text pasting proceed untouched.
#[cfg(test)]
pub(crate) fn load_clipboard_item(item: &ClipboardItem, room: usize) -> Option<LoadReport> {
    let mut external_paths: Vec<PathBuf> = Vec::new();
    let mut images: Vec<&Image> = Vec::new();

    for entry in item.entries() {
        match entry {
            ClipboardEntry::ExternalPaths(paths) => {
                external_paths.extend(paths.paths().iter().cloned());
            }
            ClipboardEntry::Image(image) => images.push(image),
            ClipboardEntry::String(_) => {}
        }
    }

    if external_paths.is_empty() && images.is_empty() {
        return None;
    }

    let mut report = if external_paths.is_empty() {
        LoadReport::default()
    } else {
        load_paths(&external_paths, room)
    };
    let mut notices: Vec<String> = report.notice.take().into_iter().collect();
    let left = room.saturating_sub(report.items.len());
    if !images.is_empty() {
        let img_report = load_clipboard_images(images, left);
        report.items.extend(img_report.items);
        if let Some(note) = img_report.notice {
            notices.push(note);
        }
    }

    report.notice = summarize_notices(notices);
    Some(report)
}

/// Reads one regular file bounded by [`MAX_UPLOAD_BYTES`].
pub(super) fn load_regular_file(path: &Path) -> Result<PendingAttachment, String> {
    let raw_name = display_name(path);
    let name = sendable_name(&raw_name);
    let file = open_no_follow(path).map_err(|err| format_open_error(&name, &err))?;
    let meta = file
        .metadata()
        .map_err(|_| format!("Couldn't read {name}."))?;
    if !meta.is_file() {
        return Err(format!("{name} isn't a regular file."));
    }
    if meta.len() == 0 {
        return Err(format!("{name} is empty."));
    }
    if meta.len() > MAX_UPLOAD_BYTES as u64 {
        return Err(format!(
            "{name} is larger than {} MB.",
            MAX_UPLOAD_BYTES / (1024 * 1024)
        ));
    }

    // Bounded read defends against files that grow between metadata() and read().
    let cap = usize::try_from(meta.len())
        .unwrap_or(0)
        .min(MAX_UPLOAD_BYTES);
    let mut bytes = Vec::with_capacity(cap);
    file.take(MAX_UPLOAD_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| format!("Couldn't read {name}."))?;
    if bytes.is_empty() {
        return Err(format!("{name} is empty."));
    }
    if bytes.len() > MAX_UPLOAD_BYTES {
        return Err(format!(
            "{name} is larger than {} MB.",
            MAX_UPLOAD_BYTES / (1024 * 1024)
        ));
    }

    let mime_type = detect_mime(&name, &bytes).to_owned();
    Ok(PendingAttachment::from_bytes(name, mime_type, bytes, None))
}

/// Sanitizes `raw` into a valid `Attachment` filename (1..=255 bytes, no control chars),
/// preserving its file extension when truncating overlong names.
pub(crate) fn sendable_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "file".to_owned();
    }
    if trimmed.len() <= Attachment::MAX_NAME_BYTES {
        return trimmed.to_owned();
    }
    let ext = trimmed
        .rsplit_once('.')
        .and_then(|(stem, ext)| {
            (!stem.is_empty() && !ext.is_empty() && ext.len() <= 16).then_some(ext)
        })
        .map(|ext| format!(".{ext}"))
        .unwrap_or_default();
    let stem = trimmed.strip_suffix(&ext).unwrap_or(trimmed);
    let budget = Attachment::MAX_NAME_BYTES.saturating_sub(ext.len());
    let mut end = stem.len().min(budget);
    while end > 0 && !stem.is_char_boundary(end) {
        end -= 1;
    }
    let kept = stem[..end].trim_end();
    if kept.is_empty() {
        "file".to_owned()
    } else {
        format!("{kept}{ext}")
    }
}

/// Infers a valid `type/subtype` MIME string from file magic bytes and extension.
pub(crate) fn detect_mime(name: &str, bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return "image/png";
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg";
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    if bytes.starts_with(b"%PDF-") {
        return "application/pdf";
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("bmp") => "image/bmp",
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("md" | "markdown") => "text/markdown",
        Some("csv") => "text/csv",
        Some("html" | "htm") => "text/html",
        Some("css") => "text/css",
        Some("xml") => "application/xml",
        Some("yaml" | "yml") => "text/yaml",
        Some("toml") => "application/toml",
        Some(
            "txt" | "log" | "rs" | "py" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "go"
            | "java" | "kt" | "kts" | "c" | "h" | "cc" | "cpp" | "hpp" | "sh" | "bash" | "zsh"
            | "sql" | "ini" | "conf" | "env" | "diff" | "patch",
        ) => "text/plain",
        Some("zip") => "application/zip",
        Some("tar") => "application/x-tar",
        Some("gz" | "tgz") => "application/gzip",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        Some("m4a") => "audio/mp4",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        _ => "application/octet-stream",
    }
}

/// Formats byte counts cleanly for attachment chips.
pub(crate) fn format_bytes(bytes: usize) -> String {
    const KIB: usize = 1024;
    const MIB: usize = 1024 * 1024;
    if bytes >= MIB {
        let tenths = (bytes * 10) / MIB;
        format!("{}.{} MB", tenths / 10, tenths % 10)
    } else if bytes >= KIB {
        format!("{} KB", bytes.div_ceil(KIB))
    } else {
        format!("{bytes} B")
    }
}

fn image_format_for_mime(mime_type: &str) -> Option<ImageFormat> {
    match mime_type {
        "image/png" => Some(ImageFormat::Png),
        "image/jpeg" => Some(ImageFormat::Jpeg),
        "image/webp" => Some(ImageFormat::Webp),
        "image/gif" => Some(ImageFormat::Gif),
        "image/bmp" => Some(ImageFormat::Bmp),
        _ => None,
    }
}

fn clipboard_image_info(format: ImageFormat) -> (&'static str, &'static str) {
    match format {
        ImageFormat::Png => ("png", "image/png"),
        ImageFormat::Jpeg => ("jpg", "image/jpeg"),
        ImageFormat::Webp => ("webp", "image/webp"),
        ImageFormat::Gif => ("gif", "image/gif"),
        ImageFormat::Svg => ("svg", "image/svg+xml"),
        ImageFormat::Bmp => ("bmp", "image/bmp"),
        ImageFormat::Tiff => ("tiff", "image/tiff"),
        ImageFormat::Ico => ("ico", "image/x-icon"),
        ImageFormat::Pnm => ("pnm", "image/x-portable-anymap"),
    }
}

fn format_open_error(name: &str, err: &io::Error) -> String {
    match err.kind() {
        ErrorKind::PermissionDenied => format!("Permission denied reading {name}."),
        ErrorKind::NotFound => format!("Couldn't find {name}."),
        _ => format!("Couldn't open {name}."),
    }
}

pub(super) fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "file".to_owned())
}

fn summarize_notices(notices: Vec<String>) -> Option<String> {
    if notices.is_empty() {
        return None;
    }
    if notices.len() == 1 {
        return notices.into_iter().next();
    }
    let first = &notices[0];
    let rest = notices.len() - 1;
    Some(format!("{first} (+{rest} more skipped)"))
}

#[cfg(test)]
mod tests;
