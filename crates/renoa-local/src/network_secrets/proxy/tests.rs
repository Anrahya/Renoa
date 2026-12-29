use std::{
    convert::Infallible,
    net::SocketAddr,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::{
    Request, Response, StatusCode,
    body::Incoming,
    header::{HeaderMap, HeaderName, HeaderValue},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as RustlsError, RootCertStore, ServerConfig,
    SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, ServerName, UnixTime},
    sign::SingleCertAndKey,
};
use tempfile::tempdir;
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::start_for_test;
use crate::network_secrets::{
    NetworkSecretAuthFormat,
    certs::CertificateAuthority,
    scrub::percent_encode,
    snapshot::{SecretRecord, SecretSnapshot},
    validation::RedactedSecret,
};

const PLACEHOLDER_BEARER: &str = "renoa_secret_11111111111111111111111111111111";
const PLACEHOLDER_HEADER: &str = "renoa_secret_22222222222222222222222222222222";
const PLACEHOLDER_QUERY: &str = "renoa_secret_33333333333333333333333333333333";
const PLACEHOLDER_BASIC: &str = "renoa_secret_44444444444444444444444444444444";
const REAL_BEARER: &str = "real-bearer-secret-value";
const REAL_HEADER: &str = "real-header-secret-value";
const REAL_QUERY: &str = "real-query-secret-value";
const REAL_BASIC: &str = "real-basic-secret-value";

fn secret(
    hosts: &[&str],
    auth_format: NetworkSecretAuthFormat,
    placeholder: &str,
    value: &str,
    env: &str,
) -> SecretRecord {
    SecretRecord {
        id: Uuid::new_v4(),
        operation_id: Uuid::new_v4(),
        name: "test".to_owned(),
        secret_value: RedactedSecret::new(value.to_owned()),
        allowed_hosts: hosts.iter().map(|host| (*host).to_owned()).collect(),
        auth_format,
        placeholder_env_var: env.to_owned(),
        placeholder_value: placeholder.to_owned(),
        created_at_ms: 0,
        updated_at_ms: 0,
    }
}

fn bearer_header_query_secrets() -> Vec<SecretRecord> {
    vec![
        secret(
            &["localhost"],
            NetworkSecretAuthFormat::Bearer,
            PLACEHOLDER_BEARER,
            REAL_BEARER,
            "BEARER_KEY",
        ),
        secret(
            &["localhost"],
            NetworkSecretAuthFormat::Header {
                header_name: "x-api-key".to_owned(),
            },
            PLACEHOLDER_HEADER,
            REAL_HEADER,
            "HEADER_KEY",
        ),
        secret(
            &["localhost"],
            NetworkSecretAuthFormat::Query {
                query_param: "api_key".to_owned(),
            },
            PLACEHOLDER_QUERY,
            REAL_QUERY,
            "QUERY_KEY",
        ),
    ]
}

fn snapshot(items: Vec<SecretRecord>) -> Arc<RwLock<Arc<SecretSnapshot>>> {
    Arc::new(RwLock::new(Arc::new(SecretSnapshot::from_records(items))))
}

#[derive(Clone)]
struct CapturedRequest {
    method: String,
    uri: String,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl CapturedRequest {
    fn header(&self, name: &str) -> Option<String> {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    }
}

struct UpstreamResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl UpstreamResponse {
    fn text(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        }
    }
}

