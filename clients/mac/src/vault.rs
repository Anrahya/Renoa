//! What this computer keeps between launches, in its secret store: its device
//! key, its setup-notice key, and, once signed in, its credential. Nothing else
//! is kept. The store is the login Keychain on macOS and the Secret Service
//! keyring on Linux.

use renoa_rcp_wire::DeviceCredentials;

use crate::{device, key::MacKey, notice::NoticeSecret};

const SERVICE: &str = "live.renoa.mac";
const KEY: &str = "device-key";
const NOTICE_KEY: &str = "notice-key";
const CREDENTIALS: &str = "device-credentials";

pub use store::PROBLEM;

/// The device's secret-store state needed to start the app.
pub struct StartupVault {
    pub key: MacKey,
    pub notice_key: NoticeSecret,
    pub credentials: Option<DeviceCredentials>,
}

/// Loads (or generates on first run) the device key, notice key, and stored
/// sign-in credentials using a single keyring session on Linux.
pub fn load_startup() -> Result<StartupVault, String> {
    let session = store::Session::open()
        .map_err(|error| format!("the {} could not be opened: {error}", store::NAME))?;
    let key = match session.read(KEY) {
        Ok(Some(pkcs8)) => MacKey::from_pkcs8(&pkcs8)?,
        Ok(None) => {
            let generated = MacKey::generate()?;
            session
                .write(KEY, generated.pkcs8())
                .map_err(|error| format!("the {} refused the key: {error}", store::NAME))?;
            generated
        }
        Err(error) => {
            return Err(format!(
                "the {} could not read this {}'s key: {error}",
                store::NAME,
                device::KIND
            ));
        }
    };
    let notice_key = match session.read(NOTICE_KEY) {
        Ok(Some(scalar)) => NoticeSecret::from_scalar(&scalar)?,
        Ok(None) => {
            let generated = NoticeSecret::generate()?;
            session
                .write(NOTICE_KEY, generated.scalar())
                .map_err(|error| format!("the {} refused the notice key: {error}", store::NAME))?;
            generated
        }
        Err(error) => {
            return Err(format!(
                "the {} could not read this {}'s notice key: {error}",
                store::NAME,
                device::KIND
            ));
        }
    };
    let credentials = match session.read(CREDENTIALS) {
        Ok(kept) => kept.and_then(|kept| serde_json::from_slice(&kept).ok()),
        Err(error) => {
            return Err(format!(
                "the {} could not read this {}'s sign-in: {error}",
                store::NAME,
                device::KIND
            ));
        }
    };
    Ok(StartupVault {
        key,
        notice_key,
        credentials,
    })
}

pub fn keep_credentials(credentials: &DeviceCredentials) -> Result<(), String> {
    let json = serde_json::to_vec(credentials).map_err(|error| error.to_string())?;
    store::write(CREDENTIALS, &json)
        .map_err(|error| format!("the {} refused the sign-in: {error}", store::NAME))
}

/// Forgets the credential, as signing out does. The keys stay, so signing in
/// again is the same device.
pub fn forget_credentials() {
    store::delete(CREDENTIALS);
}

#[cfg(target_os = "macos")]
mod store {
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };

    pub const NAME: &str = "Keychain";

    /// What the owner reads when the Keychain fails; the detail goes to the log.
    pub const PROBLEM: &str = "Renoa couldn't use this Mac's Keychain. Unlock it in Keychain Access, then open Renoa again.";

    /// The Keychain's answer when it holds no such item (`errSecItemNotFound`).
    const NOT_FOUND: i32 = -25300;

    /// One Keychain handle for startup reads (macOS Keychain API is stateless).
    pub struct Session;

    impl Session {
        pub fn open() -> Result<Self, String> {
            Ok(Self)
        }

        pub fn read(&self, item: &str) -> Result<Option<Vec<u8>>, String> {
            read(item)
        }

        pub fn write(&self, item: &str, secret: &[u8]) -> Result<(), String> {
            write(item, secret)
        }
    }

    /// The item, or none when the Keychain holds no such item.
    pub fn read(item: &str) -> Result<Option<Vec<u8>>, String> {
        match get_generic_password(super::SERVICE, item) {
            Ok(kept) => Ok(Some(kept)),
            Err(error) if error.code() == NOT_FOUND => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn write(item: &str, secret: &[u8]) -> Result<(), String> {
        set_generic_password(super::SERVICE, item, secret).map_err(|error| error.to_string())
    }

    pub fn delete(item: &str) {
        let _ = delete_generic_password(super::SERVICE, item);
    }
}

#[cfg(target_os = "linux")]
mod store {
    use std::sync::Arc;

    use keyring_core::{Entry, Error, api::CredentialStoreApi as _};
    use zbus_secret_service_keyring_store::Store;

    pub const NAME: &str = "keyring";

    /// What the owner reads when the keyring fails; the detail goes to the log.
    pub const PROBLEM: &str = "Renoa couldn't use this PC's keyring. Unlock it in Passwords and Keys, then open Renoa again.";

    /// One Secret Service D-Bus store reused across all startup reads.
    pub struct Session {
        store: Arc<Store>,
    }

    impl Session {
        pub fn open() -> Result<Self, String> {
            Store::new()
                .map(|store| Self { store })
                .map_err(|error| error.to_string())
        }

        pub fn read(&self, item: &str) -> Result<Option<Vec<u8>>, String> {
            match self
                .store
                .build(super::SERVICE, item, None)
                .and_then(|entry| entry.get_secret())
            {
                Ok(kept) => Ok(Some(kept)),
                Err(Error::NoEntry) => Ok(None),
                Err(error) => Err(error.to_string()),
            }
        }

        pub fn write(&self, item: &str, secret: &[u8]) -> Result<(), String> {
            self.store
                .build(super::SERVICE, item, None)
                .and_then(|entry| entry.set_secret(secret))
                .map_err(|error| error.to_string())
        }
    }

    /// The item in the login collection, through a fresh connection.
    fn entry(item: &str) -> Result<Entry, Error> {
        Store::new()?.build(super::SERVICE, item, None)
    }

    pub fn write(item: &str, secret: &[u8]) -> Result<(), String> {
        entry(item)
            .and_then(|entry| entry.set_secret(secret))
            .map_err(|error| error.to_string())
    }

    pub fn delete(item: &str) {
        let _ = entry(item).and_then(|entry| entry.delete_credential());
    }
}
