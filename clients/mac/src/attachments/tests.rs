use std::{
    fs,
    path::{Path, PathBuf},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui_kit::{ClipboardEntry, ClipboardItem, ExternalPaths, Image, ImageFormat};
use renoa_rcp_wire::HostMethod;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{
    PendingAttachment, UPLOAD_PART_BYTES, detect_mime, format_bytes, load_clipboard_item,
    load_paths, sendable_name,
    upload::{sha256_hex, upload_all},
};
use crate::link::{Command, host::Answer};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("renoa-attach-test-{label}-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn minimal_png() -> Vec<u8> {
    vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE,
    ]
}

fn parse_tar_entries(tar: &[u8]) -> Vec<(String, Vec<u8>)> {
    assert_eq!(tar.len() % 512, 0, "tar archive must be 512-byte aligned");
    let mut entries = Vec::new();
    let mut offset = 0usize;
    while offset + 512 <= tar.len() {
        let header = &tar[offset..offset + 512];
        if header.iter().all(|&b| b == 0) {
            break;
        }
        assert_eq!(&header[257..263], b"ustar\0", "expected POSIX ustar magic");
        let stored_chk = std::str::from_utf8(&header[148..154])
            .expect("octal checksum")
            .trim();
        let expected_chk: u32 = header
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    u32::from(b)
                }
            })
            .sum();
        assert_eq!(
            u32::from_str_radix(stored_chk, 8).expect("parse octal checksum"),
            expected_chk,
            "ustar header checksum mismatch"
        );
        let name_end = header[0..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name = std::str::from_utf8(&header[0..name_end]).expect("utf8 name");
        let prefix_end = header[345..500].iter().position(|&b| b == 0).unwrap_or(155);
        let prefix = std::str::from_utf8(&header[345..345 + prefix_end]).expect("utf8 prefix");
        let full = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        let size_str = std::str::from_utf8(&header[124..135])
            .expect("octal size")
            .trim();
        let size = usize::from_str_radix(size_str, 8).expect("parse octal size");
        let body_start = offset + 512;
        let body_end = body_start + size;
        entries.push((full, tar[body_start..body_end].to_vec()));
        offset = body_start + size.next_multiple_of(512);
    }
    entries
}

#[test]
fn loads_regular_files_sniffs_mime_and_handles_edge_cases() {
    let dir = temp_dir("files");
    let _cleanup = Cleanup(dir.clone());

    let png_path = dir.join("shot.bin");
    fs::write(&png_path, minimal_png()).expect("write png");
    let rust_path = dir.join("main.rs");
    fs::write(&rust_path, "fn main() {}\n").expect("write rs");
    let empty_path = dir.join("empty.txt");
    fs::write(&empty_path, b"").expect("write empty");

    let report = load_paths(&[png_path, rust_path, empty_path], 10);
    assert_eq!(report.items.len(), 2);
    assert_eq!(report.items[0].mime_type, "image/png");
    assert!(report.items[0].preview.is_some());
    assert_eq!(report.items[1].mime_type, "text/plain");
    assert!(report.items[1].preview.is_none());
    assert!(
        report
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("empty.txt is empty")),
        "empty file must produce a clear notice: {:?}",
        report.notice
    );

    // Room limit caps loaded files cleanly.
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    fs::write(&a, b"alpha").expect("write a");
    fs::write(&b, b"beta").expect("write b");
    let capped = load_paths(&[a, b], 1);
    assert_eq!(capped.items.len(), 1);
    assert!(capped.notice.is_some());

    // Name sanitization keeps extension and strips control characters.
    assert_eq!(sendable_name("hello\nworld.pdf"), "hello world.pdf");
    let long_name = format!("{}.json", "a".repeat(300));
    let sanitized = sendable_name(&long_name);
    assert!(sanitized.len() <= 255);
    assert!(sanitized.ends_with(".json"));
    assert_eq!(detect_mime("doc.unknown", b"%PDF-1.7"), "application/pdf");
    assert_eq!(format_bytes(512), "512 B");
    assert_eq!(format_bytes(2048), "2 KB");
    assert_eq!(format_bytes(1_572_864), "1.5 MB");
}