struct UpstreamServer {
    address: SocketAddr,
    requests: Arc<Mutex<Vec<CapturedRequest>>>,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

impl UpstreamServer {
    async fn start(
        tls: Option<Arc<ServerConfig>>,
        handler: impl Fn(&CapturedRequest) -> UpstreamResponse + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind upstream");
        let address = listener.local_addr().expect("upstream address");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let handler: Arc<dyn Fn(&CapturedRequest) -> UpstreamResponse + Send + Sync> =
            Arc::new(handler);
        let cancel = CancellationToken::new();
        let loop_cancel = cancel.clone();
        let loop_requests = Arc::clone(&requests);
        let task = tokio::spawn(async move {
            let acceptor = tls.map(TlsAcceptor::from);
            loop {
                let accepted = tokio::select! {
                    biased;
                    () = loop_cancel.cancelled() => break,
                    accepted = listener.accept() => accepted,
                };
                let Ok((stream, _)) = accepted else {
                    continue;
                };
                let acceptor = acceptor.clone();
                let requests = Arc::clone(&loop_requests);
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let service = service_fn(move |request: Request<Incoming>| {
                        let requests = Arc::clone(&requests);
                        let handler = Arc::clone(&handler);
                        async move {
                            let method = request.method().to_string();
                            let uri = request.uri().to_string();
                            let headers = request.headers().clone();
                            let body = request
                                .into_body()
                                .collect()
                                .await
                                .map(|collected| collected.to_bytes().to_vec())
                                .unwrap_or_default();
                            let captured = CapturedRequest {
                                method,
                                uri,
                                headers,
                                body,
                            };
                            requests.lock().expect("requests").push(captured.clone());
                            let response = handler(&captured);
                            let mut out = Response::new(Full::new(Bytes::from(response.body)));
                            *out.status_mut() =
                                StatusCode::from_u16(response.status).expect("status");
                            for (name, value) in response.headers {
                                out.headers_mut().append(
                                    HeaderName::from_bytes(name.as_bytes()).expect("header name"),
                                    HeaderValue::from_str(&value).expect("header value"),
                                );
                            }
                            Ok::<_, Infallible>(out)
                        }
                    });
                    if let Some(acceptor) = acceptor {
                        let Ok(tls) = acceptor.accept(stream).await else {
                            return;
                        };
                        let _ = http1::Builder::new()
                            .serve_connection(TokioIo::new(tls), service)
                            .await;
                    } else {
                        let _ = http1::Builder::new()
                            .serve_connection(TokioIo::new(stream), service)
                            .await;
                    }
                });
            }
        });
        Self {
            address,
            requests,
            cancel,
            task,
        }
    }

    fn request_count(&self) -> usize {
        self.requests.lock().expect("requests").len()
    }

    fn recorded(&self) -> Vec<CapturedRequest> {
        self.requests.lock().expect("requests").clone()
    }

    async fn close(self) {
        self.cancel.cancel();
        let _ = self.task.await;
    }
}

fn server_config(ca: &CertificateAuthority, host: &str) -> Arc<ServerConfig> {
    let leaf = ca.leaf_for(host).expect("leaf");
    let mut config = ServerConfig::builder()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(SingleCertAndKey::from(leaf)));
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Arc::new(config)
}

fn client_config(ca: CertificateDer<'static>) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(ca).expect("trust CA");
    Arc::new(
        ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

fn state_directory(root: &std::path::Path) -> std::path::PathBuf {
    let state = root.join("state");
    std::fs::create_dir_all(&state).expect("state dir");
    state
}

async fn connect_tunnel(proxy: SocketAddr, authority: &str) -> TcpStream {
    let mut stream = TcpStream::connect(proxy).await.expect("connect proxy");
    let request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write CONNECT");
    stream.flush().await.expect("flush CONNECT");
    let mut response = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        stream
            .read_exact(&mut byte)
            .await
            .expect("read CONNECT reply");
        response.push(byte[0]);
        if response.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&response);
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    stream
}

async fn tls_over_tunnel(
    proxy: SocketAddr,
    authority: &str,
    server_name: &str,
    ca: CertificateDer<'static>,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, std::io::Error> {
    let stream = connect_tunnel(proxy, authority).await;
    let connector = TlsConnector::from(client_config(ca));
    let name = ServerName::try_from(server_name.to_owned()).expect("server name");
    tokio::time::timeout(Duration::from_secs(5), connector.connect(name, stream))
        .await
        .expect("TLS timeout")
}

#[derive(Debug)]
struct AcceptAnyServerCert;

impl ServerCertVerifier for AcceptAnyServerCert {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP256_SHA256]
    }
}

async fn tls_over_tunnel_unverified(
    proxy: SocketAddr,
    authority: &str,
    server_name: ServerName<'static>,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, std::io::Error> {
    let stream = connect_tunnel(proxy, authority).await;
    let config = ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAnyServerCert))
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    tokio::time::timeout(
        Duration::from_secs(5),
        connector.connect(server_name, stream),
    )
    .await
    .expect("TLS timeout")
}

async fn read_response_line<S: AsyncRead + Unpin>(stream: &mut S) -> String {
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        stream.read_exact(&mut byte).await.expect("read line");
        line.push(byte[0]);
        if line.ends_with(b"\r\n") {
            break;
        }
    }
    String::from_utf8_lossy(&line)
        .trim_end_matches("\r\n")
        .to_owned()
}

