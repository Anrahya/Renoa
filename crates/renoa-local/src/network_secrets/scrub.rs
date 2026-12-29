//! Defense-in-depth scrubbing of real secret values from output.

const DEFAULT_REDACTION: &[u8] = b"[REDACTED]";
const FALLBACK_REDACTIONS: &[&[u8]] = &[b"***", b"[redacted]", b"<redacted>", b"[hidden]"];

#[derive(Clone, Debug, Default)]
pub(crate) struct SecretScrubber {
    needles: Vec<Vec<u8>>,
    max_len: usize,
    replacement: Vec<u8>,
}

impl SecretScrubber {
    pub(crate) fn new<'a>(secrets: impl IntoIterator<Item = &'a str>) -> Self {
        let mut needles: Vec<Vec<u8>> = Vec::new();
        for secret in secrets {
            if secret.is_empty() {
                continue;
            }
            let raw = secret.as_bytes().to_vec();
            needles.push(raw.clone());
            let percent = percent_encode(secret);
            if percent.as_bytes() != secret.as_bytes() {
                needles.push(percent.into_bytes());
            }
            if let Ok(encoded) = serde_json::to_string(secret)
                && encoded.len() >= 2
            {
                let inner = &encoded.as_bytes()[1..encoded.len() - 1];
                if !inner.is_empty() && inner != secret.as_bytes() {
                    needles.push(inner.to_vec());
                }
            }
        }
        needles.sort_by(|left, right| right.len().cmp(&left.len()).then(left.cmp(right)));
        needles.dedup();
        let max_len = needles.first().map_or(0, Vec::len);
        let replacement = select_replacement(&needles);
        Self {
            needles,
            max_len,
            replacement,
        }
    }

    pub(crate) fn scrub_bytes(&self, input: &[u8]) -> Vec<u8> {
        if self.needles.is_empty() {
            return input.to_vec();
        }
        let mut output = Vec::with_capacity(input.len());
        let mut position = 0_usize;
        while position < input.len() {
            if let Some(needle) = self
                .needles
                .iter()
                .find(|needle| input[position..].starts_with(needle))
            {
                output.extend_from_slice(&self.replacement);
                position += needle.len();
            } else {
                output.push(input[position]);
                position += 1;
            }
        }
        output
    }

    pub(crate) fn scrub_text(&self, input: &str) -> String {
        if self.needles.is_empty() {
            return input.to_owned();
        }
        String::from_utf8_lossy(&self.scrub_bytes(input.as_bytes())).into_owned()
    }

    pub(crate) fn stream_scrubber(&self) -> StreamScrubber {
        StreamScrubber {
            scrubber: self.clone(),
            pending: Vec::new(),
        }
    }
}

fn select_replacement(needles: &[Vec<u8>]) -> Vec<u8> {
    let contains_secret = |candidate: &[u8]| {
        needles
            .iter()
            .any(|needle| find_subslice(candidate, needle).is_some())
    };
    if !contains_secret(DEFAULT_REDACTION) {
        return DEFAULT_REDACTION.to_vec();
    }
    for candidate in FALLBACK_REDACTIONS {
        if !contains_secret(candidate) {
            return (*candidate).to_vec();
        }
    }
    for index in 0..1024_u32 {
        let candidate = format!("[redacted-{index}]");
        if !contains_secret(candidate.as_bytes()) {
            return candidate.into_bytes();
        }
    }
    Vec::new()
}

pub(crate) fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    encoded
}

/// Scrubs a byte stream while retaining at most `max_len - 1` bytes between
/// chunks so a secret split across chunk boundaries is still removed.
pub(crate) struct StreamScrubber {
    scrubber: SecretScrubber,
    pending: Vec<u8>,
}

impl StreamScrubber {
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        self.pending.extend_from_slice(chunk);
        self.flush(false)
    }

    pub(crate) fn finish(&mut self) -> Vec<u8> {
        self.flush(true)
    }

    fn flush(&mut self, final_chunk: bool) -> Vec<u8> {
        let mut output = Vec::new();
        loop {
            let mut earliest: Option<(usize, usize)> = None;
            for needle in &self.scrubber.needles {
                if let Some(position) = find_subslice(&self.pending, needle)
                    && earliest.is_none_or(|(current, _)| position < current)
                {
                    earliest = Some((position, needle.len()));
                }
            }
            let Some((position, length)) = earliest else {
                break;
            };
            output.extend_from_slice(&self.pending[..position]);
            output.extend_from_slice(&self.scrubber.replacement);
            self.pending.drain(..position + length);
        }
        if final_chunk {
            output.extend_from_slice(&self.pending);
            self.pending.clear();
        } else {
            let keep = self.scrubber.max_len.saturating_sub(1);
            if self.pending.len() > keep {
                let emit = self.pending.len() - keep;
                output.extend_from_slice(&self.pending[..emit]);
                self.pending.drain(..emit);
            }
        }
        output
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
#[path = "scrub_tests.rs"]
mod tests;
