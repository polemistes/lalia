// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Where passwords and tokens are kept: the OS keyring, never the database.
//!
//! Secrets are addressed by a key such as `lalia:<account id>:password`.
//! Error messages name the key at most, never the secret.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::{Error, ErrorKind, Result};

/// A place to keep secrets.
pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>>;
    fn set(&self, key: &str, secret: &str) -> Result<()>;
    /// Remove the secret. Removing a missing secret is not an error.
    fn delete(&self, key: &str) -> Result<()>;
}

fn keyring_error(what: &str, e: impl std::fmt::Display) -> Error {
    Error::new(ErrorKind::Keyring, format!("keyring: {what}: {e}"))
}

/// Secrets in memory, for tests.
#[derive(Default)]
pub struct MemorySecrets(Mutex<HashMap<String, String>>);

impl SecretStore for MemorySecrets {
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.0.lock().expect("lock").get(key).cloned())
    }
    fn set(&self, key: &str, secret: &str) -> Result<()> {
        self.0
            .lock()
            .expect("lock")
            .insert(key.to_owned(), secret.to_owned());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.0.lock().expect("lock").remove(key);
        Ok(())
    }
}

/// Secrets in a JSON file, for tests that run the CLI as a separate
/// process. Only used when `LALIA_TEST_SECRETS_FILE` names a file inside
/// the system temporary directory; anything else is refused, so that a
/// stray variable cannot make Lalia write real passwords to disk.
pub struct TestFileSecrets {
    path: PathBuf,
}

pub const TEST_SECRETS_ENV: &str = "LALIA_TEST_SECRETS_FILE";

impl TestFileSecrets {
    pub fn new(path: PathBuf) -> Result<Self> {
        let tmp = std::env::temp_dir()
            .canonicalize()
            .unwrap_or_else(|_| std::env::temp_dir());
        let parent = path
            .parent()
            .and_then(|p| p.canonicalize().ok())
            .ok_or_else(|| Error::invalid(format!("{TEST_SECRETS_ENV}: folder does not exist")))?;
        if !parent.starts_with(&tmp) {
            return Err(Error::invalid(format!(
                "{TEST_SECRETS_ENV} must name a file in the temporary directory"
            )));
        }
        Ok(Self { path })
    }

    fn load(&self) -> Result<HashMap<String, String>> {
        match std::fs::read_to_string(&self.path) {
            Ok(t) => serde_json::from_str(&t)
                .map_err(|e| Error::invalid(format!("test secrets file: {e}"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashMap::new()),
            Err(e) => Err(Error::io("read test secrets file", e)),
        }
    }

    fn save(&self, map: &HashMap<String, String>) -> Result<()> {
        let text = serde_json::to_string(map).expect("map serializes");
        std::fs::write(&self.path, text).map_err(|e| Error::io("write test secrets file", e))
    }
}

impl SecretStore for TestFileSecrets {
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.load()?.remove(key))
    }
    fn set(&self, key: &str, secret: &str) -> Result<()> {
        let mut m = self.load()?;
        m.insert(key.to_owned(), secret.to_owned());
        self.save(&m)
    }
    fn delete(&self, key: &str) -> Result<()> {
        let mut m = self.load()?;
        if m.remove(key).is_some() {
            self.save(&m)?;
        }
        Ok(())
    }
}

/// The operating system's keyring.
#[derive(Default)]
pub struct OsKeyring;

const SERVICE: &str = "lalia";

#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "android"))
))]
mod platform {
    //! Secret Service over D-Bus (GNOME Keyring, KWallet, KeePassXC).
    use std::collections::HashMap;

    use secret_service::EncryptionType;
    use secret_service::blocking::SecretService;

    use super::{SERVICE, keyring_error};
    use crate::Result;

    fn attrs(key: &str) -> HashMap<&str, &str> {
        HashMap::from([("application", SERVICE), ("lalia-key", key)])
    }

    fn connect() -> Result<SecretService<'static>> {
        SecretService::connect(EncryptionType::Dh).map_err(|e| keyring_error("connect", e))
    }

    pub fn get(key: &str) -> Result<Option<String>> {
        let ss = connect()?;
        let found = ss
            .search_items(attrs(key))
            .map_err(|e| keyring_error("search", e))?;
        let item = match (found.unlocked.first(), found.locked.first()) {
            (Some(i), _) => i,
            (None, Some(i)) => {
                i.unlock().map_err(|e| keyring_error("unlock", e))?;
                i
            }
            (None, None) => return Ok(None),
        };
        let bytes = item.get_secret().map_err(|e| keyring_error("read", e))?;
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| keyring_error("read", "secret is not text"))
    }

    pub fn set(key: &str, secret: &str) -> Result<()> {
        let ss = connect()?;
        let coll = ss
            .get_default_collection()
            .map_err(|e| keyring_error("open collection", e))?;
        coll.ensure_unlocked()
            .map_err(|e| keyring_error("unlock", e))?;
        coll.create_item(
            &format!("Lalia: {key}"),
            attrs(key),
            secret.as_bytes(),
            true,
            "text/plain",
        )
        .map_err(|e| keyring_error("write", e))?;
        Ok(())
    }

    pub fn delete(key: &str) -> Result<()> {
        let ss = connect()?;
        let found = ss
            .search_items(attrs(key))
            .map_err(|e| keyring_error("search", e))?;
        for item in found.unlocked.iter().chain(found.locked.iter()) {
            item.delete().map_err(|e| keyring_error("delete", e))?;
        }
        Ok(())
    }
}