#[test]
fn flat_small_folder_expands_and_nested_folder_packs_valid_ustar_tar() {
    let dir = temp_dir("folders");
    let _cleanup = Cleanup(dir.clone());

    // Flat small folder expands directly into individual files.
    let flat = dir.join("screenshots");
    fs::create_dir_all(&flat).expect("mkdir flat");
    fs::write(flat.join("one.png"), minimal_png()).expect("write one");
    fs::write(flat.join("notes.md"), b"# Notes").expect("write notes");

    let flat_report = load_paths(std::slice::from_ref(&flat), 10);
    assert_eq!(flat_report.items.len(), 2);
    assert_eq!(flat_report.items[0].name, "notes.md");
    assert_eq!(flat_report.items[1].name, "one.png");
    assert!(flat_report.items[1].preview.is_some());

    // Nested folder packs into a single valid ustar `.tar` and skips `.git`/`target`.
    let proj = dir.join("myproj");
    fs::create_dir_all(proj.join("src")).expect("mkdir src");
    fs::create_dir_all(proj.join(".git")).expect("mkdir .git");
    fs::create_dir_all(proj.join("target")).expect("mkdir target");
    fs::write(proj.join("Cargo.toml"), b"[package]\nname = \"demo\"\n").expect("write toml");
    fs::write(proj.join("src/lib.rs"), b"pub fn hi() {}\n").expect("write lib");
    fs::write(proj.join(".git/HEAD"), b"ref: refs/heads/main\n").expect("write git");
    fs::write(proj.join("target/out.bin"), b"ignored").expect("write target");

    let packed = load_paths(&[proj], 10);
    assert_eq!(packed.items.len(), 1);
    assert_eq!(packed.items[0].name, "myproj.tar");
    assert_eq!(packed.items[0].mime_type, "application/x-tar");
    assert_eq!(packed.items[0].detail.as_deref(), Some("2 files"));

    let entries = parse_tar_entries(&packed.items[0].bytes);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].0, "myproj/Cargo.toml");
    assert_eq!(entries[0].1, b"[package]\nname = \"demo\"\n");
    assert_eq!(entries[1].0, "myproj/src/lib.rs");
    assert_eq!(entries[1].1, b"pub fn hi() {}\n");
}

#[test]
fn clipboard_paste_ignores_plain_text_and_captures_images_and_files() {
    let text_only = ClipboardItem::new_string("just normal text".to_owned());
    assert!(
        load_clipboard_item(&text_only, 10).is_none(),
        "plain text paste must fall through to the textarea"
    );

    let png = minimal_png();
    let img_item = ClipboardItem {
        entries: vec![ClipboardEntry::Image(Image::from_bytes(
            ImageFormat::Png,
            png.clone(),
        ))],
    };
    let report = load_clipboard_item(&img_item, 10).expect("image paste handled");
    assert_eq!(report.items.len(), 1);
    assert_eq!(report.items[0].name, "pasted-image.png");
    assert_eq!(report.items[0].mime_type, "image/png");
    assert_eq!(report.items[0].bytes.as_slice(), png.as_slice());
    assert!(report.items[0].preview.is_some());

    let dir = temp_dir("clip-paths");
    let _cleanup = Cleanup(dir.clone());
    let file_path = dir.join("clip.txt");
    fs::write(&file_path, b"from clipboard").expect("write clip file");
    let path_item = ClipboardItem {
        entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
            [file_path].into_iter().collect(),
        ))],
    };
    let path_report = load_clipboard_item(&path_item, 10).expect("external paths handled");
    assert_eq!(path_report.items.len(), 1);
    assert_eq!(path_report.items[0].name, "clip.txt");
}

#[tokio::test]
async fn chunked_upload_streams_parts_and_resumes_from_host_received_offset() {
    let payload: Vec<u8> = (0..(UPLOAD_PART_BYTES + 1234))
        .map(|i| u8::try_from(i % 251).unwrap_or(0))
        .collect();
    let expected_hash = sha256_hex(&payload);
    let file = PendingAttachment::from_bytes(
        "big.bin".to_owned(),
        "application/octet-stream".to_owned(),
        payload.clone(),
        None,
    );
    let upload_id = file.upload_id;

    // 1. Fresh 2-part upload: start -> part 0 -> part 1 -> complete.
    let (tx, mut rx) = mpsc::unbounded_channel();
    let payload_for_host = payload.clone();
    let hash_for_host = expected_hash.clone();
    let host = tokio::spawn(async move {
        let mut received = Vec::new();
        while let Some(Command::Host(call)) = rx.recv().await {
            assert_eq!(call.method, HostMethod::Put);
            let body: Value =
                serde_json::from_str(call.body.as_deref().expect("json body")).expect("parse body");
            if call.path == format!("/v1/host/uploads/{upload_id}") {
                assert_eq!(body["size"], json!(payload_for_host.len()));
                assert_eq!(body["sha256"], json!(hash_for_host));
                let _ = call.answered.send(Answer::Said(
                    json!({
                        "size": payload_for_host.len(),
                        "received": 0,
                        "complete": false
                    })
                    .to_string(),
                ));
            } else if call.path == format!("/v1/host/uploads/{upload_id}/parts/0") {
                let bytes = STANDARD
                    .decode(body["data"].as_str().expect("b64"))
                    .expect("decode");
                assert_eq!(bytes.len(), UPLOAD_PART_BYTES);
                received.extend_from_slice(&bytes);
                let _ = call.answered.send(Answer::Said(
                    json!({
                        "size": payload_for_host.len(),
                        "received": UPLOAD_PART_BYTES,
                        "complete": false
                    })
                    .to_string(),
                ));
            } else if call.path == format!("/v1/host/uploads/{upload_id}/parts/1") {
                let bytes = STANDARD
                    .decode(body["data"].as_str().expect("b64"))
                    .expect("decode");
                assert_eq!(bytes.len(), 1234);
                received.extend_from_slice(&bytes);
                let _ = call.answered.send(Answer::Said(
                    json!({
                        "size": payload_for_host.len(),
                        "received": payload_for_host.len(),
                        "complete": true
                    })
                    .to_string(),
                ));
                break;
            } else {
                panic!("unexpected upload path: {}", call.path);
            }
        }
        assert_eq!(received, payload_for_host);
    });

    let mut progress_steps = Vec::new();
    let uploaded = upload_all(&tx, std::slice::from_ref(&file), |done, total| {
        progress_steps.push((done, total));
    })
    .await
    .expect("fresh multi-part upload must succeed");
    host.await.expect("host task");
    assert_eq!(uploaded.len(), 1);
    assert_eq!(uploaded[0].upload_id(), upload_id);
    assert_eq!(uploaded[0].name(), "big.bin");
    assert_eq!(uploaded[0].mime_type(), "application/octet-stream");
    assert_eq!(progress_steps.last(), Some(&(2, 2)));

    // 2. Resume test: Host already has part 0 (`received: 524288`), so client skips directly to part 1.
    let (tx2, mut rx2) = mpsc::unbounded_channel();
    let payload_len = payload.len();
    let host_resume = tokio::spawn(async move {
        let mut seen_paths = Vec::new();
        while let Some(Command::Host(call)) = rx2.recv().await {
            seen_paths.push(call.path.clone());
            if call.path == format!("/v1/host/uploads/{upload_id}") {
                let _ = call.answered.send(Answer::Said(
                    json!({
                        "size": payload_len,
                        "received": UPLOAD_PART_BYTES,
                        "complete": false
                    })
                    .to_string(),
                ));
            } else if call.path == format!("/v1/host/uploads/{upload_id}/parts/1") {
                let _ = call.answered.send(Answer::Said(
                    json!({
                        "size": payload_len,
                        "received": payload_len,
                        "complete": true
                    })
                    .to_string(),
                ));
                break;
            } else {
                panic!(
                    "resumed upload must skip already-received part 0, got {}",
                    call.path
                );
            }
        }
        seen_paths
    });

    let resumed = upload_all(&tx2, std::slice::from_ref(&file), |_, _| {})
        .await
        .expect("resumed upload must succeed");
    let paths = host_resume.await.expect("host resume join");
    assert_eq!(resumed[0].upload_id(), upload_id);
    assert_eq!(
        paths,
        vec![
            format!("/v1/host/uploads/{upload_id}"),
            format!("/v1/host/uploads/{upload_id}/parts/1"),
        ]
    );
}

