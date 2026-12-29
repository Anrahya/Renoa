//! Strict HTTP authority, Host header, and TLS SNI host parsing for the proxy.

use std::net::IpAddr;

use crate::network_secrets::validation::is_valid_dns_hostname;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TargetHost {
    Domain(String),
    Ip(IpAddr),
}

impl TargetHost {
    pub(crate) fn parse_host_literal(input: &str) -> Result<Self, &'static str> {
        if input.is_empty() || input.bytes().any(|byte| byte <= 0x20 || byte == 0x7f) {
            return Err("host is empty or contains whitespace or control characters");
        }
        if let Some(inner) = input.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            return inner
                .parse::<IpAddr>()
                .map(Self::Ip)
                .map_err(|_| "bracketed host is not an IP literal");
        }
        if let Ok(address) = input.parse::<IpAddr>() {
            return Ok(Self::Ip(address));
        }
        let lower = input.to_ascii_lowercase();
        if !is_valid_dns_hostname(&lower) {
            return Err("host is not a valid DNS name or IP literal");
        }
        Ok(Self::Domain(lower))
    }

    pub(crate) fn parse_connect_authority(input: &str) -> Result<(Self, u16), &'static str> {
        let (host, port) = parse_authority(input)?;
        let Some(port) = port else {
            return Err("CONNECT target must include a port");
        };
        Ok((host, port))
    }

    pub(crate) fn parse_host_header(input: &str) -> Result<(Self, Option<u16>), &'static str> {
        parse_authority(input)
    }

    pub(crate) fn as_string(&self) -> String {
        match self {
            Self::Domain(domain) => domain.clone(),
            Self::Ip(address) => address.to_string(),
        }
    }

    pub(crate) fn as_url_host(&self) -> String {
        match self {
            Self::Domain(domain) => domain.clone(),
            Self::Ip(IpAddr::V4(address)) => address.to_string(),
            Self::Ip(IpAddr::V6(address)) => format!("[{address}]"),
        }
    }

    pub(crate) fn sni_matches(&self, server_name: Option<&str>) -> bool {
        match self {
            Self::Domain(domain) => {
                server_name.is_some_and(|name| name.eq_ignore_ascii_case(domain))
            }
            Self::Ip(address) => match server_name {
                None => true,
                Some(name) => {
                    name.eq_ignore_ascii_case(&address.to_string())
                        || name
                            .parse::<IpAddr>()
                            .is_ok_and(|parsed| parsed == *address)
                }
            },
        }
    }
}

fn parse_authority(input: &str) -> Result<(TargetHost, Option<u16>), &'static str> {
    if input.is_empty() || input.bytes().any(|byte| byte <= 0x20 || byte == 0x7f) {
        return Err("authority is empty or contains whitespace or control characters");
    }
    if let Some(rest) = input.strip_prefix('[') {
        let Some(close) = rest.find(']') else {
            return Err("bracketed IPv6 authority is missing ']'");
        };
        let inner = &rest[..close];
        let address = inner
            .parse::<IpAddr>()
            .map_err(|_| "bracketed host is not an IP literal")?;
        let suffix = &rest[close + 1..];
        let port = if suffix.is_empty() {
            None
        } else {
            let port_text = suffix
                .strip_prefix(':')
                .ok_or("unexpected characters after bracketed host")?;
            Some(parse_port(port_text)?)
        };
        return Ok((TargetHost::Ip(address), port));
    }
    if let Ok(address) = input.parse::<IpAddr>() {
        return Ok((TargetHost::Ip(address), None));
    }
    let colon_count = input.bytes().filter(|byte| *byte == b':').count();
    match colon_count {
        0 => Ok((TargetHost::parse_host_literal(input)?, None)),
        1 => {
            let (host, port_text) = input
                .split_once(':')
                .ok_or("authority is missing its port")?;
            Ok((
                TargetHost::parse_host_literal(host)?,
                Some(parse_port(port_text)?),
            ))
        }
        _ => Err("unbracketed IPv6 authority is not supported"),
    }
}

fn parse_port(text: &str) -> Result<u16, &'static str> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("port must be numeric");
    }
    let port = text.parse::<u16>().map_err(|_| "port is out of range")?;
    if port == 0 {
        return Err("port must be between 1 and 65535");
    }
    Ok(port)
}
