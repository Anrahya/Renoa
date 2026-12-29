//! The owner-only Network Secrets vault file and its idempotent mutations.

use std::{
    io::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    NetworkSecretAuthFormat, NetworkSecretError, NetworkSecretMeta,
    snapshot::SecretRecord,
    validation::{
        CreateNetworkSecret, RedactedSecret, generate_placeholder_value, validate_create,
    },
};

const VAULT_VERSION: u32 = 1;
const MAX_VAULT_BYTES: u64 = 8 * 1024 * 1024;
const DIRECTORY_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

#[derive(Clone)]
pub(crate) struct SecretStore {
    path: PathBuf,
    directory: PathBuf,
    guard: Arc<Mutex<()>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredVault {
    version: u32,
    secrets: Vec<StoredSecret>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredSecret {
    id: Uuid,
    operation_id: Uuid,
    name: String,
    secret_value: String,
    allowed_hosts: Vec<String>,
    auth_format: NetworkSecretAuthFormat,
    placeholder_env_var: String,
    placeholder_value: String,
    created_at_ms: i64,
    updated_at_ms: i64,
}

impl SecretStore {
    pub(crate) fn initialize(path: PathBuf) -> Result<Self, NetworkSecretError> {
        if !path.is_absolute() {
            return Err(NetworkSecretError::Storage(
                "network secrets vault path must be absolute".to_owned(),
            ));
        }
        let directory = path
            .parent()
            .ok_or_else(|| {
                NetworkSecretError::Storage(
                    "network secrets vault path has no parent directory".to_owned(),
                )
            })?
            .to_path_buf();
        let metadata = std::fs::symlink_metadata(&directory).map_err(|error| {
            NetworkSecretError::Storage(format!(
                "cannot inspect network secrets credential directory: {error}"
            ))
        })?;
        if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
            return Err(NetworkSecretError::Storage(
                "network secrets credential directory must be a real directory".to_owned(),
            ));
        }
        restrict_directory(&directory)?;
        Ok(Self {
            path,
            directory,
            guard: Arc::new(Mutex::new(())),
        })
    }

    pub(crate) fn load_records(&self) -> Result<Vec<SecretRecord>, NetworkSecretError> {
        let _lock = self.lock()?;
        self.read_unlocked()
    }

    pub(crate) fn list_records(&self) -> Result<Vec<SecretRecord>, NetworkSecretError> {
        self.load_records()
    }

    pub(crate) fn create(
        &self,
        request: &CreateNetworkSecret,
    ) -> Result<(NetworkSecretMeta, Vec<SecretRecord>, bool), NetworkSecretError> {
        let validated = validate_create(request)?;
        let _lock = self.lock()?;
        let mut records = self.read_unlocked()?;
        if let Some(existing) = records
            .iter()
            .find(|record| record.operation_id == request.operation_id)
        {
            if existing.logical_matches(&validated) {
                let meta = existing.meta();
                return Ok((meta, records, false));
            }
            return Err(NetworkSecretError::Conflict {
                code: "operation_reused",
                message: "This operation_id was already used for a different secret request."
                    .to_owned(),
            });
        }
        if records
            .iter()
            .any(|record| record.placeholder_env_var == validated.placeholder_env_var)
        {
            return Err(NetworkSecretError::Conflict {
                code: "placeholder_env_var_conflict",
                message: "Another active Network Secret already uses that placeholder_env_var."
                    .to_owned(),
            });
        }
        let now = super::now_unix_ms();
        let record = SecretRecord {
            id: Uuid::new_v4(),
            operation_id: request.operation_id,
            name: validated.name,
            secret_value: validated.secret_value,
            allowed_hosts: validated.allowed_hosts,
            auth_format: validated.auth_format,
            placeholder_env_var: validated.placeholder_env_var,
            placeholder_value: generate_placeholder_value()?,
            created_at_ms: now,
            updated_at_ms: now,
        };
        let meta = record.meta();
        records.push(record);
        self.write_unlocked(&records)?;
        Ok((meta, records, true))
    }

    pub(crate) fn delete(&self, id: Uuid) -> Result<(bool, Vec<SecretRecord>), NetworkSecretError> {
        let _lock = self.lock()?;
        let mut records = self.read_unlocked()?;
        let Some(index) = records.iter().position(|record| record.id == id) else {
            return Ok((false, records));
        };
        records.remove(index);
        if records.is_empty() {
            match std::fs::remove_file(&self.path) {
                Ok(()) => {
                    std::fs::File::open(&self.directory)
                        .and_then(|directory| directory.sync_all())
                        .map_err(|error| {
                            NetworkSecretError::Storage(format!(
                                "network secrets vault directory sync failed: {error}"
                            ))
                        })?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(NetworkSecretError::Storage(format!(
                        "network secrets vault removal failed: {error}"
                    )));
                }
            }
        } else {
            self.write_unlocked(&records)?;
        }
        Ok((true, records))
    }

    fn lock(&self) -> Result<MutexGuard<'_, ()>, NetworkSecretError> {
        self.guard.lock().map_err(|_| {
            NetworkSecretError::Storage("network secrets vault lock was poisoned".to_owned())
        })
    }

