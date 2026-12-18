//! Microphone capture producing 16 kHz mono signed 16-bit little-endian PCM chunks.

use std::{process::Stdio, time::Duration};

use tokio::{
    io::AsyncReadExt as _,
    process::{Child, ChildStderr, ChildStdout, Command},
    time::timeout,
};

/// 100 ms of 16 kHz mono s16le PCM (`16000 * 2 * 0.1 = 3200` bytes, 1600 frames),
/// centered in Vertex Live's recommended 1,024–2,048 frame chunk size.
pub(crate) const PCM_CHUNK_BYTES: usize = 3_200;
const EXIT_WAIT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_STDERR_BYTES: usize = 256;

/// One captured PCM chunk paired with a normalized speech loudness meter (`0.0..=1.0`).
pub(crate) struct PcmChunk {
    pub(crate) bytes: Vec<u8>,
    pub(crate) level: f32,
}

/// Live microphone capture backed by a native platform recorder process.
pub(crate) struct MicStream {
    program: &'static str,
    child: Child,
    stdout: ChildStdout,
    stderr: Option<ChildStderr>,
    pending: Vec<u8>,
    header_checked: bool,
}

#[cfg(target_os = "linux")]
const RECORDERS: &[(&str, &[&str])] = &[
    (
        "pw-record",
        &[
            "--rate",
            "16000",
            "--channels",
            "1",
            "--format",
            "s16",
            "--latency",
            "20ms",
            "-",
        ],
    ),
    (
        "parec",
        &[
            "--format=s16le",
            "--rate=16000",
            "--channels=1",
            "--latency-msec=40",
            "--raw",
        ],
    ),
    (
        "arecord",
        &[
            "-q", "-f", "S16_LE", "-r", "16000", "-c", "1", "-t", "raw", "-",
        ],
    ),
];

#[cfg(target_os = "macos")]
const RECORDERS: &[(&str, &[&str])] = &[
    (
        "rec",
        &[
            "-q",
            "-t",
            "raw",
            "-r",
            "16000",
            "-c",
            "1",
            "-b",
            "16",
            "-e",
            "signed-integer",
            "-L",
            "-",
        ],
    ),
    (
        "ffmpeg",
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "avfoundation",
            "-i",
            ":default",
            "-ar",
            "16000",
            "-ac",
            "1",
            "-f",
            "s16le",
            "-",
        ],
    ),
];

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const RECORDERS: &[(&str, &[&str])] = &[];