async fn read_http_response<S: AsyncRead + Unpin>(stream: &mut S) -> (u16, String) {
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        stream
            .read_exact(&mut byte)
            .await
            .expect("read response head");
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let head_text = String::from_utf8_lossy(&head).into_owned();
    let mut lines = head_text.split("\r\n");
    let status = lines
        .next()
        .expect("status line")
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse::<u16>()
        .expect("numeric status");
    let mut content_length = None;
    let mut chunked = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            if name == "content-length" {
                content_length = Some(value.parse::<usize>().expect("content length"));
            }
            if name == "transfer-encoding"
                && value
                    .split(',')
                    .any(|token| token.trim().eq_ignore_ascii_case("chunked"))
            {
                chunked = true;
            }
        }
    }
    let mut body = Vec::new();
    if chunked {
        loop {
            let line = read_response_line(stream).await;
            let size_text = line.split(';').next().unwrap_or("");
            let size = usize::from_str_radix(size_text.trim(), 16).expect("chunk size");
            if size == 0 {
                while !read_response_line(stream).await.is_empty() {}
                break;
            }
            let mut chunk = vec![0_u8; size + 2];
            stream.read_exact(&mut chunk).await.expect("chunk data");
            body.extend_from_slice(&chunk[..size]);
        }
    } else if let Some(length) = content_length {
        body.resize(length, 0);
        stream.read_exact(&mut body).await.expect("response body");
    }
    (status, String::from_utf8_lossy(&body).into_owned())
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(mut stream: S, request: &[u8]) -> Vec<u8> {
    stream.write_all(request).await.expect("write request");
    stream.flush().await.expect("flush request");
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("response timeout")
        .expect("read response");
    response
}

async fn plain_proxy_exchange(proxy: SocketAddr, request: &[u8]) -> Vec<u8> {
    let stream = TcpStream::connect(proxy).await.expect("connect proxy");
    exchange(stream, request).await
}

fn response_status(response: &[u8]) -> u16 {
    let text = String::from_utf8_lossy(response);
    text.lines()
        .next()
        .expect("status line")
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status")
}

fn response_text(response: &[u8]) -> String {
    String::from_utf8_lossy(response).into_owned()
}

#[tokio::test]
async fn plain_http_never_swaps_placeholders_even_for_allowed_hosts() {
    let root = tempdir().expect("root");
    let upstream = UpstreamServer::start(None, |_| UpstreamResponse::text(200, "ok")).await;
    let port = upstream.address.port();
    let proxy = start_for_test(
        snapshot(bearer_header_query_secrets()),
        &state_directory(root.path()),
        Vec::new(),
    )
    .expect("start proxy");

    let allowed = format!(
        "GET http://localhost:{port}/v1/data?api_key={PLACEHOLDER_QUERY}&other=1 HTTP/1.1\r\n\
Host: localhost:{port}\r\n\
Authorization: Bearer {PLACEHOLDER_BEARER}\r\n\
X-Api-Key: {PLACEHOLDER_HEADER}\r\n\
Connection: close\r\n\r\n"
    );
    let response = plain_proxy_exchange(proxy.info().address, allowed.as_bytes()).await;
    assert_eq!(response_status(&response), 200);
    let recorded = upstream.recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].method, "GET");
    assert!(recorded[0].body.is_empty());
    assert_eq!(
        recorded[0].header("authorization").as_deref(),
        Some(format!("Bearer {PLACEHOLDER_BEARER}").as_str())
    );
    assert_eq!(
        recorded[0].header("x-api-key").as_deref(),
        Some(PLACEHOLDER_HEADER)
    );
    assert!(
        recorded[0]
            .uri
            .contains(&format!("api_key={PLACEHOLDER_QUERY}&other=1")),
        "{}",
        recorded[0].uri
    );
    assert!(!recorded[0].uri.contains(REAL_QUERY));

    let disallowed = format!(
        "GET http://127.0.0.1:{port}/v1/data?api_key={PLACEHOLDER_QUERY} HTTP/1.1\r\n\
Host: 127.0.0.1:{port}\r\n\
Authorization: Bearer {PLACEHOLDER_BEARER}\r\n\
X-Api-Key: {PLACEHOLDER_HEADER}\r\n\
Connection: close\r\n\r\n"
    );
    let response = plain_proxy_exchange(proxy.info().address, disallowed.as_bytes()).await;
    assert_eq!(response_status(&response), 200);
    let recorded = upstream.recorded();
    assert_eq!(recorded.len(), 2);
    assert_eq!(
        recorded[1].header("authorization").as_deref(),
        Some(format!("Bearer {PLACEHOLDER_BEARER}").as_str())
    );
    assert_eq!(
        recorded[1].header("x-api-key").as_deref(),
        Some(PLACEHOLDER_HEADER)
    );
    assert!(
        recorded[1]
            .uri
            .contains(&format!("api_key={PLACEHOLDER_QUERY}")),
        "{}",
        recorded[1].uri
    );

    let mismatch = format!(
        "GET http://localhost:{port}/v1/data HTTP/1.1\r\n\
Host: 127.0.0.1:{port}\r\n\
Connection: close\r\n\r\n"
    );
    let response = plain_proxy_exchange(proxy.info().address, mismatch.as_bytes()).await;
    assert_eq!(response_status(&response), 400);
    assert_eq!(upstream.request_count(), 2);

    proxy.shutdown().await;
    upstream.close().await;
}

