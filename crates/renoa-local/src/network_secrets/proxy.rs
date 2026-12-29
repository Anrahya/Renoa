//! Owned loopback selective-MITM egress proxy.

mod forward;
mod host;
mod io;
mod tunnel;

#[cfg(test)]
mod tests;

use std::{
    convert::Infallible,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::Duration,
};

use hyper::{
    Request, Response, StatusCode, body::Incoming, server::conn::http1, service::service_fn,
};
use hyper_util::rt::TokioIo;
use rustls::pki_types::CertificateDer;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use self::{
    forward::{
        ForwardRequest, ProxyBody, build_upstream_client, collect_body, forward, text_response,
    },
    host::TargetHost,
    io::{PrefixedIo, read_request_head, request_head_end},
};
use super::{
    NetworkSecretError,
    certs::{CertificateAuthority, remove_ca_bundle, write_ca_bundle},
    snapshot::SecretSnapshot,
};
use hyper::header;

const MAX_CONNECTIONS: usize = 64;
const MAX_REQUEST_BODY_BYTES: usize = 16 * 1024 * 1024;
const CONNECTION_HEAD_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug)]
pub(crate) struct ProxyInfo {
    pub(crate) address: SocketAddr,
    pub(crate) ca_bundle_path: PathBuf,
}

pub(crate) struct ProxyHandle {
    info: ProxyInfo,
    cancel: CancellationToken,
    join: JoinHandle<()>,
    #[cfg(test)]
    ca_cert_der: CertificateDer<'static>,
}

impl ProxyHandle {
    pub(crate) fn info(&self) -> ProxyInfo {
        self.info.clone()
    }

    #[cfg(test)]
    pub(crate) fn ca_cert_der(&self) -> CertificateDer<'static> {
        self.ca_cert_der.clone()
    }

    pub(crate) async fn shutdown(self) {
        let ca_bundle_path = self.info.ca_bundle_path.clone();
        self.cancel.cancel();
        if let Err(error) = self.join.await {
            log_task_join_failure("proxy_loop", &error);
        }
        remove_ca_bundle(&ca_bundle_path);
    }

    pub(crate) fn abort_and_cleanup(self) {
        let ca_bundle_path = self.info.ca_bundle_path.clone();
        self.cancel.cancel();
        self.join.abort();
        remove_ca_bundle(&ca_bundle_path);
    }
}

pub(crate) struct ProxyState {
    snapshot: Arc<RwLock<Arc<SecretSnapshot>>>,
    ca: Arc<CertificateAuthority>,
    upstream: reqwest::Client,
}

impl ProxyState {
    pub(crate) fn snapshot(&self) -> Result<Arc<SecretSnapshot>, NetworkSecretError> {
        self.snapshot
            .read()
            .map(|guard| Arc::clone(&guard))
            .map_err(|_| {
                NetworkSecretError::Proxy("network secrets snapshot lock was poisoned".to_owned())
            })
    }
}

pub(crate) fn start(
    snapshot: Arc<RwLock<Arc<SecretSnapshot>>>,
    state_directory: &Path,
) -> Result<ProxyHandle, NetworkSecretError> {
    start_with_roots(snapshot, state_directory, Vec::new())
}

#[cfg(test)]
pub(crate) fn start_for_test(
    snapshot: Arc<RwLock<Arc<SecretSnapshot>>>,
    state_directory: &Path,
    extra_upstream_roots: Vec<CertificateDer<'static>>,
) -> Result<ProxyHandle, NetworkSecretError> {
    start_with_roots(snapshot, state_directory, extra_upstream_roots)
}

fn start_with_roots(
    snapshot: Arc<RwLock<Arc<SecretSnapshot>>>,
    state_directory: &Path,
    extra_upstream_roots: Vec<CertificateDer<'static>>,
) -> Result<ProxyHandle, NetworkSecretError> {
    let runtime = tokio::runtime::Handle::try_current().map_err(|_| {
        NetworkSecretError::Proxy("network secrets proxy requires a Tokio runtime".to_owned())
    })?;
    let ca = Arc::new(CertificateAuthority::generate()?);
    let listener_std = std::net::TcpListener::bind("127.0.0.1:0").map_err(|error| {
        NetworkSecretError::Proxy(format!("cannot bind loopback proxy listener: {error}"))
    })?;
    listener_std.set_nonblocking(true).map_err(|error| {
        NetworkSecretError::Proxy(format!("cannot configure loopback proxy listener: {error}"))
    })?;
    let address = listener_std.local_addr().map_err(|error| {
        NetworkSecretError::Proxy(format!("cannot inspect loopback proxy address: {error}"))
    })?;
    let upstream = build_upstream_client(extra_upstream_roots)?;
    let ca_bundle_path = write_ca_bundle(state_directory, &ca)?;
    let listener = match TcpListener::from_std(listener_std) {
        Ok(listener) => listener,
        Err(error) => {
            remove_ca_bundle(&ca_bundle_path);
            return Err(NetworkSecretError::Proxy(format!(
                "cannot adopt loopback proxy listener: {error}"
            )));
        }
    };
    #[cfg(test)]
    let ca_cert_der = ca.cert_der();
    let state = Arc::new(ProxyState {
        snapshot,
        ca,
        upstream,
    });
    let cancel = CancellationToken::new();
    let loop_cancel = cancel.clone();
    let join = runtime.spawn(proxy_loop(listener, state, loop_cancel));
    Ok(ProxyHandle {
        info: ProxyInfo {
            address,
            ca_bundle_path,
        },
        cancel,
        join,
        #[cfg(test)]
        ca_cert_der,
    })
}