impl MicStream {
    /// Starts capturing audio from the default system microphone.
    pub(crate) fn start() -> Result<Self, String> {
        for (program, args) in RECORDERS {
            let mut command = Command::new(program);
            command
                .args(*args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            match command.spawn() {
                Ok(mut child) => {
                    let Some(stdout) = child.stdout.take() else {
                        let _ = child.start_kill();
                        return Err("Microphone stream could not be opened.".to_owned());
                    };
                    let stderr = child.stderr.take();
                    return Ok(Self {
                        program,
                        child,
                        stdout,
                        stderr,
                        pending: Vec::with_capacity(PCM_CHUNK_BYTES * 2),
                        header_checked: false,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(format!(
                        "Could not start {program} for microphone input: {error}"
                    ));
                }
            }
        }
        let hint = if cfg!(target_os = "macos") {
            "Install `sox` or `ffmpeg` to enable microphone dictation."
        } else {
            "Install PipeWire (`pw-record`) or `alsa-utils` (`arecord`) to enable microphone dictation."
        };
        Err(format!("No microphone recorder found. {hint}"))
    }

    /// Reads the next 100 ms PCM chunk from the microphone, or `None` on clean EOF.
    pub(crate) async fn next_chunk(&mut self) -> Result<Option<PcmChunk>, String> {
        let mut scratch = [0_u8; PCM_CHUNK_BYTES];
        loop {
            if !self.header_checked && self.pending.len() >= 12 {
                if let Some(offset) = wav_data_offset(&self.pending) {
                    self.pending.drain(..offset);
                    self.header_checked = true;
                } else if !self.pending.starts_with(b"RIFF") || self.pending.len() >= 4096 {
                    self.header_checked = true;
                }
            }
            if self.header_checked && self.pending.len() >= PCM_CHUNK_BYTES {
                let bytes: Vec<u8> = self.pending.drain(..PCM_CHUNK_BYTES).collect();
                let level = pcm_level(&bytes);
                return Ok(Some(PcmChunk { bytes, level }));
            }
            let read = self
                .stdout
                .read(&mut scratch)
                .await
                .map_err(|error| format!("Microphone read failed: {error}"))?;
            if read == 0 {
                if !self.header_checked
                    && let Some(offset) = wav_data_offset(&self.pending)
                {
                    self.pending.drain(..offset);
                }
                self.header_checked = true;
                // Keep whole 16-bit samples only.
                let even = self.pending.len() & !1;
                if even > 0 {
                    let bytes: Vec<u8> = self.pending.drain(..even).collect();
                    let level = pcm_level(&bytes);
                    return Ok(Some(PcmChunk { bytes, level }));
                }
                return self.check_eof_status().await;
            }
            self.pending.extend_from_slice(&scratch[..read]);
        }
    }

    async fn check_eof_status(&mut self) -> Result<Option<PcmChunk>, String> {
        let status = match timeout(EXIT_WAIT_TIMEOUT, self.child.wait()).await {
            Ok(Ok(status)) => status,
            Ok(Err(error)) => {
                return Err(format!(
                    "Microphone recorder ({}) stopped unexpectedly: {error}",
                    self.program
                ));
            }
            Err(_) => {
                let _ = self.child.start_kill();
                return Err(format!(
                    "Microphone recorder ({}) stopped sending audio.",
                    self.program
                ));
            }
        };
        if status.success() {
            return Ok(None);
        }
        let detail = self.read_stderr_snippet().await;
        if detail.is_empty() {
            Err(format!(
                "Microphone recorder ({}) failed ({status}). Check microphone permissions.",
                self.program
            ))
        } else {
            Err(format!(
                "Microphone recorder ({}) failed: {detail}",
                self.program
            ))
        }
    }

    async fn read_stderr_snippet(&mut self) -> String {
        let Some(mut stderr) = self.stderr.take() else {
            return String::new();
        };
        let mut buf = [0_u8; MAX_STDERR_BYTES];
        let Ok(Ok(n)) = timeout(Duration::from_millis(250), stderr.read(&mut buf)).await else {
            return String::new();
        };
        String::from_utf8_lossy(&buf[..n])
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default()
            .to_owned()
    }

    /// Stops microphone capture immediately.
    pub(crate) async fn stop(mut self) {
        let _ = self.child.kill().await;
    }
}

/// Returns the byte offset right past the `data` chunk header if `bytes` begins
/// with a RIFF/WAVE header, or `None` if it is raw PCM or the header is still incomplete.
pub(crate) fn wav_data_offset(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut cursor = 12;
    while cursor + 8 <= bytes.len() {
        let tag = &bytes[cursor..cursor + 4];
        let size = u32::from_le_bytes([
            bytes[cursor + 4],
            bytes[cursor + 5],
            bytes[cursor + 6],
            bytes[cursor + 7],
        ]) as usize;
        cursor += 8;
        if tag == b"data" {
            return Some(cursor);
        }
        // Chunks are 2-byte aligned in RIFF.
        let padded = size.checked_add(size & 1)?;
        cursor = cursor.checked_add(padded)?;
    }
    None
}

/// Computes a smooth normalized loudness value (`0.0..=1.0`) from s16le PCM samples.
pub(crate) fn pcm_level(bytes: &[u8]) -> f32 {
    let mut sum_sq = 0.0_f64;
    let mut count = 0_usize;
    let (pairs, _) = bytes.as_chunks::<2>();
    for &pair in pairs {
        let sample = f64::from(i16::from_le_bytes(pair)) / 32_768.0;
        sum_sq += sample * sample;
        count += 1;
    }
    if count == 0 {
        return 0.0;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "normalized RMS is in [0.0, 1.0]"
    )]
    let rms = (sum_sq / count as f64).sqrt() as f32;
    // Typical conversational speech sits around RMS 0.02..0.25.
    (rms * 4.5).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::{pcm_level, wav_data_offset};

    #[test]
    fn wav_header_offset_handles_standard_and_extra_chunks() {
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&0_u32.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&[0_u8; 16]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&0_u32.to_le_bytes());
        wav.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(wav_data_offset(&wav), Some(44));
        assert_eq!(wav_data_offset(&[0_u8; 32]), None);
    }

    #[test]
    fn pcm_level_scales_silence_and_loud_audio() {
        assert_eq!(pcm_level(&[0_u8; 64]), 0.0);
        let loud: Vec<u8> = [16_000_i16; 32]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        assert!(pcm_level(&loud) > 0.9);
    }
}