#[tokio::test]
async fn plain_http_never_swaps_basic_authorization() {
    let root = tempdir().expect("root");
    let upstream = UpstreamServer::start(None, |_| UpstreamResponse::text(200, "ok")).await;
    let port = upstream.address.port();
    let proxy = start_for_test(
        snapshot(vec![secret(
            &["localhost"],
            NetworkSecretAuthFormat::Basic,
            PLACEHOLDER_BASIC,
            REAL_BASIC,
            "BASIC_KEY",
        )]),
        &state_directory(root.path()),
        Vec::new(),
    )
    .expect("start proxy");
    let request = format!(
        "GET http://localhost:{port}/basic HTTP/1.1\r\n\
Host: localhost:{port}\r\n\
Authorization: Basic {PLACEHOLDER_BASIC}\r\n\
Connection: close\r\n\r\n"
    );
    let response = plain_proxy_exchange(proxy.info().address, request.as_bytes()).await;
    assert_eq!(response_status(&response), 200);
    let recorded = upstream.recorded();
    assert_eq!(
        recorded[0].header("authorization").as_deref(),
        Some(format!("Basic {PLACEHOLDER_BASIC}").as_str())
    );
    assert!(
        !recorded[0]
            .header("authorization")
            .unwrap()
            .contains(REAL_BASIC)
    );
    proxy.shutdown().await;
    upstream.close().await;
}

#[tokio::test]
async fn https_mitm_allowed_host_swaps_secret_and_scrubs_echoed_body_and_headers() {
    let root = tempdir().expect("root");
    let upstream_ca = CertificateAuthority::generate().expect("upstream CA");
    let upstream =
        UpstreamServer::start(Some(server_config(&upstream_ca, "localhost")), |request| {
            let auth = request.header("authorization").unwrap_or_default();
            let api_key = request.header("x-api-key").unwrap_or_default();
            let mut response = UpstreamResponse::text(
                200,
                &format!("auth={auth}; key={api_key}; uri={}", request.uri),
            );
            response
                .headers
                .push(("x-leaked-secret".to_owned(), REAL_BEARER.to_owned()));
            response
        })
        .await;
    let port = upstream.address.port();
    let proxy = start_for_test(
        snapshot(bearer_header_query_secrets()),
        &state_directory(root.path()),
        vec![upstream_ca.cert_der()],
    )
    .expect("start proxy");
    let tls = tls_over_tunnel(
        proxy.info().address,
        &format!("localhost:{port}"),
        "localhost",
        proxy.ca_cert_der(),
    )
    .await
    .expect("TLS through MITM");
    let request = format!(
        "GET /secure?api_key={PLACEHOLDER_QUERY}&leak={PLACEHOLDER_BEARER} HTTP/1.1\r\n\
Host: localhost:{port}\r\n\
Authorization: Bearer {PLACEHOLDER_BEARER}\r\n\
X-Api-Key: {PLACEHOLDER_HEADER}\r\n\
X-Leak: {PLACEHOLDER_BEARER}\r\n\
Accept-Encoding: gzip\r\n\
Connection: close\r\n\r\n"
    );
    let response = exchange(tls, request.as_bytes()).await;
    assert_eq!(response_status(&response), 200);
    let recorded = upstream.recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].header("authorization").as_deref(),
        Some(format!("Bearer {REAL_BEARER}").as_str())
    );
    assert_eq!(
        recorded[0].header("x-api-key").as_deref(),
        Some(REAL_HEADER)
    );
    assert!(
        recorded[0].uri.contains(&format!("api_key={REAL_QUERY}")),
        "{}",
        recorded[0].uri
    );
    assert_eq!(
        recorded[0].header("accept-encoding").as_deref(),
        Some("identity")
    );
    assert_eq!(
        recorded[0].header("x-leak").as_deref(),
        Some(PLACEHOLDER_BEARER)
    );
    assert!(
        recorded[0]
            .uri
            .contains(&format!("leak={PLACEHOLDER_BEARER}")),
        "{}",
        recorded[0].uri
    );
    let text = response_text(&response);
    for secret in [REAL_BEARER, REAL_HEADER, REAL_QUERY] {
        assert!(!text.contains(secret), "response leaked {secret}: {text}");
    }
    assert!(text.contains("[REDACTED]"), "{text}");

    proxy.shutdown().await;
    upstream.close().await;
}

