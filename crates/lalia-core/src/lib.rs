// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Lalia's core library. All program logic lives here; the UI and the CLI
//! only call into it through `lalia-api`.

pub mod accounts;
pub mod addresses;
pub mod attachments;
pub mod boxes;
pub mod bulk;
pub mod contacts;
pub mod db;
pub mod device_sync;
pub mod duplicates;
pub mod error;
pub mod imap;
pub mod import;
pub mod mail;
mod names;
pub mod paths;
pub mod people;
pub mod query;
pub mod reader;
mod restyle;
pub mod rules;
pub mod scope;
pub mod secrets;
pub mod send;
pub mod settings;
pub mod smtp;
pub mod store;
pub mod sync;
pub mod tags;
pub mod time;
pub mod vcard;
pub mod views;
pub mod watch;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub use error::{Error, ErrorKind, Result};

/// An open Lalia data directory: the SQLite index and the message store.
pub struct Core {
    data_dir: PathBuf,
    db: db::Db,
    store: store::Store,
    secrets: Arc<dyn secrets::SecretStore>,
    faults: Mutex<sync::Faults>,
    /// Held by the sync that is running: syncs take turns.
    sync_turn: tokio::sync::Mutex<()>,
    /// The watchers of the servers, when they run.
    watch: watch::Watch,
}

/// Counts that describe the state of a data directory.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Status {
    pub schema_version: u32,
    pub messages: u64,
    pub stored_messages: u64,
    pub accounts: u64,
    /// Boxes the user made (the Junk box is always there).
    pub boxes: u64,
    pub tags: u64,
    pub filters: u64,
}

impl Core {
    /// Open the data directory, creating it and running migrations if needed.
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_secrets(data_dir, secrets::default_store()?)
    }

    /// Open with a given secret store (tests use an in-memory one).
    pub fn open_with_secrets(
        data_dir: impl AsRef<Path>,
        secrets: Arc<dyn secrets::SecretStore>,
    ) -> Result<Self> {
        let data_dir = data_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| Error::io(format!("create data directory {}", data_dir.display()), e))?;
        let db = db::Db::open(&data_dir.join("lalia.db"))?;
        let store = store::Store::open(data_dir.join("messages"))?;
        // A change queued for a server, or an account that changes, wakes
        // the watchers.
        let watch = watch::Watch::new();
        db.on_change(&["pending_ops", "accounts"], watch.waker())?;
        let core = Self {
            data_dir,
            db,
            store,
            secrets,
            faults: Mutex::new(sync::Faults::default()),
            sync_turn: tokio::sync::Mutex::new(()),
            watch,
        };
        core.ensure_builtin_views()?;
        core.ensure_junk_box()?;
        Ok(core)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn db(&self) -> &db::Db {
        &self.db
    }

    pub fn store(&self) -> &store::Store {
        &self.store
    }

    pub fn secrets(&self) -> &dyn secrets::SecretStore {
        self.secrets.as_ref()
    }

    pub fn status(&self) -> Result<Status> {
        let conn = self.db.conn();
        let count = |sql: &str| -> Result<u64> {
            Ok(conn.query_row(sql, [], |r| r.get::<_, i64>(0))? as u64)
        };
        Ok(Status {
            schema_version: db::schema_version(&conn)?,
            messages: count("SELECT count(*) FROM messages")?,
            stored_messages: count("SELECT count(*) FROM messages WHERE stored = 1")?,
            accounts: count("SELECT count(*) FROM accounts")?,
            boxes: count("SELECT count(*) FROM boxes WHERE builtin IS NULL")?,
            tags: count("SELECT count(*) FROM tags")?,
            filters: count("SELECT count(*) FROM rules WHERE builtin IS NULL")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_creates_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::open(dir.path().join("data")).unwrap();
        let s = core.status().unwrap();
        assert_eq!(s.schema_version, db::LATEST_VERSION);
        assert_eq!(s.messages, 0);
        drop(core);
        let core = Core::open(dir.path().join("data")).unwrap();
        assert_eq!(core.status().unwrap().schema_version, db::LATEST_VERSION);
    }
}
