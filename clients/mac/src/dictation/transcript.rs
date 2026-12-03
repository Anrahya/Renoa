//! Pure `VERBATIM` transcript assembly for live dictation.

/// Appends a finalized `VERBATIM` transcription segment to the committed buffer.
///
/// In `VERBATIM` mode, Vertex AI emits each finalized utterance as a delta in
/// `serverContent.inputTranscription.text`. Punctuation-leading, opening-bracket,
/// and CJK boundaries join without spurious ASCII spaces.
pub(crate) fn append_committed(committed: &mut String, segment: &str) {
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return;
    }
    if committed.is_empty() {
        committed.push_str(trimmed);
        return;
    }
    if needs_space_between(committed, trimmed) {
        committed.push(' ');
    }
    committed.push_str(trimmed);
}

/// Combines existing composer text (`prefix`), accumulated finalized `VERBATIM`
/// transcript (`committed`), and the current live hypothesis (`interim`).
pub(crate) fn compose_text(prefix: &str, committed: &str, interim: &str) -> String {
    let dictated = merge_dictated(committed.trim(), interim.trim());
    match (prefix.is_empty(), dictated.is_empty()) {
        (true, true) => String::new(),
        (false, true) => prefix.to_owned(),
        (true, false) => dictated,
        (false, false) => {
            if needs_space_between(prefix, &dictated) {
                format!("{prefix} {dictated}")
            } else {
                format!("{prefix}{dictated}")
            }
        }
    }
}

fn merge_dictated(committed: &str, interim: &str) -> String {
    match (committed.is_empty(), interim.is_empty()) {
        (true, true) => String::new(),
        (false, true) => committed.to_owned(),
        (true, false) => interim.to_owned(),
        (false, false) => {
            if let Some(rest) = interim.strip_prefix(committed)
                && (rest.is_empty()
                    || rest.starts_with(char::is_whitespace)
                    || starts_with_attaching_punctuation(rest))
            {
                interim.to_owned()
            } else if needs_space_between(committed, interim) {
                format!("{committed} {interim}")
            } else {
                format!("{committed}{interim}")
            }
        }
    }
}

fn needs_space_between(left: &str, right: &str) -> bool {
    let Some(prev) = left.chars().next_back() else {
        return false;
    };
    let Some(next) = right.chars().next() else {
        return false;
    };
    if prev.is_whitespace() || next.is_whitespace() {
        return false;
    }
    if matches!(prev, '(' | '[' | '{' | '“' | '‘') || starts_with_attaching_punctuation(right) {
        return false;
    }
    !(is_cjk(prev) && is_cjk(next))
}

fn starts_with_attaching_punctuation(text: &str) -> bool {
    text.chars().next().is_some_and(|ch| {
        matches!(
            ch,
            ',' | '.' | '!' | '?' | ';' | ':' | ')' | ']' | '}' | '"' | '”' | '\'' | '’'
        )
    })
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xFF00..=0xFFEF
    )
}
