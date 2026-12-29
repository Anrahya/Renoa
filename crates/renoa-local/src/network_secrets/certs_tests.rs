use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    pki_types::ServerName,
    sign::{CertifiedKey, SingleCertAndKey},
};
use tempfile::tempdir;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use super::{
    CA_VALIDITY_SECONDS, CertificateAuthority, LeafIdentity, der::encode_time, remove_ca_bundle,
    write_ca_bundle, write_ca_bundle_from,
};

fn handshake_pair(
    ca: &CertificateAuthority,
    subject: &str,
) -> (
    Arc<ServerConfig>,
    Arc<ClientConfig>,
    ServerName<'static>,
    Vec<u8>,
) {
    let leaf: Arc<CertifiedKey> = ca.leaf_for(subject).expect("leaf certificate");
    let server_config = ServerConfig::builder()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(SingleCertAndKey::from(leaf)));
    let mut roots = RootCertStore::empty();
    roots.add(ca.cert_der()).expect("trust root CA");
    let client_config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let server_name = ServerName::try_from(subject.to_owned()).expect("server name");
    (
        Arc::new(server_config),
        Arc::new(client_config),
        server_name,
        ca.cert_der().to_vec(),
    )
}

async fn handshake_with_dns_and_ip(subject: &'static str) {
    let ca = Arc::new(CertificateAuthority::generate().expect("generate CA"));
    let (server_config, client_config, server_name, _) = handshake_pair(&ca, subject);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test server");
    let address = listener.local_addr().expect("address");
    let acceptor = TlsAcceptor::from(server_config);
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut tls = acceptor.accept(stream).await.expect("server handshake");
        let mut byte = [0_u8; 4];
        tls.read_exact(&mut byte).await.expect("read ping");
        assert_eq!(&byte, b"ping");
        tls.write_all(b"pong").await.expect("write pong");
        tls.flush().await.expect("flush");
    });
    let tcp = TcpStream::connect(address).await.expect("connect");
    let connector = TlsConnector::from(client_config);
    let mut tls = tokio::time::timeout(Duration::from_secs(5), connector.connect(server_name, tcp))
        .await
        .expect("handshake timeout")
        .expect("client handshake");
    tls.write_all(b"ping").await.expect("write");
    let mut reply = [0_u8; 4];
    tls.read_exact(&mut reply).await.expect("read");
    assert_eq!(&reply, b"pong");
    server.await.expect("server task");
}

#[tokio::test]
async fn p256_ca_and_leaf_complete_real_tls_handshakes_for_dns_and_ipv4() {
    handshake_with_dns_and_ip("localhost").await;
    handshake_with_dns_and_ip("127.0.0.1").await;
}

#[tokio::test]
async fn p256_ca_and_leaf_complete_real_tls_handshake_for_ipv6_literal() {
    handshake_with_dns_and_ip("::1").await;
}

#[tokio::test]
async fn a_leaf_certificate_is_not_accepted_for_another_host() {
    let ca = Arc::new(CertificateAuthority::generate().expect("generate CA"));
    let (server_config, client_config, _, _) = handshake_pair(&ca, "localhost");
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test server");
    let address = listener.local_addr().expect("address");
    let acceptor = TlsAcceptor::from(server_config);
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let _ = acceptor.accept(stream).await;
    });
    let tcp = TcpStream::connect(address).await.expect("connect");
    let connector = TlsConnector::from(client_config);
    let wrong_name = ServerName::try_from("wrong.example".to_owned()).expect("wrong name");
    let result = tokio::time::timeout(Duration::from_secs(5), connector.connect(wrong_name, tcp))
        .await
        .expect("handshake timeout");
    assert!(result.is_err(), "a mismatched DNS name must be refused");
    let _ = server.await;
}

