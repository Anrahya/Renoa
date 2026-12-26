//! QR encoding and URI formatting for single-use device pairing links.
//!
//! One owner produces both the terminal half-block QR printed by
//! `renoa-coordinator pair-device` and the module rows Control Room renders as
//! an SVG, so no client carries a second QR encoder.

use qrcode::{Color, EcLevel, QrCode};
use serde::Serialize;
use url::Url;

use crate::{ControlError, DevicePairingToken};

/// A QR matrix: `size` rows of `size` ASCII `'1'` (dark) / `'0'` (light) bytes.
/// Fields stay private so [`QrMatrix::encode`] enforces the square invariant by
/// construction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QrMatrix {
    size: usize,
    rows: Vec<String>,
}

impl QrMatrix {
    /// Width and height of the QR matrix in modules (excluding the quiet zone).
    #[must_use]
    pub const fn size(&self) -> usize {
        self.size
    }

    /// Row bitstrings of `'1'` (dark) and `'0'` (light) modules.
    #[must_use]
    pub fn rows(&self) -> &[String] {
        &self.rows
    }

    /// Encodes `data` into a QR code at Error Correction Level M.
    ///
    /// # Errors
    ///
    /// Returns an error if `data` exceeds QR capacity.
    pub fn encode(data: &str) -> Result<Self, ControlError> {
        let code = QrCode::with_error_correction_level(data.as_bytes(), EcLevel::M)
            .map_err(|error| ControlError::store(format!("QR encoding failed: {error}")))?;
        let size = code.width();
        let colors = code.into_colors();
        let mut rows = Vec::with_capacity(size);
        for y in 0..size {
            let mut row = String::with_capacity(size);
            let start = y * size;
            for color in &colors[start..start + size] {
                row.push(if *color == Color::Dark { '1' } else { '0' });
            }
            rows.push(row);
        }
        Ok(Self { size, rows })
    }

    /// Renders the matrix using UTF-8 half-blocks (`▀`, `▄`, `█`, ` `) with a
    /// two-module light quiet zone. When `ansi` is true, each line sets bright
    /// white background and black foreground so both dark and light terminals
    /// display a true black-on-white scannable code.
    #[must_use]
    pub fn render_terminal(&self, ansi: bool) -> String {
        const QUIET: usize = 2;
        let total = self.size + QUIET * 2;
        let is_dark = |x: usize, y: usize| -> bool {
            if x < QUIET || y < QUIET || x >= QUIET + self.size || y >= QUIET + self.size {
                return false;
            }
            self.rows[y - QUIET].as_bytes()[x - QUIET] == b'1'
        };
        let mut out = String::new();
        let mut y = 0;
        while y < total {
            if ansi {
                out.push_str("\x1b[107;30m");
            }
            for x in 0..total {
                let top = is_dark(x, y);
                let bottom = if y + 1 < total {
                    is_dark(x, y + 1)
                } else {
                    false
                };
                // With ANSI black-on-white, dark modules use foreground ink.
                // Without ANSI (plain text / typical dark terminal), light
                // modules use foreground ink so the quiet zone is bright.
                let (top_ink, bottom_ink) = if ansi { (top, bottom) } else { (!top, !bottom) };
                let ch = match (top_ink, bottom_ink) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                };
                out.push(ch);
            }
            if ansi {
                out.push_str("\x1b[0m");
            }
            out.push('\n');
            y += 2;
        }
        out
    }
}

/// Validates and canonicalizes an origin for a device pairing link (`https://…`,
/// or `http://` for loopback hosts only, with no path, query, fragment, or userinfo).
///
/// # Errors
///
/// Returns [`ControlError`] when `raw` is not a valid secure origin.
pub fn parse_pairing_origin(raw: &str) -> Result<String, ControlError> {
    let url = Url::parse(raw)
        .map_err(|error| ControlError::invalid(format!("invalid pairing origin: {error}")))?;
    let loopback = matches!(
        url.host_str(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
    );
    if url.host_str().is_none()
        || (url.scheme() != "https" && !(loopback && url.scheme() == "http"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err(ControlError::invalid(
            "pairing origin must be an HTTPS origin (or HTTP loopback) without a path",
        ));
    }
    Ok(url.origin().ascii_serialization())
}

/// Formats `renoa://pair?origin=<url>&code=<token>` from a validated origin and
/// single-use pairing token.
///
/// # Errors
///
/// Returns [`ControlError`] when `origin` is not a valid pairing origin.
pub fn pairing_uri(origin: &str, token: &DevicePairingToken) -> Result<String, ControlError> {
    let canonical = parse_pairing_origin(origin)?;
    let mut uri = Url::parse("renoa://pair")
        .map_err(|error| ControlError::store(format!("pairing URI template failed: {error}")))?;
    uri.query_pairs_mut()
        .append_pair("origin", &canonical)
        .append_pair("code", token.expose());
    Ok(uri.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_pairing_origin_accepts_https_and_loopback_and_rejects_others() {
        assert_eq!(
            parse_pairing_origin("https://renoa.live").expect("https origin"),
            "https://renoa.live"
        );
        assert_eq!(
            parse_pairing_origin("https://RENOA.LIVE:443/").expect("canonicalized"),
            "https://renoa.live"
        );
        assert_eq!(
            parse_pairing_origin("https://box.ts.net:8443").expect("custom port"),
            "https://box.ts.net:8443"
        );
        assert_eq!(
            parse_pairing_origin("http://127.0.0.1:8080").expect("loopback http"),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            parse_pairing_origin("http://localhost:3000").expect("localhost http"),
            "http://localhost:3000"
        );
        for bad in [
            "http://renoa.live",
            "https://renoa.live/path",
            "https://renoa.live?x=1",
            "https://renoa.live#frag",
            "https://user:pass@renoa.live",
            "renoa://pair",
            "not-a-url",
        ] {
            assert!(parse_pairing_origin(bad).is_err(), "should reject {bad}");
        }
    }

    #[test]
    fn pairing_uri_round_trips_origin_and_code() {
        let token = DevicePairingToken::new("ab".repeat(32));
        let uri = pairing_uri("https://renoa.live/", &token).expect("pairing uri");
        assert!(uri.starts_with("renoa://pair?"), "{uri}");
        let parsed = Url::parse(&uri).expect("valid url");
        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("origin".to_owned(), "https://renoa.live".to_owned()),
                ("code".to_owned(), "ab".repeat(32)),
            ]
        );
    }

    #[test]
    fn qr_matrix_encodes_and_renders_square_grid_with_quiet_zone() {
        let token = DevicePairingToken::new("cd".repeat(32));
        let uri = pairing_uri("https://renoa.live", &token).expect("uri");
        let qr = QrMatrix::encode(&uri).expect("qr");
        assert!(qr.size >= 21, "unexpected size {}", qr.size);
        assert_eq!(qr.rows.len(), qr.size);
        for row in &qr.rows {
            assert_eq!(row.len(), qr.size);
            assert!(row.bytes().all(|b| b == b'0' || b == b'1'));
        }
        // Top-left 7x7 finder pattern starts with 7 dark modules.
        assert!(qr.rows[0].starts_with("1111111"));
        let plain = qr.render_terminal(false);
        assert!(!plain.contains('\x1b'));
        assert!(plain.lines().count() >= qr.size.div_ceil(2));
        let ansi = qr.render_terminal(true);
        assert!(ansi.contains("\x1b[107;30m"));
        assert!(ansi.contains("\x1b[0m"));
    }
}
