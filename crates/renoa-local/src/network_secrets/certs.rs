//! Ephemeral P-256 root CA and on-demand leaf certificates for selective MITM.
//!
//! The private keys live only in process memory; the only file written is the
//! public combined CA bundle that child processes trust.

mod der;

use std::{
    collections::{HashMap, VecDeque},
    io::Write as _,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use aws_lc_rs::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _},
};
use rustls::{
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    sign::CertifiedKey,
};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use self::der::{
    OID_AUTHORITY_KEY_ID, OID_BASIC_CONSTRAINTS, OID_EXT_KEY_USAGE, OID_KEY_USAGE,
    OID_SUBJECT_ALT_NAME, OID_SUBJECT_KEY_ID, authority_key_identifier, basic_constraints,
    extension, extensions_sequence, key_usage, name_der, octet_string, pem_encode, sequence,
    signed_certificate, subject_public_key_info, tbs_certificate, tlv, validity,
};
use super::{NetworkSecretError, now_unix_secs, validation::is_valid_dns_hostname};

const MAX_LEAF_CERTS: usize = 128;
const CA_VALIDITY_SECONDS: i64 = 365 * 24 * 60 * 60;
const LEAF_VALIDITY_SECONDS: i64 = 24 * 60 * 60;
const LEAF_REFRESH_MARGIN_SECONDS: u64 = 60 * 60;
const SYSTEM_CA_BUNDLE: &str = "/etc/ssl/certs/ca-certificates.crt";
const CA_BUNDLE_PREFIX: &str = "network-secrets-ca-";
const CA_COMMON_NAME: &str = "Renoa Network Secret Proxy CA";

struct LeafCache {
    entries: HashMap<String, (Arc<CertifiedKey>, SystemTime)>,
    order: VecDeque<String>,
}

pub(crate) struct CertificateAuthority {
    ca_cert: CertificateDer<'static>,
    ca_subject: Vec<u8>,
    ca_key_id: [u8; 20],
    ca_key: EcdsaKeyPair,
    ca_not_after: i64,
    cache: Mutex<LeafCache>,
}