#[test]
fn ca_bundle_is_public_combines_certs_and_keeps_private_key_in_memory_only() {
    let ca = CertificateAuthority::generate().expect("generate CA");
    let root = tempdir().expect("temp root");
    let state = root.path().join("state");
    std::fs::create_dir(&state).expect("state dir");
    let path = write_ca_bundle(&state, &ca).expect("write bundle");
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("bundle filename");
    assert!(
        name.starts_with("network-secrets-ca-")
            && std::path::Path::new(name)
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("pem")),
        "{name}"
    );
    let text = std::fs::read_to_string(&path).expect("read bundle");
    assert!(text.contains("-----BEGIN CERTIFICATE-----"));
    assert!(text.ends_with(&ca.cert_pem()));
    assert!(!text.contains("PRIVATE KEY"));
    let second = write_ca_bundle(&state, &ca).expect("second bundle");
    assert_ne!(path, second, "every proxy gets its own CA bundle filename");
    remove_ca_bundle(&path);
    remove_ca_bundle(&second);
    assert!(!path.exists());
    assert!(!second.exists());
}

#[test]
fn ca_bundle_falls_back_to_compiled_roots_without_a_system_bundle() {
    let ca = CertificateAuthority::generate().expect("generate CA");
    let root = tempdir().expect("temp root");
    let state = root.path().join("state");
    std::fs::create_dir(&state).expect("state dir");
    let path = write_ca_bundle_from(&state, &ca, None).expect("fallback bundle");
    let text = std::fs::read_to_string(&path).expect("read bundle");
    assert!(
        text.matches("-----BEGIN CERTIFICATE-----").count() > 2,
        "fallback should include compiled roots and the ephemeral CA"
    );
    assert!(text.ends_with(&ca.cert_pem()));
    remove_ca_bundle(&path);
}

#[test]
fn x509_time_uses_utc_time_through_2049_and_generalized_time_after() {
    let utc = encode_time(1_767_225_600);
    assert_eq!(utc[0], 0x17);
    assert_eq!(&utc[2..], b"260101000000Z");
    let edge = encode_time(2_524_607_999);
    assert_eq!(edge[0], 0x17);
    assert_eq!(&edge[2..], b"491231235959Z");
    let generalized = encode_time(2_524_608_000);
    assert_eq!(generalized[0], 0x18);
    assert_eq!(&generalized[2..], b"20500101000000Z");
}

#[test]
fn cached_leaf_is_regenerated_within_an_hour_of_expiry_and_clamped_to_ca() {
    let ca = CertificateAuthority::generate().expect("generate CA");
    let base = SystemTime::now();
    let first = ca.leaf_for_at("localhost", base).expect("first leaf");
    let cached = ca
        .leaf_for_at("localhost", base + Duration::from_secs(60))
        .expect("cached leaf");
    assert!(Arc::ptr_eq(&first, &cached));
    let refreshed = ca
        .leaf_for_at("localhost", base + Duration::from_mins(1_410))
        .expect("refreshed leaf");
    assert!(!Arc::ptr_eq(&first, &refreshed));

    let ca_expiry = UNIX_EPOCH
        .checked_add(Duration::from_secs(
            u64::try_from(ca.ca_not_after).expect("positive expiry"),
        ))
        .expect("ca expiry time");
    let late = ca_expiry
        .checked_sub(Duration::from_secs(60))
        .expect("late time");
    let late_leaf = ca.leaf_for_at("localhost", late).expect("late leaf");
    assert!(!Arc::ptr_eq(&refreshed, &late_leaf));
    let cache = ca.cache.lock().expect("cache");
    let (_, not_after) = cache.entries.get("localhost").expect("cached entry");
    assert_eq!(*not_after, ca_expiry, "leaf expiry is clamped to the CA");
    assert!(
        Duration::from_secs(u64::try_from(CA_VALIDITY_SECONDS).expect("positive")) > Duration::ZERO
    );
}

#[test]
fn ipv6_literal_has_an_ipv6_subject_alt_name_and_matches_its_rule() {
    let identity = LeafIdentity::parse("2001:db8::1").expect("ipv6 identity");
    let san = identity.subject_alt_name();
    let address: std::net::Ipv6Addr = "2001:db8::1".parse().expect("ipv6 address");
    let octets = address.octets();
    assert!(
        san.windows(18)
            .any(|window| window[0] == 0x87 && window[1] == 16 && window[2..] == octets),
        "missing IPv6 SAN in {san:?}"
    );
    assert!(crate::network_secrets::host_matches_rule(
        "2001:0db8::1",
        "2001:db8::1"
    ));
    assert!(crate::network_secrets::host_matches_rule("[::1]", "::1"));
}
