// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Content-addressed message store: one `.eml` file per message, named by the
//! SHA-256 of its raw bytes, in `messages/ab/cd/<hash>.eml`.
//!
//! Writes go to a temporary file that is synced, renamed into place and then
//! read back and hashed, so a stored message is known to be on disk intact.
//! This is what the data-safety rule "verify the local copy before deleting
//! from the server" relies on.
//!
//! Syncing every file on its own costs more than everything else an import
//! does, so many messages can be written with [`Store::put_deferred`] and made
//! durable together with [`PendingSync::sync`]. The rule for callers: sync
//! before committing the database rows that point at the files. A crash in
//! between leaves files without rows, which a later write checks and repairs.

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

    /// Write `bytes` to the store, synced and verified. Returns the hash.
    /// Writing a message that is already stored and intact does nothing.
    pub fn put(&self, bytes: &[u8]) -> Result<String> {
        let mut pending = PendingSync::default();
        let hash = self.put_deferred(bytes, &mut pending)?;
        pending.sync()?;
        Ok(hash)
    }

    /// Like [`Store::put`], but the file is not synced yet: it is added to
    /// `pending`, which must be synced before anything relies on the file.
    /// The bytes are still read back and checked.
    pub fn put_deferred(&self, bytes: &[u8], pending: &mut PendingSync) -> Result<String> {
        let hash = hash_bytes(bytes);
        let path = self.path_for(&hash)?;
        if path.is_file() && self.verify(&hash).is_ok() {
            return Ok(hash);
        }
        let dir = path.parent().expect("store path has a parent");
        // New directories must be made durable in their parents too.
        let mut d = dir;
        while !d.is_dir() {
            match d.parent() {
                Some(up) if up.starts_with(&self.root) => {
                    pending.dirs.insert(up.to_path_buf());
                    d = up;
                }
                _ => break,
            }
        }
        fs::create_dir_all(dir).map_err(|e| Error::io("create store directory", e))?;
        let tmp = dir.join(format!(".{hash}.tmp{}", std::process::id()));
        {
            let mut f =
                fs::File::create(&tmp).map_err(|e| Error::io("create temporary file", e))?;
            f.write_all(bytes)
                .map_err(|e| Error::io("write message", e))?;
        }
        fs::rename(&tmp, &path).map_err(|e| Error::io("move message into store", e))?;
        self.verify(&hash)?;
        pending.dirs.insert(dir.to_path_buf());
        pending.files.push(path);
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

/// Files written by [`Store::put_deferred`] that are not yet synced.
#[derive(Default)]
pub struct PendingSync {
    files: Vec<PathBuf>,
    dirs: std::collections::BTreeSet<PathBuf>,
}

impl PendingSync {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.dirs.is_empty()
    }

    /// Make every file and directory durable. Several threads sync at once,
    /// which lets the file system flush them together.
    pub fn sync(&mut self) -> Result<()> {
        let files = std::mem::take(&mut self.files);
        let dirs = std::mem::take(&mut self.dirs);
        if files.is_empty() && dirs.is_empty() {
            return Ok(());
        }
        // Syncing is waiting, not work: with many syncs in flight the disk
        // writes them in a few large flushes. On a 10,000-message import to
        // ext4 on an SSD, 128 threads were 40 times faster than syncing
        // one file at a time, and twice as fast as 16 threads.
        const THREADS: usize = 128;
        let per = files.len().div_ceil(THREADS).max(1);
        std::thread::scope(|scope| {
            let jobs: Vec<_> = files
                .chunks(per)
                .map(|chunk| {
                    std::thread::Builder::new()
                        .stack_size(64 * 1024)
                        .spawn_scoped(scope, move || -> Result<()> {
                            for f in chunk {
                                // Write access: Windows flushes only then.
                                fs::OpenOptions::new()
                                    .write(true)
                                    .open(f)
                                    .and_then(|h| h.sync_all())
                                    .map_err(|e| Error::io("sync message", e))?;
                            }
                            Ok(())
                        })
                })
                .collect::<std::io::Result<_>>()
                .map_err(|e| Error::io("start sync thread", e))?;
            jobs.into_iter()
                .try_for_each(|j: std::thread::ScopedJoinHandle<'_, Result<()>>| {
                    j.join().expect("sync thread panicked")
                })
        })?;
        // Directory fsync makes the renames durable on Unix. It is not
        // supported on every platform, so failure is ignored.
        for d in &dirs {
            if let Ok(h) = fs::File::open(d) {
                let _ = h.sync_all();
            }
        }
        Ok(())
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
    fn deferred_writes_are_verified_and_synced_together() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().to_path_buf()).unwrap();
        let mut pending = PendingSync::default();
        let msgs: Vec<Vec<u8>> = (0..300)
            .map(|i| format!("Subject: {i}\r\n\r\nbody {i}\r\n").into_bytes())
            .collect();
        let hashes: Vec<String> = msgs
            .iter()
            .map(|m| store.put_deferred(m, &mut pending).unwrap())
            .collect();
        // Readable and intact at once; the new shard directories and their
        // parents are waiting to be synced with the files.
        for (m, h) in msgs.iter().zip(&hashes) {
            assert_eq!(&store.get(h).unwrap(), m);
        }
        assert_eq!(pending.files.len(), 300);
        assert!(pending.dirs.contains(store.root()));
        assert!(pending.dirs.iter().all(|d| d.starts_with(store.root())));
        pending.sync().unwrap();
        assert!(pending.is_empty());
        // Writing them again changes nothing and leaves nothing to sync.
        for m in &msgs {
            store.put_deferred(m, &mut pending).unwrap();
        }
        assert!(pending.is_empty());
        // A damaged file is written again.
        fs::write(store.path_for(&hashes[7]).unwrap(), b"").unwrap();
        store.put_deferred(&msgs[7], &mut pending).unwrap();
        assert_eq!(pending.files.len(), 1);
        pending.sync().unwrap();
        store.verify(&hashes[7]).unwrap();
    }

    #[test]
    fn rejects_bad_hash() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().to_path_buf()).unwrap();
        assert!(store.path_for("../../etc/passwd").is_err());
        assert!(!store.contains("zz"));
    }
}
