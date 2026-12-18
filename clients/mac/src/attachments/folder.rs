//! Folder attachment loading: expands flat small folders into individual files
//! (so images remain directly visible to vision models) and packs larger or
//! nested folders into a bounded POSIX ustar `.tar` archive using stdlib only.

use std::{
    fs,
    io::Read as _,
    path::{Path, PathBuf},
};

use super::{
    LoadReport, MAX_UPLOAD_BYTES, PendingAttachment, display_name, load_regular_file,
    open_no_follow, sendable_name,
};

const MAX_FOLDER_FILES: usize = 2_000;
const MAX_FOLDER_DEPTH: usize = 64;
const MAX_WALK_ENTRIES: usize = 10_000;
const TAR_BLOCK: usize = 512;
const SKIPPED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".hg",
    ".svn",
    "__pycache__",
];
const SKIPPED_FILES: &[&str] = &[".DS_Store", "Thumbs.db"];

struct CollectedFile {
    abs_path: PathBuf,
    rel_path: String,
    size: u64,
}

/// Loads `dir` into one or more [`PendingAttachment`]s fitting within `room`.
pub(super) fn load_folder(dir: &Path, room: usize) -> Result<LoadReport, String> {
    let folder_name = safe_tar_root(&sendable_name(&display_name(dir)));
    let mut files = Vec::new();
    let mut has_nested = false;
    let mut skipped_unreadable = 0usize;
    let mut hit_file_cap = false;
    let mut scanned_entries = 0usize;

    walk_dir(
        dir,
        "",
        0,
        &mut files,
        &mut has_nested,
        &mut skipped_unreadable,
        &mut hit_file_cap,
        &mut scanned_entries,
    )?;

    if hit_file_cap {
        return Err(format!(
            "{folder_name} has more than {MAX_FOLDER_FILES} files. Attach a smaller folder or archive."
        ));
    }
    if files.is_empty() {
        return Err(format!("{folder_name} has no readable files to attach."));
    }

    // Flat folders with at most `room` files attach directly so images render as
    // native thumbnails and reach vision models without extracting an archive.
    if !has_nested && files.len() <= room {
        let mut items = Vec::with_capacity(files.len());
        let mut skipped = skipped_unreadable;
        for entry in &files {
            match load_regular_file(&entry.abs_path) {
                Ok(item) => items.push(item),
                Err(_) => skipped += 1,
            }
        }
        if items.is_empty() {
            return Err(format!("{folder_name} has no readable files to attach."));
        }
        let notice = (skipped > 0).then(|| {
            format!(
                "Attached {} files from {folder_name} ({skipped} skipped).",
                items.len()
            )
        });
        return Ok(LoadReport { items, notice });
    }

    let (tar_bytes, packed_count) = pack_tar(&folder_name, &files)?;
    let archive_name = sendable_name(&format!("{folder_name}.tar"));
    let detail = Some(if packed_count == 1 {
        "1 file".to_owned()
    } else {
        format!("{packed_count} files")
    });
    let item = PendingAttachment::from_bytes(
        archive_name,
        "application/x-tar".to_owned(),
        tar_bytes,
        detail,
    );
    let skipped = skipped_unreadable + files.len().saturating_sub(packed_count);
    let notice = (skipped > 0)
        .then(|| format!("Packed {packed_count} files from {folder_name} ({skipped} skipped)."));
    Ok(LoadReport {
        items: vec![item],
        notice,
    })
}

#[allow(clippy::too_many_arguments)]
fn walk_dir(
    dir: &Path,
    rel_prefix: &str,
    depth: usize,
    out: &mut Vec<CollectedFile>,
    has_nested: &mut bool,
    skipped_unreadable: &mut usize,
    hit_file_cap: &mut bool,
    scanned_entries: &mut usize,
) -> Result<(), String> {
    if depth > MAX_FOLDER_DEPTH {
        return Err(format!(
            "Folder is nested more than {MAX_FOLDER_DEPTH} levels deep. Attach a smaller folder or archive."
        ));
    }
    let entries =
        fs::read_dir(dir).map_err(|_| format!("Couldn't open folder {}.", display_name(dir)))?;
    let mut children: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        *scanned_entries += 1;
        if *scanned_entries > MAX_WALK_ENTRIES {
            return Err(format!(
                "Folder has more than {MAX_WALK_ENTRIES} entries. Attach a smaller folder or archive."
            ));
        }
        let Ok(entry) = entry else {
            *skipped_unreadable += 1;
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if SKIPPED_FILES.contains(&name.as_str()) {
            continue;
        }
        children.push((name, entry.path()));
    }
    children.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, path) in children {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            *skipped_unreadable += 1;
            continue;
        };
        if meta.file_type().is_symlink() {
            *skipped_unreadable += 1;
            continue;
        }
        let rel = if rel_prefix.is_empty() {
            name.clone()
        } else {
            format!("{rel_prefix}/{name}")
        };
        if meta.is_dir() {
            if SKIPPED_DIRS.contains(&name.as_str()) {
                continue;
            }
            *has_nested = true;
            walk_dir(
                &path,
                &rel,
                depth + 1,
                out,
                has_nested,
                skipped_unreadable,
                hit_file_cap,
                scanned_entries,
            )?;
            if *hit_file_cap {
                return Ok(());
            }
            continue;
        }
        if !meta.is_file() || meta.len() == 0 {
            continue;
        }
        if out.len() >= MAX_FOLDER_FILES {
            *hit_file_cap = true;
            return Ok(());
        }
        out.push(CollectedFile {
            abs_path: path,
            rel_path: rel,
            size: meta.len(),
        });
    }
    Ok(())
}

