// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Content-addressed message store: one `.eml` file per message, named by the
//! SHA-256 of its raw bytes, in `messages/ab/cd/<hash>.eml`.
//!
//! Writes go to a temporary file that is synced, renamed into place and then
//! read back and hashed, so a stored message is known to be on disk intact.
//! This is what the data-safety rule "verify the local copy before deleting
//! from the server" relies on.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::{Error, ErrorKind, Result};

pub struct Store {
    root: PathBuf,
}

/// SHA-256 of `bytes` as lowercase hex.
pub fn hash_bytes(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Store {
    pub fn open(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root)
            .map_err(|e| Error::io(format!("create store {}", root.display()), e))?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path_for(&self, hash: &str) -> Result<PathBuf> {
        if !valid_hash(hash) {
            return Err(Error::invalid("not a SHA-256 hex hash"));
        }
        Ok(self
            .root
            .join(&hash[0..2])
            .join(&hash[2..4])
            .join(format!("{hash}.eml")))
    }

    pub fn contains(&self, hash: &str) -> bool {
        self.path_for(hash).map(|p| p.is_file()).unwrap_or(false)
    }

    /// Write `bytes` to the store, verified. Returns the hash. Writing a
    /// message that is already stored and intact does nothing.
    pub fn put(&self, bytes: &[u8]) -> Result<String> {
        let hash = hash_bytes(bytes);
        let path = self.path_for(&hash)?;
        if path.is_file() && self.verify(&hash).is_ok() {
            return Ok(hash);
        }
        let dir = path.parent().expect("store path has a parent");
        fs::create_dir_all(dir).map_err(|e| Error::io("create store directory", e))?;
        let tmp = dir.join(format!(".{hash}.tmp{}", std::process::id()));
        {
            let mut f =
                fs::File::create(&tmp).map_err(|e| Error::io("create temporary file", e))?;
            f.write_all(bytes)
                .map_err(|e| Error::io("write message", e))?;
            f.sync_all().map_err(|e| Error::io("sync message", e))?;
        }
        fs::rename(&tmp, &path).map_err(|e| Error::io("move message into store", e))?;
        sync_dir(dir);
        self.verify(&hash)?;
        Ok(hash)
    }

    pub fn get(&self, hash: &str) -> Result<Vec<u8>> {
        let path = self.path_for(hash)?;
        fs::read(&path).map_err(|e| Error::io("read stored message", e))
    }

    /// Read the stored file back and check that its hash matches its name.
    pub fn verify(&self, hash: &str) -> Result<()> {
        let bytes = self.get(hash)?;
        if hash_bytes(&bytes) != hash {
            return Err(Error::new(
                ErrorKind::Integrity,
                "stored message does not match its hash",
            ));
        }
        Ok(())
    }

    pub fn remove(&self, hash: &str) -> Result<()> {
        let path = self.path_for(hash)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(Error::io("remove stored message", e)),
        }
    }
}

fn sync_dir(dir: &Path) {
    // Directory fsync makes the rename durable on Unix. It is not supported
    // on every platform, so failure is ignored.
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn put_get_verify() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().to_path_buf()).unwrap();
        let msg = b"From: a@example.org\r\nSubject: hi\r\n\r\nbody\r\n";
        let h = store.put(msg).unwrap();
        assert_eq!(h, hash_bytes(msg));
        assert!(store.contains(&h));
        assert_eq!(store.get(&h).unwrap(), msg);
        store.verify(&h).unwrap();
        // idempotent
        assert_eq!(store.put(msg).unwrap(), h);
        let p = store.path_for(&h).unwrap();
        assert!(p.ends_with(format!("{}/{}/{h}.eml", &h[0..2], &h[2..4])));
    }

    #[test]
    fn detects_corruption_and_repairs_on_put() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().to_path_buf()).unwrap();
        let msg = b"Subject: x\r\n\r\ny\r\n";
        let h = store.put(msg).unwrap();
        fs::write(store.path_for(&h).unwrap(), b"garbage").unwrap();
        assert_eq!(store.verify(&h).unwrap_err().kind, ErrorKind::Integrity);
        store.put(msg).unwrap();
        store.verify(&h).unwrap();
    }

    #[test]
    fn rejects_bad_hash() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().to_path_buf()).unwrap();
        assert!(store.path_for("../../etc/passwd").is_err());
        assert!(!store.contains("zz"));
    }
}
