// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The SQLite index and its migrations.
//!
//! Migrations are plain SQL files applied in order. The applied version is
//! kept in `PRAGMA user_version`. A migration is never edited once released;
//! changes go in a new file.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::Connection;

use crate::{Error, ErrorKind, Result};

const MIGRATIONS: &[&str] = &[
    include_str!("migrations/0001_initial.sql"),
    include_str!("migrations/0002_query_indexes.sql"),
    include_str!("migrations/0003_duplicates.sql"),
    include_str!("migrations/0004_sync.sql"),
    include_str!("migrations/0005_scale.sql"),
    include_str!("migrations/0006_device_sync.sql"),
    include_str!("migrations/0007_check_and_notify.sql"),
    include_str!("migrations/0008_boxes_and_tags.sql"),
    include_str!("migrations/0009_inline_files.sql"),
    include_str!("migrations/0010_written_to.sql"),
];

/// The schema version a fresh database ends up at.
pub const LATEST_VERSION: u32 = MIGRATIONS.len() as u32;

/// The database connection. Access is serialized through a mutex; SQLite in
/// WAL mode with one writer is fast enough for a mail client, and it keeps
/// transactions simple.
pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    /// An in-memory database, for tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        register_functions(&conn)?;
        migrate(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Bring the query planner's statistics up to date while mail is added
    /// (after each batch of an import or a sync). Missing statistics make
    /// SQLite pick an index that sorts all the mail for a page of results;
    /// statistics from when there was little mail make it scan the table
    /// for lookups. SQLite redoes them only when a table has grown or shrunk
    /// a lot, so calling this often costs next to nothing.
    pub fn optimize(&self) -> Result<()> {
        self.conn()
            .execute_batch("PRAGMA analysis_limit = 1000; PRAGMA optimize;")?;
        Ok(())
    }

    /// Call `f` whenever a row of one of `tables` is added, changed or
    /// removed, from any code path. It is called while the change is being
    /// made, with the connection in use: it must be quick and must not
    /// touch the database. Whoever it wakes gets the connection only when
    /// the transaction is over.
    pub fn on_change(
        &self,
        tables: &'static [&'static str],
        f: impl Fn() + Send + 'static,
    ) -> Result<()> {
        let hook = move |_: rusqlite::hooks::Action, _: &str, table: &str, _: i64| {
            if tables.contains(&table) {
                f();
            }
        };
        self.conn().update_hook(Some(hook))?;
        Ok(())
    }

    pub fn conn(&self) -> MutexGuard<'_, Connection> {
        // A panic while holding the lock leaves SQLite itself consistent
        // (open transactions roll back), so a poisoned lock is safe to reuse.
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// SQL functions the queries use. `ulower(x)` lowercases with Unicode rules
/// (SQLite's `lower()` handles ASCII only), so that `from:Øystein` matches
/// "Øystein". `folder_role(x)` is the role of an imported folder by its name
/// (a migration uses it).
fn register_functions(conn: &Connection) -> Result<()> {
    use rusqlite::functions::FunctionFlags;
    conn.create_scalar_function(
        "ulower",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            Ok(match ctx.get_raw(0) {
                rusqlite::types::ValueRef::Text(t) => {
                    Some(String::from_utf8_lossy(t).to_lowercase())
                }
                rusqlite::types::ValueRef::Null => None,
                other => Some(format!("{other:?}").to_lowercase()),
            })
        },
    )?;
    conn.create_scalar_function(
        "folder_role",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let folder = ctx.get::<Option<String>>(0)?;
            Ok(folder.and_then(|f| crate::mail::roles::role_of_import(&f)))
        },
    )?;
    conn.create_scalar_function(
        "is_automatic",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let address = ctx.get::<String>(0)?;
            Ok(crate::addresses::is_automatic(&address))
        },
    )?;
    Ok(())
}