#[tokio::test]
async fn https_connect_redirect_is_returned_directly_without_following_to_a_disallowed_host() {
    let root = tempdir().expect("root");
    let upstream_ca = CertificateAuthority::generate().expect("upstream CA");
    let redirect_target = Arc::new(Mutex::new(String::new()));
    let target_for_handler = Arc::clone(&redirect_target);
    let upstream = UpstreamServer::start(
        Some(server_config(&upstream_ca, "localhost")),
        move |request| {
            if request.uri.starts_with("/start") {
                let mut response = UpstreamResponse::text(302, "redirect");
                response.headers.push((
                    "location".to_owned(),
                    target_for_handler.lock().expect("target").clone(),
                ));
                response
            } else {
                UpstreamResponse::text(200, "should-not-be-reached")
            }
        },
    )
    .await;
    let port = upstream.address.port();
    *redirect_target.lock().expect("target") = format!("http://127.0.0.1:{port}/leak");
    let proxy = start_for_test(
        snapshot(vec![secret(
            &["localhost"],
            NetworkSecretAuthFormat::Bearer,
            PLACEHOLDER_BEARER,
            REAL_BEARER,
            "BEARER_KEY",
        )]),
        &state_directory(root.path()),
        vec![upstream_ca.cert_der()],
    )
    .expect("start proxy");
    let tls = tls_over_tunnel(
        proxy.info().address,
        &format!("localhost:{port}"),
        "localhost",
        proxy.ca_cert_der(),
    )
    .await
    .expect("TLS");
    let request = format!(
        "GET /start HTTP/1.1\r\nHost: localhost:{port}\r\n\
Authorization: Bearer {PLACEHOLDER_BEARER}\r\nConnection: close\r\n\r\n"
    );
    let response = exchange(tls, request.as_bytes()).await;
    assert_eq!(response_status(&response), 302);
    assert_eq!(upstream.request_count(), 1);
    assert!(!response_text(&response).contains(REAL_BEARER));
    proxy.shutdown().await;
    upstream.close().await;
}

#[tokio::test]
async fn https_connect_disallowed_host_is_raw_passthrough_with_only_the_placeholder() {
    let root = tempdir().expect("root");
    let upstream_ca = CertificateAuthority::generate().expect("upstream CA");
    let upstream =
        UpstreamServer::start(Some(server_config(&upstream_ca, "127.0.0.1")), |request| {
            UpstreamResponse::text(
                200,
                &format!(
                    "authorization={}",
                    request.header("authorization").unwrap_or_default()
                ),
            )
        })
        .await;
    let port = upstream.address.port();
    let proxy = start_for_test(
        snapshot(vec![secret(
            &["localhost"],
            NetworkSecretAuthFormat::Bearer,
            PLACEHOLDER_BEARER,
            REAL_BEARER,
            "BEARER_KEY",
        )]),
        &state_directory(root.path()),
        vec![upstream_ca.cert_der()],
    )
    .expect("start proxy");
    let tls = tls_over_tunnel(
        proxy.info().address,
        &format!("127.0.0.1:{port}"),
        "127.0.0.1",
        upstream_ca.cert_der(),
    )
    .await
    .expect("direct upstream TLS handshake proves no MITM");
    let request = format!(
        "GET /passthrough HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
Authorization: Bearer {PLACEHOLDER_BEARER}\r\nConnection: close\r\n\r\n"
    );
    let response = exchange(tls, request.as_bytes()).await;
    let text = response_text(&response);
    assert_eq!(response_status(&response), 200);
    assert!(text.contains(PLACEHOLDER_BEARER), "{text}");
    assert!(!text.contains(REAL_BEARER), "{text}");
    let recorded = upstream.recorded();
    assert_eq!(
        recorded[0].header("authorization").as_deref(),
        Some(format!("Bearer {PLACEHOLDER_BEARER}").as_str())
    );
    proxy.shutdown().await;
    upstream.close().await;
}