impl CertificateAuthority {
    pub(crate) fn generate() -> Result<Self, NetworkSecretError> {
        let now = now_unix_secs();
        let ca_not_after = now.saturating_add(CA_VALIDITY_SECONDS);
        let key = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING).map_err(|_| {
            NetworkSecretError::Certificate("cannot generate P-256 CA key".to_owned())
        })?;
        let public_key = key.public_key().as_ref();
        let key_id = key_identifier(public_key);
        let subject = name_der(CA_COMMON_NAME);
        let extensions = extensions_sequence([
            extension(OID_BASIC_CONSTRAINTS, true, &basic_constraints(true)),
            extension(OID_KEY_USAGE, true, &key_usage(&[0x01, 0x06])),
            extension(OID_SUBJECT_KEY_ID, false, &octet_string(&key_id)),
        ]);
        let tbs = tbs_certificate(
            &random_serial()?,
            subject.clone(),
            subject,
            validity(now, ca_not_after),
            subject_public_key_info(public_key),
            &extensions,
        );
        let cert = sign_tbs(&key, &tbs)?;
        Ok(Self {
            ca_cert: CertificateDer::from(cert),
            ca_subject: name_der(CA_COMMON_NAME),
            ca_key_id: key_id,
            ca_key: key,
            ca_not_after,
            cache: Mutex::new(LeafCache {
                entries: HashMap::new(),
                order: VecDeque::new(),
            }),
        })
    }

    #[cfg(test)]
    pub(crate) fn cert_der(&self) -> CertificateDer<'static> {
        self.ca_cert.clone()
    }

    pub(crate) fn cert_pem(&self) -> String {
        pem_encode(self.ca_cert.as_ref())
    }

    pub(crate) fn leaf_for(&self, host: &str) -> Result<Arc<CertifiedKey>, NetworkSecretError> {
        self.leaf_for_at(host, SystemTime::now())
    }

    fn leaf_for_at(
        &self,
        host: &str,
        now: SystemTime,
    ) -> Result<Arc<CertifiedKey>, NetworkSecretError> {
        let identity = LeafIdentity::parse(host)?;
        let cache_key = identity.host().to_owned();
        let mut cache = self.cache.lock().map_err(|_| {
            NetworkSecretError::Certificate("certificate cache lock was poisoned".to_owned())
        })?;
        if let Some((certified, not_after)) = cache.entries.get(&cache_key)
            && leaf_is_fresh(*not_after, now)
        {
            return Ok(Arc::clone(certified));
        }
        cache.entries.remove(&cache_key);
        cache.order.retain(|name| name != &cache_key);
        let (certified, not_after_secs) =
            self.issue_leaf(&identity, system_time_to_unix_secs(now))?;
        let not_after = unix_secs_to_system_time(not_after_secs)?;
        let certified = Arc::new(certified);
        if cache.order.len() >= MAX_LEAF_CERTS
            && let Some(oldest) = cache.order.pop_front()
        {
            cache.entries.remove(&oldest);
        }
        cache.order.push_back(cache_key.clone());
        cache
            .entries
            .insert(cache_key, (Arc::clone(&certified), not_after));
        Ok(certified)
    }

    fn issue_leaf(
        &self,
        identity: &LeafIdentity,
        now: i64,
    ) -> Result<(CertifiedKey, i64), NetworkSecretError> {
        let not_after = now
            .saturating_add(LEAF_VALIDITY_SECONDS)
            .min(self.ca_not_after);
        let key = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING).map_err(|_| {
            NetworkSecretError::Certificate("cannot generate P-256 leaf key".to_owned())
        })?;
        let document = key.to_pkcs8v1().map_err(|_| {
            NetworkSecretError::Certificate("cannot encode P-256 leaf key".to_owned())
        })?;
        let public_key = key.public_key().as_ref();
        let key_id = key_identifier(public_key);
        let subject = name_der(identity.host());
        let extensions = extensions_sequence([
            extension(OID_BASIC_CONSTRAINTS, true, &basic_constraints(false)),
            extension(OID_KEY_USAGE, true, &key_usage(&[0x07, 0x80])),
            extension(
                OID_EXT_KEY_USAGE,
                false,
                &sequence(&[tlv(0x06, &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01])]),
            ),
            extension(OID_SUBJECT_ALT_NAME, false, &identity.subject_alt_name()),
            extension(OID_SUBJECT_KEY_ID, false, &octet_string(&key_id)),
            extension(
                OID_AUTHORITY_KEY_ID,
                false,
                &authority_key_identifier(&self.ca_key_id),
            ),
        ]);
        let tbs = tbs_certificate(
            &random_serial()?,
            self.ca_subject.clone(),
            subject,
            validity(now, not_after),
            subject_public_key_info(public_key),
            &extensions,
        );
        let der = sign_tbs(&self.ca_key, &tbs)?;
        let private_key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(document.as_ref()));
        let signing_key =
            rustls::crypto::aws_lc_rs::sign::any_ecdsa_type(&private_key).map_err(|_| {
                NetworkSecretError::Certificate("cannot load leaf signing key".to_owned())
            })?;
        Ok((
            CertifiedKey::new(vec![CertificateDer::from(der)], signing_key),
            not_after,
        ))
    }
}

fn leaf_is_fresh(not_after: SystemTime, now: SystemTime) -> bool {
    not_after
        .checked_sub(Duration::from_secs(LEAF_REFRESH_MARGIN_SECONDS))
        .is_some_and(|refresh_at| now < refresh_at)
}

fn system_time_to_unix_secs(now: SystemTime) -> i64 {
    now.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
        .unwrap_or(0)
}

fn unix_secs_to_system_time(seconds: i64) -> Result<SystemTime, NetworkSecretError> {
    let seconds = u64::try_from(seconds).map_err(|_| {
        NetworkSecretError::Certificate("certificate timestamp is out of range".to_owned())
    })?;
    UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .ok_or_else(|| {
            NetworkSecretError::Certificate("certificate timestamp is out of range".to_owned())
        })
}

enum LeafIdentity {
    Dns { host: String },
    Ip { host: String, address: IpAddr },
}