    fn read_unlocked(&self) -> Result<Vec<SecretRecord>, NetworkSecretError> {
        let metadata = match std::fs::symlink_metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(NetworkSecretError::Storage(format!(
                    "cannot inspect network secrets vault: {error}"
                )));
            }
        };
        if !metadata.file_type().is_file()
            || metadata.file_type().is_symlink()
            || !renoa_home::credential_file_is_private(&self.path, &metadata, None)
        {
            return Err(NetworkSecretError::Storage(
                "network secrets vault must be a private owner-only regular file".to_owned(),
            ));
        }
        if metadata.len() > MAX_VAULT_BYTES {
            return Err(NetworkSecretError::Storage(
                "network secrets vault exceeds its size boundary".to_owned(),
            ));
        }
        let mut bytes = std::fs::read(&self.path).map_err(|error| {
            NetworkSecretError::Storage(format!("cannot read network secrets vault: {error}"))
        })?;
        let parsed = serde_json::from_slice::<StoredVault>(&bytes);
        bytes.fill(0);
        let vault = parsed.map_err(|_| {
            NetworkSecretError::Storage("network secrets vault is malformed".to_owned())
        })?;
        if vault.version != VAULT_VERSION {
            return Err(NetworkSecretError::Storage(
                "network secrets vault version is unsupported".to_owned(),
            ));
        }
        Ok(vault.secrets.into_iter().map(SecretRecord::from).collect())
    }

    fn write_unlocked(&self, records: &[SecretRecord]) -> Result<(), NetworkSecretError> {
        let vault = StoredVault {
            version: VAULT_VERSION,
            secrets: records.iter().map(StoredSecret::from).collect(),
        };
        let mut serialized = serde_json::to_vec(&vault).map_err(|_| {
            NetworkSecretError::Storage("cannot encode network secrets vault".to_owned())
        })?;
        let temporary = self
            .directory
            .join(format!(".network-secrets-{}.tmp", Uuid::new_v4()));
        let result = (|| -> std::io::Result<()> {
            let mut options = std::fs::OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(FILE_MODE);
            }
            let mut file = options.open(&temporary)?;
            restrict_file(&file)?;
            file.write_all(&serialized)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temporary, &self.path)?;
            std::fs::File::open(&self.directory)?.sync_all()
        })();
        serialized.fill(0);
        if let Err(error) = result {
            let _ignored = std::fs::remove_file(&temporary);
            return Err(NetworkSecretError::Storage(format!(
                "network secrets vault write failed: {error}"
            )));
        }
        Ok(())
    }
}

impl From<StoredSecret> for SecretRecord {
    fn from(stored: StoredSecret) -> Self {
        Self {
            id: stored.id,
            operation_id: stored.operation_id,
            name: stored.name,
            secret_value: RedactedSecret::new(stored.secret_value),
            allowed_hosts: stored.allowed_hosts,
            auth_format: stored.auth_format,
            placeholder_env_var: stored.placeholder_env_var,
            placeholder_value: stored.placeholder_value,
            created_at_ms: stored.created_at_ms,
            updated_at_ms: stored.updated_at_ms,
        }
    }
}

impl From<&SecretRecord> for StoredSecret {
    fn from(record: &SecretRecord) -> Self {
        Self {
            id: record.id,
            operation_id: record.operation_id,
            name: record.name.clone(),
            secret_value: record.secret_value.expose().to_owned(),
            allowed_hosts: record.allowed_hosts.clone(),
            auth_format: record.auth_format.clone(),
            placeholder_env_var: record.placeholder_env_var.clone(),
            placeholder_value: record.placeholder_value.clone(),
            created_at_ms: record.created_at_ms,
            updated_at_ms: record.updated_at_ms,
        }
    }
}

#[cfg(unix)]
fn restrict_directory(path: &Path) -> Result<(), NetworkSecretError> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(DIRECTORY_MODE)).map_err(
        |error| {
            NetworkSecretError::Storage(format!("cannot restrict credential directory: {error}"))
        },
    )
}

#[cfg(not(unix))]
fn restrict_directory(_path: &Path) -> Result<(), NetworkSecretError> {
    Ok(())
}

#[cfg(unix)]
fn restrict_file(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    file.set_permissions(std::fs::Permissions::from_mode(FILE_MODE))
}

#[cfg(not(unix))]
fn restrict_file(_file: &std::fs::File) -> std::io::Result<()> {
    Ok(())
}