#[tokio::test]
async fn https_connect_sni_mismatch_and_missing_sni_are_rejected() {
    let root = tempdir().expect("root");
    let proxy = start_for_test(
        snapshot(vec![secret(
            &["localhost"],
            NetworkSecretAuthFormat::Bearer,
            PLACEHOLDER_BEARER,
            REAL_BEARER,
            "BEARER_KEY",
        )]),
        &state_directory(root.path()),
        Vec::new(),
    )
    .expect("start proxy");
    for (authority, server_name) in [
        (
            "localhost:9",
            ServerName::try_from("wrong.example").expect("dns name"),
        ),
        (
            "localhost:9",
            ServerName::try_from("127.0.0.1").expect("ip name"),
        ),
    ] {
        let result = tls_over_tunnel_unverified(proxy.info().address, authority, server_name).await;
        assert!(
            result.is_err(),
            "SNI mismatch or missing SNI must be rejected by the server"
        );
    }
    proxy.shutdown().await;
}

#[tokio::test]
async fn https_connect_host_header_mismatch_is_403_and_never_forwards_secret() {
    let root = tempdir().expect("root");
    let upstream_ca = CertificateAuthority::generate().expect("upstream CA");
    let upstream = UpstreamServer::start(Some(server_config(&upstream_ca, "localhost")), |_| {
        UpstreamResponse::text(200, "should-not-be-called")
    })
    .await;
    let port = upstream.address.port();
    let proxy = start_for_test(
        snapshot(vec![secret(
            &["localhost"],
            NetworkSecretAuthFormat::Bearer,
            PLACEHOLDER_BEARER,
            REAL_BEARER,
            "BEARER_KEY",
        )]),
        &state_directory(root.path()),
        vec![upstream_ca.cert_der()],
    )
    .expect("start proxy");
    let tls = tls_over_tunnel(
        proxy.info().address,
        &format!("localhost:{port}"),
        "localhost",
        proxy.ca_cert_der(),
    )
    .await
    .expect("TLS");
    let request = format!(
        "GET /mismatch HTTP/1.1\r\nHost: other.example:{port}\r\n\
Authorization: Bearer {PLACEHOLDER_BEARER}\r\nConnection: close\r\n\r\n"
    );
    let response = exchange(tls, request.as_bytes()).await;
    assert_eq!(response_status(&response), 403);
    assert_eq!(upstream.request_count(), 0);
    assert!(!response_text(&response).contains(REAL_BEARER));
    proxy.shutdown().await;
    upstream.close().await;
}

#[tokio::test]
async fn https_mitm_swaps_basic_authorization() {
    let root = tempdir().expect("root");
    let upstream_ca = CertificateAuthority::generate().expect("upstream CA");
    let upstream =
        UpstreamServer::start(Some(server_config(&upstream_ca, "localhost")), |request| {
            let auth = request.header("authorization").unwrap_or_default();
            UpstreamResponse::text(200, &format!("auth={auth}"))
        })
        .await;
    let port = upstream.address.port();
    let proxy = start_for_test(
        snapshot(vec![secret(
            &["localhost"],
            NetworkSecretAuthFormat::Basic,
            PLACEHOLDER_BASIC,
            REAL_BASIC,
            "BASIC_KEY",
        )]),
        &state_directory(root.path()),
        vec![upstream_ca.cert_der()],
    )
    .expect("start proxy");
    let tls = tls_over_tunnel(
        proxy.info().address,
        &format!("localhost:{port}"),
        "localhost",
        proxy.ca_cert_der(),
    )
    .await
    .expect("TLS through MITM");
    let request = format!(
        "GET /basic HTTP/1.1\r\nHost: localhost:{port}\r\n\
Authorization: Basic {PLACEHOLDER_BASIC}\r\nConnection: close\r\n\r\n"
    );
    let response = exchange(tls, request.as_bytes()).await;
    assert_eq!(response_status(&response), 200);
    let recorded = upstream.recorded();
    assert_eq!(
        recorded[0].header("authorization").as_deref(),
        Some(format!("Basic {REAL_BASIC}").as_str())
    );
    let text = response_text(&response);
    assert!(!text.contains(REAL_BASIC), "{text}");
    assert!(text.contains("[REDACTED]"), "{text}");
    proxy.shutdown().await;
    upstream.close().await;
}

