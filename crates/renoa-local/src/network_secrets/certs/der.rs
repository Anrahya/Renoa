//! Minimal DER encoding for the ephemeral X.509 certificates.

use base64::Engine as _;

pub(super) const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
pub(super) const OID_COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
pub(super) const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];
pub(super) const OID_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];
pub(super) const OID_EXT_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25];
pub(super) const OID_SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];
pub(super) const OID_SUBJECT_KEY_ID: &[u8] = &[0x55, 0x1d, 0x0e];
pub(super) const OID_AUTHORITY_KEY_ID: &[u8] = &[0x55, 0x1d, 0x23];
const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_PRIME256V1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const CLOCK_SKEW_SECONDS: i64 = 5 * 60;

pub(super) fn tbs_certificate(
    serial: &[u8],
    issuer: Vec<u8>,
    subject: Vec<u8>,
    validity: Vec<u8>,
    spki: Vec<u8>,
    extensions: &[u8],
) -> Vec<u8> {
    sequence(&[
        tlv(0xa0, &tlv(0x02, &[0x02])),
        tlv(0x02, serial),
        algorithm_identifier(),
        issuer,
        validity,
        subject,
        spki,
        tlv(0xa3, extensions),
    ])
}

pub(super) fn signed_certificate(tbs: &[u8], signature: &[u8]) -> Vec<u8> {
    let mut bit_string = Vec::with_capacity(1 + signature.len());
    bit_string.push(0);
    bit_string.extend_from_slice(signature);
    sequence(&[tbs.to_vec(), algorithm_identifier(), tlv(0x03, &bit_string)])
}

fn algorithm_identifier() -> Vec<u8> {
    sequence(&[oid(OID_ECDSA_SHA256)])
}

pub(super) fn subject_public_key_info(public_key: &[u8]) -> Vec<u8> {
    sequence(&[
        sequence(&[oid(OID_EC_PUBLIC_KEY), oid(OID_PRIME256V1)]),
        tlv(0x03, &bit_string_bytes(public_key)),
    ])
}

fn bit_string_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut content = Vec::with_capacity(bytes.len() + 1);
    content.push(0);
    content.extend_from_slice(bytes);
    content
}

pub(super) fn name_der(common_name: &str) -> Vec<u8> {
    sequence(&[tlv(
        0x31,
        &sequence(&[oid(OID_COMMON_NAME), tlv(0x0c, common_name.as_bytes())]),
    )])
}

pub(super) fn validity(now: i64, not_after: i64) -> Vec<u8> {
    let not_before = encode_time(now.saturating_sub(CLOCK_SKEW_SECONDS));
    let not_after = encode_time(not_after);
    sequence(&[not_before, not_after])
}

/// Encodes one X.509 `Time`: `UTCTime` through 2049 and `GeneralizedTime` after.
pub(super) fn encode_time(unix_seconds: i64) -> Vec<u8> {
    let days = unix_seconds.div_euclid(86_400);
    let seconds_of_day = unix_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;
    if (1950..=2049).contains(&year) {
        let text = format!(
            "{:02}{month:02}{day:02}{hour:02}{minute:02}{second:02}Z",
            year % 100
        );
        tlv(0x17, text.as_bytes())
    } else {
        let text = format!("{year:04}{month:02}{day:02}{hour:02}{minute:02}{second:02}Z");
        tlv(0x18, text.as_bytes())
    }
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

pub(super) fn basic_constraints(is_ca: bool) -> Vec<u8> {
    if is_ca {
        sequence(&[tlv(0x01, &[0xff]), tlv(0x02, &[0x00])])
    } else {
        sequence(&[])
    }
}

pub(super) fn key_usage(bits: &[u8]) -> Vec<u8> {
    tlv(0x03, bits)
}

pub(super) fn octet_string(bytes: &[u8]) -> Vec<u8> {
    tlv(0x04, bytes)
}

pub(super) fn authority_key_identifier(key_id: &[u8; 20]) -> Vec<u8> {
    sequence(&[tlv(0x80, key_id)])
}

pub(super) fn extensions_sequence(extensions: impl IntoIterator<Item = Vec<u8>>) -> Vec<u8> {
    let parts: Vec<Vec<u8>> = extensions.into_iter().collect();
    sequence(&parts)
}

pub(super) fn extension(oid_bytes: &[u8], critical: bool, value: &[u8]) -> Vec<u8> {
    let mut parts = vec![oid(oid_bytes)];
    if critical {
        parts.push(tlv(0x01, &[0xff]));
    }
    parts.push(octet_string(value));
    sequence(&parts)
}

fn oid(bytes: &[u8]) -> Vec<u8> {
    tlv(0x06, bytes)
}

pub(super) fn sequence(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut content = Vec::new();
    for part in parts {
        content.extend_from_slice(part);
    }
    tlv(0x30, &content)
}

pub(super) fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut encoded = Vec::with_capacity(content.len() + 6);
    encoded.push(tag);
    encode_length(content.len(), &mut encoded);
    encoded.extend_from_slice(content);
    encoded
}

fn encode_length(length: usize, output: &mut Vec<u8>) {
    if let Ok(short) = u8::try_from(length)
        && short < 0x80
    {
        output.push(short);
        return;
    }
    let mut bytes = Vec::new();
    let mut remaining = length;
    while remaining > 0 {
        let Ok(byte) = u8::try_from(remaining & 0xff) else {
            return;
        };
        bytes.push(byte);
        remaining >>= 8;
    }
    bytes.reverse();
    let Ok(count) = u8::try_from(bytes.len()) else {
        return;
    };
    output.push(0x80 | count);
    output.extend_from_slice(&bytes);
}

pub(super) fn pem_encode(der: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(der);
    let mut pem = String::with_capacity(encoded.len() + 64);
    pem.push_str("-----BEGIN CERTIFICATE-----\n");
    for chunk in encoded.as_bytes().chunks(64) {
        for byte in chunk {
            pem.push(char::from(*byte));
        }
        pem.push('\n');
    }
    pem.push_str("-----END CERTIFICATE-----\n");
    pem
}
