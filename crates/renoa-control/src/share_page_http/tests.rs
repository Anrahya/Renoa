//! The headers a shared file is served under.

use axum::http::{HeaderMap, header};

use super::{PDF, SANDBOX, content_policy, media_type, percent_encoded, protect};

#[test]
fn a_type_is_passed_on_only_when_plain_and_text_is_read_as_utf8() {
    for (named, sent) in [
        ("text/html", "text/html; charset=utf-8"),
        ("image/svg+xml", "image/svg+xml"),
        ("application/pdf", "application/pdf"),
        ("text/html; charset=latin1", "application/octet-stream"),
        ("Text/HTML", "application/octet-stream"),
        ("text/", "application/octet-stream"),
        ("html", "application/octet-stream"),
        ("text/html\r\nset-cookie: x", "application/octet-stream"),
    ] {
        assert_eq!(media_type(named), sent, "{named:?}");
    }
}

#[test]
fn a_file_name_cannot_break_out_of_its_header() {
    assert_eq!(percent_encoded("my page.html"), "my%20page.html");
    assert_eq!(percent_encoded("a\r\nb;\"c'é"), "a%0D%0Ab%3B%22c%27%C3%A9");
    assert_eq!(percent_encoded("A-z_0.~"), "A-z_0.~");
}

#[test]
fn shared_pages_stay_sandboxed_and_only_the_coordinator_frames_them() {
    assert_eq!(SANDBOX, "sandbox allow-scripts; frame-ancestors 'self'");
    assert_eq!(PDF, "frame-ancestors 'self'");
    assert_eq!(content_policy("text/html"), SANDBOX);
    assert_eq!(content_policy("application/pdf"), PDF);

    for (media_type, sandboxed) in [("text/html", true), ("application/pdf", false)] {
        let mut headers = HeaderMap::new();
        protect(&mut headers, content_policy(media_type));
        let policy = headers
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|value| value.to_str().ok())
            .expect("CSP header");
        assert!(
            policy.contains("frame-ancestors 'self'"),
            "{media_type}: {policy}"
        );
        assert!(
            !policy.contains("frame-ancestors 'none'"),
            "{media_type}: {policy}"
        );
        assert_eq!(
            policy.contains("sandbox allow-scripts"),
            sandboxed,
            "{media_type}: {policy}"
        );
        for (name, expected) in [
            (header::CACHE_CONTROL, "private, no-store, no-transform"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ] {
            assert_eq!(
                headers.get(name).and_then(|value| value.to_str().ok()),
                Some(expected),
                "{media_type}"
            );
        }
        assert_eq!(
            headers
                .get("cross-origin-resource-policy")
                .and_then(|value| value.to_str().ok()),
            Some("same-origin"),
            "{media_type}"
        );
    }
}