/// Packs `files` into a POSIX ustar `.tar` archive rooted under `folder_name/`.
/// Enforces [`MAX_UPLOAD_BYTES`] incrementally before reading each file.
fn pack_tar(folder_name: &str, files: &[CollectedFile]) -> Result<(Vec<u8>, usize), String> {
    let limit = MAX_UPLOAD_BYTES;
    let trailer = TAR_BLOCK * 2;
    let mut archive = Vec::new();
    let mut packed = 0usize;

    for entry in files {
        let tar_path = format!("{folder_name}/{}", entry.rel_path);
        let Some((prefix, name)) = split_ustar_path(&tar_path) else {
            continue;
        };
        let remaining_budget = limit.saturating_sub(archive.len() + trailer + TAR_BLOCK);
        if entry.size > remaining_budget as u64 {
            return Err(format!(
                "{folder_name} is larger than {} MB.",
                MAX_UPLOAD_BYTES / (1024 * 1024)
            ));
        }
        let file = open_no_follow(&entry.abs_path)
            .map_err(|_| format!("Couldn't read {} inside {folder_name}.", entry.rel_path))?;
        if !file.metadata().is_ok_and(|meta| meta.is_file()) {
            return Err(format!(
                "Couldn't read {} inside {folder_name}.",
                entry.rel_path
            ));
        }
        let mut data = Vec::with_capacity(usize::try_from(entry.size).unwrap_or(0));
        file.take(remaining_budget as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|_| format!("Couldn't read {} inside {folder_name}.", entry.rel_path))?;
        if data.len() > remaining_budget {
            return Err(format!(
                "{folder_name} is larger than {} MB.",
                MAX_UPLOAD_BYTES / (1024 * 1024)
            ));
        }
        let padded_data = data.len().next_multiple_of(TAR_BLOCK);
        if archive.len() + TAR_BLOCK + padded_data + trailer > limit {
            return Err(format!(
                "{folder_name} is larger than {} MB.",
                MAX_UPLOAD_BYTES / (1024 * 1024)
            ));
        }

        let header = ustar_header(prefix, name, data.len() as u64)?;
        archive.extend_from_slice(&header);
        archive.extend_from_slice(&data);
        let pad = padded_data - data.len();
        if pad > 0 {
            archive.resize(archive.len() + pad, 0);
        }
        packed += 1;
    }

    if packed == 0 {
        return Err(format!("{folder_name} has no packable files to attach."));
    }
    archive.resize(archive.len() + trailer, 0);
    Ok((archive, packed))
}

fn safe_tar_root(raw: &str) -> String {
    if raw.is_empty() || matches!(raw, "." | "..") || raw.contains(['/', '\\']) {
        "folder".to_owned()
    } else {
        raw.to_owned()
    }
}

/// Splits a tar entry path into POSIX ustar `(prefix <= 155 B, name <= 100 B)`.
/// Rejects empty, NUL, backslash, absolute, or `.`/`..` traversal segments.
fn split_ustar_path(path: &str) -> Option<(&str, &str)> {
    if path.is_empty()
        || path.bytes().any(|b| b == 0 || b == b'\\')
        || path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    if path.len() <= 100 {
        return Some(("", path));
    }
    if path.len() > 256 {
        return None;
    }
    for (idx, ch) in path.char_indices() {
        if ch == '/' {
            let prefix = &path[..idx];
            let name = &path[idx + 1..];
            if !prefix.is_empty() && !name.is_empty() && prefix.len() <= 155 && name.len() <= 100 {
                return Some((prefix, name));
            }
        }
    }
    None
}

fn ustar_header(prefix: &str, name: &str, size: u64) -> Result<[u8; TAR_BLOCK], String> {
    if size >= 1_u64 << 33 {
        return Err("File is too large for a tar archive.".to_owned());
    }
    let mut header = [0_u8; TAR_BLOCK];
    header[0..name.len()].copy_from_slice(name.as_bytes());
    header[100..108].copy_from_slice(b"0000644\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    let size_octal = format!("{size:011o}\0");
    header[124..136].copy_from_slice(size_octal.as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    header[148..156].fill(b' ');
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    if !prefix.is_empty() {
        header[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    }
    let checksum: u32 = header.iter().map(|&byte| u32::from(byte)).sum();
    let check_field = format!("{checksum:06o}\0 ");
    header[148..156].copy_from_slice(check_field.as_bytes());
    Ok(header)
}
