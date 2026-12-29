//! Upstream forwarding, placeholder swap, redirect refusal, and response scrub.

use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};

use bytes::Bytes;
use futures_util::{Stream, StreamExt as _, stream::BoxStream};
use http_body_util::{BodyExt as _, Full, StreamBody, combinators::UnsyncBoxBody};
use hyper::{
    Method, Response, StatusCode,
    body::{Frame, Incoming},
    header::{self, HeaderMap, HeaderName, HeaderValue},
};
use reqwest::{Client, redirect::Policy};
use rustls::{RootCertStore, pki_types::CertificateDer};
use tokio_util::sync::CancellationToken;

use super::host::TargetHost;
use crate::network_secrets::{
    NetworkSecretError,
    scrub::{StreamScrubber, percent_encode},
    snapshot::{SecretRecord, SecretSnapshot},
    validation::NetworkSecretAuthFormat,
};

pub(crate) type ProxyBody = UnsyncBoxBody<Bytes, io::Error>;

pub(crate) fn text_response(status: StatusCode, message: &str) -> Response<ProxyBody> {
    let mut response = Response::new(full_body(Bytes::from(message.to_owned())));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

fn full_body(bytes: Bytes) -> ProxyBody {
    Full::new(bytes)
        .map_err(|infallible| match infallible {})
        .boxed_unsync()
}

pub(crate) fn build_upstream_client(
    extra_roots: Vec<CertificateDer<'static>>,
) -> Result<Client, NetworkSecretError> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for cert in extra_roots {
        roots.add(cert).map_err(|_| {
            NetworkSecretError::Proxy("cannot trust upstream test certificate".to_owned())
        })?;
    }
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .tls_backend_preconfigured(config)
        .build()
        .map_err(|_| NetworkSecretError::Proxy("cannot build upstream TLS client".to_owned()))
}

pub(crate) async fn collect_body(body: Incoming, limit: usize) -> Result<Bytes, ()> {
    let collected = http_body_util::Limited::new(body, limit)
        .collect()
        .await
        .map_err(|_| ())?;
    Ok(collected.to_bytes())
}

pub(crate) struct ForwardRequest<'a> {
    pub(crate) client: &'a Client,
    pub(crate) snapshot: &'a SecretSnapshot,
    pub(crate) scheme: &'a str,
    pub(crate) target: &'a TargetHost,
    pub(crate) port: u16,
    pub(crate) method: Method,
    pub(crate) headers: HeaderMap,
    pub(crate) path_and_query: &'a str,
    pub(crate) body: Bytes,
    pub(crate) cancel: &'a CancellationToken,
}

pub(crate) async fn forward(request: ForwardRequest<'_>) -> Response<ProxyBody> {
    let ForwardRequest {
        client,
        snapshot,
        scheme,
        target,
        port,
        method,
        mut headers,
        path_and_query,
        body,
        cancel,
    } = request;
    let target_name = target.as_string();
    let matching = if scheme == "https" {
        snapshot.matching_secrets(&target_name)
    } else {
        Vec::new()
    };
    let (path, swapped) = apply_swaps(&matching, &mut headers, path_and_query);
    if swapped {
        headers.remove(header::ACCEPT_ENCODING);
        headers.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("identity"),
        );
    }
    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    let url = format!("{scheme}://{}:{port}{path}", target.as_url_host());
    let mut outgoing = HeaderMap::new();
    for (name, value) in &headers {
        if skip_request_header(name) {
            continue;
        }
        outgoing.append(name.clone(), value.clone());
    }
    let mut request = client.request(method, url).headers(outgoing);
    if !body.is_empty() {
        request = request.body(body);
    }
    let response = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            return text_response(StatusCode::SERVICE_UNAVAILABLE, "The proxy is stopping.");
        }
        result = request.send() => result,
    };
    let Ok(upstream) = response else {
        return text_response(StatusCode::BAD_GATEWAY, "Upstream request failed.");
    };
    if swapped && has_non_identity_encoding(upstream.headers()) {
        return text_response(
            StatusCode::BAD_GATEWAY,
            "refused compressed response for secret-injected request",
        );
    }
    let status =
        StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let scrubber = snapshot.scrubber();
    let mut response_headers = HeaderMap::new();
    for (name, value) in upstream.headers() {
        if skip_response_header(name) {
            continue;
        }
        let scrubbed_value = scrubber.scrub_bytes(value.as_bytes());
        if let Ok(value) = HeaderValue::from_bytes(&scrubbed_value) {
            response_headers.append(name.clone(), value);
        }
    }
    let upstream_stream: BoxStream<'static, reqwest::Result<Bytes>> =
        upstream.bytes_stream().boxed();
    let stream = ScrubbingStream {
        upstream: upstream_stream,
        scrubber: scrubber.stream_scrubber(),
        done: false,
        failed: false,
    };
    let body = StreamBody::new(stream).boxed_unsync();
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = response_headers;
    response
}