#[tokio::test]
async fn secret_injected_requests_force_identity_and_refuse_compressed_responses() {
    let root = tempdir().expect("root");
    let upstream_ca = CertificateAuthority::generate().expect("upstream CA");
    let upstream =
        UpstreamServer::start(Some(server_config(&upstream_ca, "localhost")), |request| {
            if request.uri.contains("/compressed") {
                let mut response = UpstreamResponse::text(200, &format!("leaked={REAL_BEARER}"));
                response
                    .headers
                    .push(("content-encoding".to_owned(), "gzip".to_owned()));
                response
            } else {
                UpstreamResponse::text(
                    200,
                    &format!(
                        "encoding={}",
                        request.header("accept-encoding").unwrap_or_default()
                    ),
                )
            }
        })
        .await;
    let port = upstream.address.port();
    let proxy = start_for_test(
        snapshot(vec![secret(
            &["localhost"],
            NetworkSecretAuthFormat::Bearer,
            PLACEHOLDER_BEARER,
            REAL_BEARER,
            "BEARER_KEY",
        )]),
        &state_directory(root.path()),
        vec![upstream_ca.cert_der()],
    )
    .expect("start proxy");

    let tls = tls_over_tunnel(
        proxy.info().address,
        &format!("localhost:{port}"),
        "localhost",
        proxy.ca_cert_der(),
    )
    .await
    .expect("TLS");
    let request = format!(
        "GET /ok HTTP/1.1\r\nHost: localhost:{port}\r\n\
Authorization: Bearer {PLACEHOLDER_BEARER}\r\nAccept-Encoding: gzip\r\n\
Connection: close\r\n\r\n"
    );
    let response = exchange(tls, request.as_bytes()).await;
    assert_eq!(response_status(&response), 200);
    let text = response_text(&response);
    assert!(text.contains("encoding=identity"), "{text}");
    assert_eq!(
        upstream.recorded()[0].header("accept-encoding").as_deref(),
        Some("identity")
    );

    let tls = tls_over_tunnel(
        proxy.info().address,
        &format!("localhost:{port}"),
        "localhost",
        proxy.ca_cert_der(),
    )
    .await
    .expect("TLS");
    let request = format!(
        "GET /compressed HTTP/1.1\r\nHost: localhost:{port}\r\n\
Authorization: Bearer {PLACEHOLDER_BEARER}\r\nConnection: close\r\n\r\n"
    );
    let response = exchange(tls, request.as_bytes()).await;
    assert_eq!(response_status(&response), 502);
    let text = response_text(&response);
    assert!(
        text.contains("refused compressed response for secret-injected request"),
        "{text}"
    );
    assert!(!text.contains(REAL_BEARER), "{text}");
    assert!(!text.contains("leaked="), "{text}");
    assert_eq!(upstream.request_count(), 2);
    proxy.shutdown().await;
    upstream.close().await;
}

#[tokio::test]
async fn https_mitm_scrubs_percent_encoded_query_echo_and_json_escaped_echo() {
    let root = tempdir().expect("root");
    let upstream_ca = CertificateAuthority::generate().expect("upstream CA");
    let special = "real/query\"slash+value";
    let upstream = UpstreamServer::start(
        Some(server_config(&upstream_ca, "localhost")),
        move |request| {
            let body = serde_json::json!({
                "uri": request.uri,
                "secret": special,
            })
            .to_string();
            UpstreamResponse::text(200, &body)
        },
    )
    .await;
    let port = upstream.address.port();
    let proxy = start_for_test(
        snapshot(vec![secret(
            &["localhost"],
            NetworkSecretAuthFormat::Query {
                query_param: "api_key".to_owned(),
            },
            PLACEHOLDER_QUERY,
            special,
            "QUERY_KEY",
        )]),
        &state_directory(root.path()),
        vec![upstream_ca.cert_der()],
    )
    .expect("start proxy");
    let tls = tls_over_tunnel(
        proxy.info().address,
        &format!("localhost:{port}"),
        "localhost",
        proxy.ca_cert_der(),
    )
    .await
    .expect("TLS");
    let request = format!(
        "GET /echo?api_key={PLACEHOLDER_QUERY} HTTP/1.1\r\n\
Host: localhost:{port}\r\nConnection: close\r\n\r\n"
    );
    let response = exchange(tls, request.as_bytes()).await;
    assert_eq!(response_status(&response), 200);
    let encoded = percent_encode(special);
    assert_eq!(encoded, "real%2Fquery%22slash%2Bvalue");
    let recorded = upstream.recorded();
    assert!(
        recorded[0].uri.contains(&format!("api_key={encoded}")),
        "{}",
        recorded[0].uri
    );
    let json_escaped = serde_json::to_string(special).expect("json string");
    let json_escaped = &json_escaped[1..json_escaped.len() - 1];
    let text = response_text(&response);
    for leaked in [special, encoded.as_str(), json_escaped] {
        assert!(!text.contains(leaked), "response leaked {leaked}: {text}");
    }
    assert!(text.contains("[REDACTED]"), "{text}");
    proxy.shutdown().await;
    upstream.close().await;
}