#[cfg(any(target_os = "macos", windows, target_os = "android"))]
mod platform {
    //! macOS Keychain, Windows Credential Manager or the Android Keystore,
    //! through keyring-core. On Android the store finds the app through
    //! ndk-context, which the app's Tauri shell sets up at start.
    use std::sync::OnceLock;

    use super::{SERVICE, keyring_error};
    use crate::Result;

    fn init() -> Result<()> {
        static INIT: OnceLock<std::result::Result<(), String>> = OnceLock::new();
        INIT.get_or_init(|| {
            #[cfg(target_os = "macos")]
            let store = apple_native_keyring_store::keychain::Store::new();
            #[cfg(windows)]
            let store = windows_native_keyring_store::Store::new();
            #[cfg(target_os = "android")]
            let store = android_native_keyring_store::by_store::store::Store::new();
            // A closure, so that the store becomes the trait object that
            // keyring-core takes.
            #[allow(clippy::redundant_closure)]
            store
                .map(|s| keyring_core::set_default_store(s))
                .map_err(|e| e.to_string())
        })
        .clone()
        .map_err(|e| keyring_error("open", e))
    }

    fn entry(key: &str) -> Result<keyring_core::Entry> {
        init()?;
        keyring_core::Entry::new(SERVICE, key).map_err(|e| keyring_error("entry", e))
    }

    pub fn get(key: &str) -> Result<Option<String>> {
        match entry(key)?.get_password() {
            Ok(p) => Ok(Some(p)),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(e) => Err(keyring_error("read", e)),
        }
    }

    pub fn set(key: &str, secret: &str) -> Result<()> {
        entry(key)?
            .set_password(secret)
            .map_err(|e| keyring_error("write", e))
    }

    pub fn delete(key: &str) -> Result<()> {
        match entry(key)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(e) => Err(keyring_error("delete", e)),
        }
    }
}

#[cfg(not(any(
    target_os = "macos",
    windows,
    target_os = "android",
    all(
        unix,
        not(any(target_os = "macos", target_os = "ios", target_os = "android"))
    )
)))]
mod platform {
    //! Platforms without a keyring backend (iOS and others).
    use super::keyring_error;
    use crate::Result;

    pub fn get(_key: &str) -> Result<Option<String>> {
        Err(keyring_error(
            "unavailable",
            "no keyring on this platform yet",
        ))
    }
    pub fn set(_key: &str, _secret: &str) -> Result<()> {
        Err(keyring_error(
            "unavailable",
            "no keyring on this platform yet",
        ))
    }
    pub fn delete(_key: &str) -> Result<()> {
        Err(keyring_error(
            "unavailable",
            "no keyring on this platform yet",
        ))
    }
}

impl SecretStore for OsKeyring {
    fn get(&self, key: &str) -> Result<Option<String>> {
        platform::get(key)
    }
    fn set(&self, key: &str, secret: &str) -> Result<()> {
        platform::set(key, secret)
    }
    fn delete(&self, key: &str) -> Result<()> {
        platform::delete(key)
    }
}

/// The store a normal run uses: the OS keyring, or the test file when
/// `LALIA_TEST_SECRETS_FILE` is set (and valid).
pub fn default_store() -> Result<Arc<dyn SecretStore>> {
    match std::env::var_os(TEST_SECRETS_ENV) {
        Some(p) => Ok(Arc::new(TestFileSecrets::new(PathBuf::from(p))?)),
        None => Ok(Arc::new(OsKeyring)),
    }
}

/// Key of an account's password.
pub fn password_key(account_id: &str) -> String {
    format!("lalia:{account_id}:password")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_and_file_stores() {
        let dir = tempfile::tempdir().unwrap();
        let stores: Vec<Box<dyn SecretStore>> = vec![
            Box::new(MemorySecrets::default()),
            Box::new(TestFileSecrets::new(dir.path().join("s.json")).unwrap()),
        ];
        for s in stores {
            assert_eq!(s.get("k").unwrap(), None);
            s.set("k", "v1").unwrap();
            s.set("k", "v2").unwrap();
            assert_eq!(s.get("k").unwrap().as_deref(), Some("v2"));
            s.delete("k").unwrap();
            s.delete("k").unwrap();
            assert_eq!(s.get("k").unwrap(), None);
        }
    }

    #[test]
    fn test_file_must_be_in_temp_dir() {
        let here = std::env::current_dir().unwrap().join("secrets.json");
        assert!(TestFileSecrets::new(here).is_err());
    }
}
