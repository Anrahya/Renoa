//! CONNECT tunnels: raw TCP passthrough and selective TLS MITM.

use std::{convert::Infallible, fmt, sync::Arc, time::Duration};

use hyper::{
    Request, Response, StatusCode, body::Incoming, header, server::conn::http1, service::service_fn,
};
use hyper_util::rt::TokioIo;
use rustls::{
    ServerConfig,
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};
use tokio::{
    io::{AsyncWriteExt as _, copy_bidirectional},
    net::TcpStream,
};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

use super::{
    ProxyState,
    forward::{ForwardRequest, ProxyBody, collect_body, forward, text_response},
    host::TargetHost,
    io::PrefixedIo,
};
use crate::network_secrets::certs::CertificateAuthority;

const CONNECT_TARGET_TIMEOUT: Duration = Duration::from_secs(10);
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REQUEST_BODY_BYTES: usize = 16 * 1024 * 1024;
const CONNECT_ESTABLISHED: &[u8] = b"HTTP/1.1 200 Connection Established\r\n\r\n";

pub(crate) async fn passthrough(
    mut client: TcpStream,
    prefix: Vec<u8>,
    target: &TargetHost,
    port: u16,
    cancel: &CancellationToken,
) {
    let target_name = target.as_string();
    let connect = tokio::time::timeout(
        CONNECT_TARGET_TIMEOUT,
        TcpStream::connect((target_name.as_str(), port)),
    );
    let upstream = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        result = connect => result,
    };
    let Ok(Ok(mut upstream)) = upstream else {
        let _ = write_status(&mut client, 502, "Bad Gateway").await;
        return;
    };
    if write_established(&mut client).await.is_err() {
        return;
    }
    let mut client = PrefixedIo::new(prefix, client);
    tokio::select! {
        biased;
        () = cancel.cancelled() => {}
        copied = copy_bidirectional(&mut client, &mut upstream) => {
            let _ = copied;
        }
    }
}

pub(crate) async fn mitm(
    client: TcpStream,
    prefix: Vec<u8>,
    target: TargetHost,
    port: u16,
    state: Arc<ProxyState>,
    cancel: CancellationToken,
) {
    let mut client = client;
    if write_established(&mut client).await.is_err() {
        return;
    }
    let resolver = ExpectedHostResolver {
        expected: target.clone(),
        ca: Arc::clone(&state.ca),
    };
    let mut config = ServerConfig::builder()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(resolver));
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let stream = PrefixedIo::new(prefix, client);
    let accepted = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        result = tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(stream)) => result,
    };
    let Ok(Ok(tls_stream)) = accepted else {
        return;
    };
    let service_state = Arc::clone(&state);
    let service_target = target.clone();
    let service_cancel = cancel.clone();
    let service = service_fn(move |request: Request<Incoming>| {
        let state = Arc::clone(&service_state);
        let target = service_target.clone();
        let cancel = service_cancel.clone();
        async move {
            let response = handle_mitm_request(request, target, port, state, &cancel).await;
            Ok::<_, Infallible>(response)
        }
    });
    let connection = http1::Builder::new().serve_connection(TokioIo::new(tls_stream), service);
    tokio::select! {
        biased;
        () = cancel.cancelled() => {}
        _ = connection => {}
    }
}

async fn handle_mitm_request(
    request: Request<Incoming>,
    target: TargetHost,
    port: u16,
    state: Arc<ProxyState>,
    cancel: &CancellationToken,
) -> Response<ProxyBody> {
    let hosts: Vec<&hyper::header::HeaderValue> =
        request.headers().get_all(header::HOST).iter().collect();
    if hosts.len() != 1 {
        return text_response(
            StatusCode::FORBIDDEN,
            "The tunneled request must carry exactly one matching Host header.",
        );
    }
    let Ok(host_text) = hosts[0].to_str() else {
        return text_response(
            StatusCode::FORBIDDEN,
            "The tunneled Host header is invalid.",
        );
    };
    let Ok((host, header_port)) = TargetHost::parse_host_header(host_text) else {
        return text_response(
            StatusCode::FORBIDDEN,
            "The tunneled Host header is invalid.",
        );
    };
    if host != target || header_port.is_some_and(|value| value != port) {
        return text_response(
            StatusCode::FORBIDDEN,
            "The tunneled Host header does not match the CONNECT target.",
        );
    }
    if let Some(authority) = request.uri().authority() {
        let Ok((uri_host, uri_port)) = TargetHost::parse_host_header(authority.as_str()) else {
            return text_response(
                StatusCode::FORBIDDEN,
                "The tunneled request URI is invalid.",
            );
        };
        let default_port = match request.uri().scheme_str() {
            Some("http") => 80,
            _ => 443,
        };
        if uri_host != target || uri_port.unwrap_or(default_port) != port {
            return text_response(
                StatusCode::FORBIDDEN,
                "The tunneled request URI does not match the CONNECT target.",
            );
        }
    }
    let (parts, body) = request.into_parts();
    let Ok(body) = collect_body(body, MAX_REQUEST_BODY_BYTES).await else {
        return text_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            "The request body is too large.",
        );
    };
    let Ok(snapshot) = state.snapshot() else {
        return text_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "Network secrets are unavailable.",
        );
    };
    let path_and_query = parts
        .uri
        .path_and_query()
        .map_or("/", |value| value.as_str())
        .to_owned();
    forward(ForwardRequest {
        client: &state.upstream,
        snapshot: &snapshot,
        scheme: "https",
        target: &target,
        port,
        method: parts.method,
        headers: parts.headers,
        path_and_query: &path_and_query,
        body,
        cancel,
    })
    .await
}

struct ExpectedHostResolver {
    expected: TargetHost,
    ca: Arc<CertificateAuthority>,
}

impl fmt::Debug for ExpectedHostResolver {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExpectedHostResolver")
            .field("expected", &self.expected)
            .finish_non_exhaustive()
    }
}

impl ResolvesServerCert for ExpectedHostResolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        if !self.expected.sni_matches(client_hello.server_name()) {
            return None;
        }
        self.ca.leaf_for(&self.expected.as_string()).ok()
    }
}

async fn write_status(stream: &mut TcpStream, status: u16, reason: &str) -> std::io::Result<()> {
    let response =
        format!("HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await
}

async fn write_established(stream: &mut TcpStream) -> std::io::Result<()> {
    stream.write_all(CONNECT_ESTABLISHED).await?;
    stream.flush().await
}
