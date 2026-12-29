use super::{SecretScrubber, percent_encode};

#[test]
fn scrubber_removes_raw_percent_encoded_and_json_escaped_secret_forms() {
    let secret = "real/secret\"q+value";
    let secret_scrubber = SecretScrubber::new([secret]);
    let encoded = percent_encode(secret);
    assert_eq!(encoded, "real%2Fsecret%22q%2Bvalue");
    let json = serde_json::to_string(secret).expect("json string");
    let inner = &json[1..json.len() - 1];

    for value in [secret, &encoded, inner] {
        let output = secret_scrubber.scrub_text(&format!("prefix {value} suffix"));
        assert!(
            !output.contains(secret) && !output.contains(&encoded) && !output.contains(inner),
            "leaked {value}: {output}"
        );
        assert!(output.contains("[REDACTED]"), "{output}");
    }
}

#[test]
fn replacement_never_contains_an_active_secret() {
    for secret in ["[REDACTED]", "REDACTED", "***", "R", "*"] {
        let secret_scrubber = SecretScrubber::new([secret]);
        let output = secret_scrubber.scrub_bytes(format!("before {secret} after").as_bytes());
        let text = String::from_utf8_lossy(&output);
        assert!(!text.contains(secret), "secret {secret:?} leaked: {text}");
        assert!(text.starts_with("before "), "{text}");
        assert!(text.ends_with(" after"), "{text}");
    }
}

#[test]
fn stream_scrubber_handles_secrets_split_across_chunks() {
    let secret_scrubber = SecretScrubber::new(["real-stream-secret"]);
    let mut stream = secret_scrubber.stream_scrubber();
    let mut output = stream.push(b"start real-str");
    output.extend(stream.push(b"eam-sec"));
    output.extend(stream.push(b"ret end"));
    output.extend(stream.finish());
    let text = String::from_utf8_lossy(&output);
    assert!(!text.contains("real-stream-secret"), "{text}");
    assert_eq!(text, "start [REDACTED] end");
}