impl LeafIdentity {
    fn parse(host: &str) -> Result<Self, NetworkSecretError> {
        if let Ok(address) = host.parse::<IpAddr>() {
            return Ok(Self::Ip {
                host: address.to_string(),
                address,
            });
        }
        let lower = host.to_ascii_lowercase();
        if !is_valid_dns_hostname(&lower) {
            return Err(NetworkSecretError::Certificate(
                "cannot issue a certificate for an invalid host".to_owned(),
            ));
        }
        Ok(Self::Dns { host: lower })
    }

    fn host(&self) -> &str {
        match self {
            Self::Dns { host } | Self::Ip { host, .. } => host,
        }
    }

    fn subject_alt_name(&self) -> Vec<u8> {
        let entry = match self {
            Self::Dns { host } => tlv(0x82, host.as_bytes()),
            Self::Ip { address, .. } => match address {
                IpAddr::V4(v4) => tlv(0x87, &v4.octets()),
                IpAddr::V6(v6) => tlv(0x87, &v6.octets()),
            },
        };
        sequence(&[entry])
    }
}

/// Writes the combined system + ephemeral CA bundle to `state_directory`.
pub(crate) fn write_ca_bundle(
    state_directory: &Path,
    ca: &CertificateAuthority,
) -> Result<PathBuf, NetworkSecretError> {
    let system = std::fs::read(SYSTEM_CA_BUNDLE).ok();
    write_ca_bundle_from(state_directory, ca, system.as_deref())
}

pub(crate) fn write_ca_bundle_from(
    state_directory: &Path,
    ca: &CertificateAuthority,
    system: Option<&[u8]>,
) -> Result<PathBuf, NetworkSecretError> {
    let destination = state_directory.join(format!("{CA_BUNDLE_PREFIX}{}.pem", Uuid::new_v4()));
    let mut bundle = match system {
        Some(system) if !system.is_empty() => {
            let mut combined = system.to_vec();
            if !combined.ends_with(b"\n") {
                combined.push(b'\n');
            }
            combined
        }
        _ => fallback_system_bundle(),
    };
    bundle.extend_from_slice(ca.cert_pem().as_bytes());
    let temporary = state_directory.join(format!(".{CA_BUNDLE_PREFIX}{}.tmp", Uuid::new_v4()));
    let result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o644);
        }
        let mut file = options.open(&temporary)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(0o644))?;
        }
        file.write_all(&bundle)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, &destination)?;
        std::fs::File::open(state_directory)?.sync_all()
    })();
    bundle.fill(0);
    if let Err(error) = result {
        let _ignored = std::fs::remove_file(&temporary);
        return Err(NetworkSecretError::Certificate(format!(
            "cannot write network secrets CA bundle: {error}"
        )));
    }
    Ok(destination)
}

fn fallback_system_bundle() -> Vec<u8> {
    // `webpki-roots` exposes parsed trust anchors, not certificate DER;
    // `webpki-root-certs` carries the matching full roots and is already in
    // the lockfile alongside `webpki-roots`.
    let mut bundle = Vec::new();
    for cert in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
        bundle.extend_from_slice(pem_encode(cert.as_ref()).as_bytes());
    }
    bundle
}

pub(crate) fn remove_ca_bundle(path: &Path) {
    let _ignored = std::fs::remove_file(path);
}

fn key_identifier(public_key: &[u8]) -> [u8; 20] {
    let digest = Sha256::digest(public_key);
    let mut identifier = [0_u8; 20];
    for (slot, byte) in identifier.iter_mut().zip(digest.iter()) {
        *slot = *byte;
    }
    identifier
}

fn random_serial() -> Result<Vec<u8>, NetworkSecretError> {
    let mut serial = [0_u8; 16];
    getrandom::fill(&mut serial).map_err(|_| {
        NetworkSecretError::Certificate("cannot generate certificate serial".to_owned())
    })?;
    serial[0] = (serial[0] & 0x7f) | 0x01;
    Ok(serial.to_vec())
}

fn sign_tbs(ca_key: &EcdsaKeyPair, tbs: &[u8]) -> Result<Vec<u8>, NetworkSecretError> {
    let signature = ca_key
        .sign(&SystemRandom::new(), tbs)
        .map_err(|_| NetworkSecretError::Certificate("certificate signing failed".to_owned()))?;
    Ok(signed_certificate(tbs, signature.as_ref()))
}

#[cfg(test)]
#[path = "certs_tests.rs"]
mod tests;