async fn proxy_loop(listener: TcpListener, state: Arc<ProxyState>, cancel: CancellationToken) {
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            joined = connections.join_next(), if !connections.is_empty() => {
                if let Some(Err(error)) = joined {
                    log_task_join_failure("proxy_connection", &error);
                }
            }
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let connection_state = Arc::clone(&state);
                let connection_cancel = cancel.child_token();
                connections.spawn(async move {
                    let _permit = permit;
                    handle_connection(stream, connection_state, connection_cancel).await;
                });
            }
        }
    }
    while let Some(joined) = connections.join_next().await {
        if let Err(error) = joined {
            log_task_join_failure("proxy_connection", &error);
        }
    }
}

fn log_task_join_failure(task: &'static str, error: &tokio::task::JoinError) {
    renoa_telemetry::event(
        "renoa.network_secrets",
        "warn",
        "proxy_task_join_failed",
        &serde_json::json!({ "task": task, "error": error.to_string() }),
    );
}

async fn handle_connection(
    mut stream: TcpStream,
    state: Arc<ProxyState>,
    cancel: CancellationToken,
) {
    let head = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        result = timeout(CONNECTION_HEAD_TIMEOUT, read_request_head(&mut stream)) => result,
    };
    let Ok(Ok(head)) = head else {
        let _ = write_closed_status(&mut stream, 400, "Bad Request").await;
        return;
    };
    let Some(header_end) = request_head_end(&head) else {
        let _ = write_closed_status(&mut stream, 400, "Bad Request").await;
        return;
    };
    let first_line = head[..header_end]
        .split(|byte| *byte == b'\r')
        .next()
        .unwrap_or_default();
    let mut parts = first_line.split(|byte| *byte == b' ');
    let method = parts.next();
    let target = parts.next();
    let version = parts.next();
    let version_ok = matches!(version, Some(value) if value == b"HTTP/1.1" || value == b"HTTP/1.0");
    if parts.next().is_some() || !version_ok {
        let _ = write_closed_status(&mut stream, 400, "Bad Request").await;
        return;
    }
    if method == Some(b"CONNECT") {
        let Some(target) = target.and_then(|bytes| std::str::from_utf8(bytes).ok()) else {
            let _ = write_closed_status(&mut stream, 400, "Bad Request").await;
            return;
        };
        let Ok((host, port)) = TargetHost::parse_connect_authority(target) else {
            let _ = write_closed_status(&mut stream, 400, "Bad Request").await;
            return;
        };
        let leftover = head[header_end..].to_vec();
        let Ok(snapshot) = state.snapshot() else {
            let _ = write_closed_status(&mut stream, 503, "Service Unavailable").await;
            return;
        };
        if snapshot.matches_host(&host.as_string()) {
            tunnel::mitm(stream, leftover, host, port, state, cancel).await;
        } else {
            tunnel::passthrough(stream, leftover, &host, port, &cancel).await;
        }
        return;
    }
    let io = PrefixedIo::new(head, stream);
    let service_state = Arc::clone(&state);
    let service_cancel = cancel.clone();
    let service = service_fn(move |request: Request<Incoming>| {
        let state = Arc::clone(&service_state);
        let cancel = service_cancel.clone();
        async move {
            let response = handle_plain_request(request, state, &cancel).await;
            Ok::<_, Infallible>(response)
        }
    });
    let connection = http1::Builder::new().serve_connection(TokioIo::new(io), service);
    tokio::select! {
        biased;
        () = cancel.cancelled() => {}
        _ = connection => {}
    }
}

async fn handle_plain_request(
    request: Request<Incoming>,
    state: Arc<ProxyState>,
    cancel: &CancellationToken,
) -> Response<ProxyBody> {
    if request.uri().scheme_str() != Some("http") {
        return text_response(
            StatusCode::BAD_REQUEST,
            "Plain HTTP proxy requests must use an absolute http:// URI.",
        );
    }
    let Some(uri_authority) = request.uri().authority() else {
        return text_response(
            StatusCode::BAD_REQUEST,
            "The request URI is missing its target host.",
        );
    };
    let Ok((uri_host, uri_port)) = TargetHost::parse_host_header(uri_authority.as_str()) else {
        return text_response(
            StatusCode::BAD_REQUEST,
            "The request URI target host is invalid.",
        );
    };
    let hosts: Vec<&hyper::header::HeaderValue> =
        request.headers().get_all(header::HOST).iter().collect();
    if hosts.len() != 1 {
        return text_response(
            StatusCode::BAD_REQUEST,
            "The request must carry exactly one Host header.",
        );
    }
    let Ok(host_text) = hosts[0].to_str() else {
        return text_response(StatusCode::BAD_REQUEST, "The Host header is invalid.");
    };
    let Ok((header_host, header_port)) = TargetHost::parse_host_header(host_text) else {
        return text_response(StatusCode::BAD_REQUEST, "The Host header is invalid.");
    };
    let uri_port = uri_port.unwrap_or(80);
    let header_port = header_port.unwrap_or(80);
    if uri_host != header_host || uri_port != header_port {
        return text_response(
            StatusCode::BAD_REQUEST,
            "The request URI host and Host header disagree.",
        );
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
        scheme: "http",
        target: &uri_host,
        port: uri_port,
        method: parts.method,
        headers: parts.headers,
        path_and_query: &path_and_query,
        body,
        cancel,
    })
    .await
}

async fn write_closed_status(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt as _;
    let response =
        format!("HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await
}