#[test]
fn empty_folder_is_rejected_cleanly() {
    let dir = temp_dir("empty-folder");
    let _cleanup = Cleanup(dir.clone());
    let empty_sub = dir.join("nothing");
    fs::create_dir_all(&empty_sub).expect("mkdir");
    let report = load_paths(&[empty_sub], 10);
    assert!(report.items.is_empty());
    assert!(
        report
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("no readable files")),
        "unexpected notice: {:?}",
        report.notice
    );
    assert!(Path::new(&dir).exists());
}

#[test]
fn tar_root_sanitizes_dotdot_folder_name() {
    let dir = temp_dir("dotdot-root");
    let _cleanup = Cleanup(dir.clone());
    let sneaky = dir.join(".. ");
    fs::create_dir_all(sneaky.join("sub")).expect("mkdir");
    fs::write(sneaky.join("sub/secret.txt"), b"top-secret").expect("write");

    let report = load_paths(&[sneaky], 10);
    assert_eq!(report.items.len(), 1);
    assert_eq!(report.items[0].name, "folder.tar");
    let header_name = std::str::from_utf8(&report.items[0].bytes[..100])
        .expect("utf8 header")
        .trim_end_matches('\0');
    assert_eq!(header_name, "folder/sub/secret.txt");
    assert!(!header_name.contains(".."));
}

#[test]
fn deeply_nested_folder_is_rejected_cleanly() {
    let dir = temp_dir("deep-nest");
    let _cleanup = Cleanup(dir.clone());
    let root = dir.join("deep");
    let mut cur = root.clone();
    for i in 0..70 {
        cur = cur.join(format!("d{i}"));
    }
    fs::create_dir_all(&cur).expect("mkdir deep");
    fs::write(cur.join("leaf.txt"), b"ok").expect("write leaf");

    let report = load_paths(&[root], 10);
    assert!(report.items.is_empty());
    assert!(
        report
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("nested more than")),
        "expected depth limit notice, got {:?}",
        report.notice
    );
}

#[test]
fn overlong_tar_path_reports_skipped_notice() {
    let dir = temp_dir("overlong-tar");
    let _cleanup = Cleanup(dir.clone());
    let root = dir.join("proj");
    fs::create_dir_all(root.join("sub")).expect("mkdir");
    fs::write(root.join("sub/keep.txt"), b"kept").expect("write keep");
    let huge_name = format!("{}.txt", "a".repeat(120));
    fs::write(root.join("sub").join(&huge_name), b"too-long").expect("write huge");

    let report = load_paths(&[root], 10);
    assert_eq!(report.items.len(), 1);
    assert!(
        report
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("1 skipped")),
        "expected skipped notice for overlong path, got {:?}",
        report.notice
    );
}