pub fn schema_version(conn: &Connection) -> Result<u32> {
    Ok(conn.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))?)
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let current = schema_version(conn)?;
    if current > LATEST_VERSION {
        return Err(Error::new(
            ErrorKind::Unsupported,
            format!(
                "database schema version {current} is newer than this program supports ({LATEST_VERSION})"
            ),
        ));
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let version = i as u32 + 1;
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_to_latest() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(schema_version(&db.conn()).unwrap(), LATEST_VERSION);
    }

    /// Mail stored before migration 9: a PDF marked "inline" becomes an
    /// attachment like any other, a picture in the text stays one.
    #[test]
    fn files_marked_inline_become_attachments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        {
            let mut conn = Connection::open(&path).unwrap();
            register_functions(&conn).unwrap();
            for sql in &MIGRATIONS[..8] {
                let tx = conn.transaction().unwrap();
                tx.execute_batch(sql).unwrap();
                tx.commit().unwrap();
            }
            conn.pragma_update(None, "user_version", 8).unwrap();
            for (id, mime) in [(1, "application/pdf"), (2, "image/png")] {
                conn.execute(
                    "INSERT INTO messages (id, hash, added_at) VALUES (?1, ?1, 0)",
                    [id],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO attachments (message_id, part, filename, mime_type, size, is_inline) VALUES (?1, '1', 'f', ?2, 1, 1)",
                    rusqlite::params![id, mime],
                )
                .unwrap();
            }
        }
        let db = Db::open(&path).unwrap();
        let got: Vec<(bool, bool)> = db
            .conn()
            .prepare("SELECT m.has_attachments, a.is_inline FROM messages m JOIN attachments a ON a.message_id = m.id ORDER BY m.id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(got, [(true, false), (false, true)]);
    }

    /// Migration 10 finds when the user last wrote to an address, in mail
    /// stored before it.
    #[test]
    fn when_people_were_last_written_to() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        {
            let mut conn = Connection::open(&path).unwrap();
            register_functions(&conn).unwrap();
            for sql in &MIGRATIONS[..9] {
                let tx = conn.transaction().unwrap();
                tx.execute_batch(sql).unwrap();
                tx.commit().unwrap();
            }
            conn.pragma_update(None, "user_version", 9).unwrap();
            conn.execute_batch(
                "INSERT INTO settings (key, value) VALUES ('own_addresses', '[\"me@example.org\"]'), ('trash_retention_days', '30');
                 INSERT INTO accounts (id, name, email, created_at, updated_at) VALUES ('a', 'Work', 'Me@Work.example.org', 0, 0);
                 INSERT INTO messages (id, hash, added_at, date, from_addr, trashed_at) VALUES
                   (1, '1', 0, 100, 'me@example.org', NULL), (2, '2', 0, 200, 'me@work.example.org', NULL),
                   (3, '3', 0, 300, 'other@example.org', NULL), (4, '4', 0, 400, 'me@example.org', 1);
                 INSERT INTO message_addresses (message_id, kind, position, address)
                   SELECT id, 'to', 0, 'anna@example.org' FROM messages;
                 INSERT INTO message_addresses (message_id, kind, position, address) VALUES (1, 'cc', 0, 'bo@example.org');
                 INSERT INTO harvested_addresses (address, seen_to) VALUES ('anna@example.org', 2), ('bo@example.org', 1), ('kari@example.org', 0);",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        let got: Vec<Option<i64>> = db
            .conn()
            .prepare("SELECT last_to FROM harvested_addresses ORDER BY address")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(got, [Some(200), Some(100), None]);
    }

    #[test]
    fn fts5_is_available() {
        let db = Db::open_in_memory().unwrap();
        let conn = db.conn();
        conn.execute(
            "INSERT INTO messages_fts(rowid, subject, addresses, body, attachments) VALUES (1, 'Sommerferie på hytta', '', 'vi drar på fredag', '')",
            [],
        )
        .unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM messages_fts WHERE messages_fts MATCH 'hytta'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
        // remove_diacritics: "pa" matches "på"
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM messages_fts WHERE messages_fts MATCH 'pa'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn ulower_is_unicode() {
        let db = Db::open_in_memory().unwrap();
        let s: String = db
            .conn()
            .query_row("SELECT ulower('ØYSTEIN Ærlig ÅSE')", [], |r| r.get(0))
            .unwrap();
        assert_eq!(s, "øystein ærlig åse");
    }

    #[test]
    fn refuses_newer_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", LATEST_VERSION + 1)
                .unwrap();
        }
        let err = Db::open(&path).err().unwrap();
        assert_eq!(err.kind, ErrorKind::Unsupported);
    }

    #[test]
    fn foreign_keys_are_on() {
        let db = Db::open_in_memory().unwrap();
        let conn = db.conn();
        let r = conn.execute(
            "INSERT INTO message_keywords(message_id, keyword) VALUES (999, 'x')",
            [],
        );
        assert!(r.is_err());
    }
}