fn has_non_identity_encoding(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .any(|value| {
            value.to_str().map_or(true, |text| {
                text.split(',')
                    .map(str::trim)
                    .filter(|token| !token.is_empty())
                    .any(|token| !token.eq_ignore_ascii_case("identity"))
            })
        })
}

fn apply_swaps(
    secrets: &[&SecretRecord],
    headers: &mut HeaderMap,
    path_and_query: &str,
) -> (String, bool) {
    let mut path = path_and_query.to_owned();
    let mut swapped = false;
    for secret in secrets {
        match &secret.auth_format {
            NetworkSecretAuthFormat::Bearer => {
                swapped |= swap_auth_header(headers, "Bearer", secret);
            }
            NetworkSecretAuthFormat::Basic => {
                swapped |= swap_auth_header(headers, "Basic", secret);
            }
            NetworkSecretAuthFormat::Header { header_name } => {
                swapped |= swap_named_header(headers, header_name, secret);
            }
            NetworkSecretAuthFormat::Query { query_param } => {
                let (updated, changed) = swap_query(&path, query_param, secret);
                path = updated;
                swapped |= changed;
            }
        }
    }
    (path, swapped)
}

fn swap_auth_header(headers: &mut HeaderMap, prefix: &str, secret: &SecretRecord) -> bool {
    let placeholder = format!("{prefix} {}", secret.placeholder_value);
    let replacement = format!("{prefix} {}", secret.secret_value.expose());
    swap_header_where(headers, &header::AUTHORIZATION, |value| {
        (value == placeholder.as_bytes()).then(|| replacement.clone())
    })
}

fn swap_named_header(headers: &mut HeaderMap, header_name: &str, secret: &SecretRecord) -> bool {
    let Ok(name) = HeaderName::from_bytes(header_name.as_bytes()) else {
        return false;
    };
    let replacement = secret.secret_value.expose().to_owned();
    swap_header_where(headers, &name, |value| {
        (value == secret.placeholder_value.as_bytes()).then(|| replacement.clone())
    })
}

fn swap_header_where(
    headers: &mut HeaderMap,
    name: &HeaderName,
    mut replacement: impl FnMut(&[u8]) -> Option<String>,
) -> bool {
    let values: Vec<HeaderValue> = headers.get_all(name).iter().cloned().collect();
    if values.is_empty() {
        return false;
    }
    let mut changed = false;
    let mut updated = Vec::with_capacity(values.len());
    for value in values {
        if let Some(text) = replacement(value.as_bytes())
            && let Ok(new_value) = HeaderValue::from_str(&text)
        {
            updated.push(new_value);
            changed = true;
            continue;
        }
        updated.push(value);
    }
    if changed {
        headers.remove(name);
        for value in updated {
            headers.append(name.clone(), value);
        }
    }
    changed
}

fn swap_query(path_and_query: &str, param: &str, secret: &SecretRecord) -> (String, bool) {
    let Some((path, query)) = path_and_query.split_once('?') else {
        return (path_and_query.to_owned(), false);
    };
    let encoded_secret = percent_encode(secret.secret_value.expose());
    let mut changed = false;
    let parts: Vec<String> = query
        .split('&')
        .map(|pair| {
            if let Some((name, value)) = pair.split_once('=')
                && name == param
                && value == secret.placeholder_value
            {
                changed = true;
                return format!("{name}={encoded_secret}");
            }
            pair.to_owned()
        })
        .collect();
    if changed {
        (format!("{path}?{}", parts.join("&")), true)
    } else {
        (path_and_query.to_owned(), false)
    }
}

fn skip_request_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "keep-alive"
            | "proxy-connection"
            | "proxy-authorization"
            | "proxy-authenticate"
            | "te"
            | "trailer"
            | "upgrade"
    )
}

fn skip_response_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "content-length"
            | "transfer-encoding"
            | "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "upgrade"
    )
}

struct ScrubbingStream {
    upstream: BoxStream<'static, reqwest::Result<Bytes>>,
    scrubber: StreamScrubber,
    done: bool,
    failed: bool,
}

impl Stream for ScrubbingStream {
    type Item = Result<Frame<Bytes>, io::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            if this.failed {
                return Poll::Ready(None);
            }
            if this.done {
                let remaining = this.scrubber.finish();
                if remaining.is_empty() {
                    return Poll::Ready(None);
                }
                return Poll::Ready(Some(Ok(Frame::data(Bytes::from(remaining)))));
            }
            match this.upstream.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(chunk))) => {
                    let scrubbed = this.scrubber.push(&chunk);
                    if scrubbed.is_empty() {
                        continue;
                    }
                    return Poll::Ready(Some(Ok(Frame::data(Bytes::from(scrubbed)))));
                }
                Poll::Ready(Some(Err(_))) => {
                    this.failed = true;
                    return Poll::Ready(Some(Err(io::Error::other(
                        "upstream response body failed",
                    ))));
                }
                Poll::Ready(None) => {
                    this.done = true;
                }
            }
        }
    }
}