#[tokio::test]
async fn mitm_rejects_keep_alive_host_mismatch_without_forwarding_the_second_request() {
    let root = tempdir().expect("root");
    let upstream_ca = CertificateAuthority::generate().expect("upstream CA");
    let upstream = UpstreamServer::start(Some(server_config(&upstream_ca, "localhost")), |_| {
        UpstreamResponse::text(200, "ok")
    })
    .await;
    let port = upstream.address.port();
    let proxy = start_for_test(
        snapshot(vec![secret(
            &["localhost"],
            NetworkSecretAuthFormat::Bearer,
            PLACEHOLDER_BEARER,
            REAL_BEARER,
            "BEARER_KEY",
        )]),
        &state_directory(root.path()),
        vec![upstream_ca.cert_der()],
    )
    .expect("start proxy");
    let mut tls = tls_over_tunnel(
        proxy.info().address,
        &format!("localhost:{port}"),
        "localhost",
        proxy.ca_cert_der(),
    )
    .await
    .expect("TLS");
    let first = format!(
        "GET /one HTTP/1.1\r\nHost: localhost:{port}\r\n\
Connection: keep-alive\r\n\r\n"
    );
    tls.write_all(first.as_bytes()).await.expect("write first");
    tls.flush().await.expect("flush first");
    let (status, body) = read_http_response(&mut tls).await;
    assert_eq!(status, 200);
    assert_eq!(body, "ok");

    let second = format!(
        "GET /two HTTP/1.1\r\nHost: evil.example:{port}\r\n\
Authorization: Bearer {PLACEHOLDER_BEARER}\r\nConnection: close\r\n\r\n"
    );
    tls.write_all(second.as_bytes())
        .await
        .expect("write second");
    tls.flush().await.expect("flush second");
    let (status, body) = read_http_response(&mut tls).await;
    assert_eq!(status, 403);
    assert!(!body.contains(REAL_BEARER), "{body}");
    assert_eq!(upstream.request_count(), 1);
    assert_eq!(upstream.recorded()[0].uri, "/one");
    proxy.shutdown().await;
    upstream.close().await;
}

#[tokio::test]
async fn mitm_rejects_mismatched_absolute_form_uri_and_accepts_matching_authority() {
    let root = tempdir().expect("root");
    let upstream_ca = CertificateAuthority::generate().expect("upstream CA");
    let upstream = UpstreamServer::start(Some(server_config(&upstream_ca, "localhost")), |_| {
        UpstreamResponse::text(200, "ok")
    })
    .await;
    let port = upstream.address.port();
    let proxy = start_for_test(
        snapshot(vec![secret(
            &["localhost"],
            NetworkSecretAuthFormat::Bearer,
            PLACEHOLDER_BEARER,
            REAL_BEARER,
            "BEARER_KEY",
        )]),
        &state_directory(root.path()),
        vec![upstream_ca.cert_der()],
    )
    .expect("start proxy");

    let tls = tls_over_tunnel(
        proxy.info().address,
        &format!("localhost:{port}"),
        "localhost",
        proxy.ca_cert_der(),
    )
    .await
    .expect("TLS");
    let evil = format!(
        "GET https://evil.example/steal HTTP/1.1\r\nHost: localhost:{port}\r\n\
Authorization: Bearer {PLACEHOLDER_BEARER}\r\nConnection: close\r\n\r\n"
    );
    let response = exchange(tls, evil.as_bytes()).await;
    assert_eq!(response_status(&response), 403);
    assert!(!response_text(&response).contains(REAL_BEARER));
    assert_eq!(upstream.request_count(), 0);

    let tls = tls_over_tunnel(
        proxy.info().address,
        &format!("localhost:{port}"),
        "localhost",
        proxy.ca_cert_der(),
    )
    .await
    .expect("TLS");
    let good = format!(
        "GET https://localhost:{port}/steal HTTP/1.1\r\nHost: localhost:{port}\r\n\
Connection: close\r\n\r\n"
    );
    let response = exchange(tls, good.as_bytes()).await;
    assert_eq!(response_status(&response), 200);
    assert_eq!(upstream.request_count(), 1);
    assert_eq!(upstream.recorded()[0].uri, "/steal");
    proxy.shutdown().await;
    upstream.close().await;
}
