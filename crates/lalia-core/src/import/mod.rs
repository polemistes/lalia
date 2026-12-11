// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Import from mbox files, Thunderbird-style mbox trees and Maildir.
//!
//! Import never modifies its source: files are opened for reading only.
//! Messages are stored in canonical form, so importing the same mail twice,
//! or from two sources, adds it once. Reports contain counts and error
//! categories only, never mail content.

pub mod maildir;
pub mod mbox;

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::fs;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::mail::roles::role_of_import;
use crate::mail::{Flags, NewMessage, add_message, canonicalize, find_by_hash};
use crate::store::hash_bytes;
use crate::{Core, Error, ErrorKind, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportKind {
    /// One mbox file.
    Mbox,
    /// A directory of mbox files with `.sbd` subfolder directories, as
    /// Thunderbird keeps them.
    MboxTree,
    /// A Maildir or Maildir++ tree.
    Maildir,
}

#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    /// Detected from the path when not given.
    pub kind: Option<ImportKind>,
    /// Read, parse and count everything, write nothing. Parser failures
    /// are counted under the `parser_panic` error category.
    pub dry_run: bool,
    /// Stop after this many messages have been read: a bounded sample of
    /// a large store.
    pub limit: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ImportReport {
    pub kind: Option<ImportKind>,
    pub dry_run: bool,
    pub folders: u64,
    /// Messages read from the source (skipped ones not included).
    pub messages: u64,
    /// Messages that were new to the index.
    pub imported: u64,
    /// Messages already in the index (from an earlier import, another
    /// source, or a duplicate within this source).
    pub already_present: u64,
    /// Deleted in Thunderbird but not yet compacted away.
    pub skipped_expunged: u64,
    /// Thunderbird holds only part of the message.
    pub skipped_partial: u64,
    /// Marked for deletion in a Maildir.
    pub skipped_trashed: u64,
    /// Canonical bytes read.
    pub bytes: u64,
    /// Error counts by category.
    pub errors: BTreeMap<String, u64>,
}

impl ImportReport {
    fn error(&mut self, category: &str) {
        *self.errors.entry(category.to_string()).or_default() += 1;
    }
}

/// One message read from a source, before canonicalization.
struct SourceMessage {
    folder: String,
    raw: Vec<u8>,
    flags: Flags,
    keywords: Vec<String>,
    received: Option<i64>,
}

const BATCH: usize = 500;

/// The sample limit is reached: messages counted plus those waiting.
fn limit_reached(limit: Option<u64>, report: &ImportReport, batch: &[SourceMessage]) -> bool {
    limit.is_some_and(|l| report.messages + batch.len() as u64 >= l)
}

fn starts_like_mbox(path: &Path) -> bool {
    let mut buf = [0u8; 5];
    match fs::File::open(path).and_then(|mut f| f.read_exact(&mut buf)) {
        Ok(()) => &buf == b"From ",
        Err(_) => false,
    }
}

/// Guess what kind of source `path` is.
pub fn detect(path: &Path) -> Result<ImportKind> {
    let meta = fs::metadata(path).map_err(|e| Error::io("read import source", e))?;
    if meta.is_file() {
        return if starts_like_mbox(path) {
            Ok(ImportKind::Mbox)
        } else {
            Err(Error::invalid("the file is not an mbox file"))
        };
    }
    if maildir::is_maildir(path) {
        return Ok(ImportKind::Maildir);
    }
    let maildirs = maildir::folders(path).map_err(|e| Error::io("read import source", e))?;
    let mboxes = mbox_tree_files(path)?;
    match (maildirs.is_empty(), mboxes.is_empty()) {
        (false, true) => Ok(ImportKind::Maildir),
        (true, false) => Ok(ImportKind::MboxTree),
        (false, false) => Err(Error::invalid(
            "the directory holds both Maildir folders and mbox files; choose the kind",
        )),
        (true, true) => Err(Error::invalid("no mbox files or Maildir folders found")),
    }
}

const NOT_MBOX_SUFFIXES: &[&str] = &[
    ".msf", ".dat", ".html", ".json", ".sqlite", ".mab", ".log", ".bak", ".tmp", ".js", ".txt",
];

/// The mbox files below `root`, with folder names: `.sbd` directories are
/// subfolders, and a top-level `Inbox` is `INBOX`.
fn mbox_tree_files(root: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
        let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let ft = e.file_type()?;
            let name = e.file_name().to_string_lossy().into_owned();
            if ft.is_dir() {
                walk(root, &e.path(), out)?;
            } else if ft.is_file()
                && !name.starts_with('.')
                && !NOT_MBOX_SUFFIXES
                    .iter()
                    .any(|s| name.to_lowercase().ends_with(s))
                && starts_like_mbox(&e.path())
            {
                let rel = e.path();
                let rel = rel.strip_prefix(root).unwrap_or(&rel);
                let parts: Vec<String> = rel
                    .components()
                    .map(|c| {
                        let s = c.as_os_str().to_string_lossy();
                        s.strip_suffix(".sbd").unwrap_or(&s).to_string()
                    })
                    .collect();
                let mut folder = parts.join("/");
                if folder.eq_ignore_ascii_case("inbox") {
                    folder = "INBOX".into();
                }
                out.push((folder, e.path()));
            }
        }
        Ok(())
    }
    walk(root, root, &mut out).map_err(|e| Error::io("read import source", e))?;
    Ok(out)
}

impl Core {
    /// Import mail from `path`. See [`ImportOptions`].
    pub fn import(&self, path: &Path, opts: &ImportOptions) -> Result<ImportReport> {
        self.import_with_progress(path, opts, &mut |_| {})
    }

    /// Like [`Core::import`], calling `progress` after every batch.
    pub fn import_with_progress(
        &self,
        path: &Path,
        opts: &ImportOptions,
        progress: &mut dyn FnMut(&ImportReport),
    ) -> Result<ImportReport> {
        let kind = match opts.kind {
            Some(k) => k,
            None => detect(path)?,
        };
        let path = fs::canonicalize(path).map_err(|e| Error::io("read import source", e))?;
        let mut report = ImportReport {
            kind: Some(kind),
            dry_run: opts.dry_run,
            ..ImportReport::default()
        };
        let source_id = if opts.dry_run {
            None
        } else {
            Some(self.import_source_id(kind, &path)?)
        };
        let mut batch: Vec<SourceMessage> = Vec::with_capacity(BATCH);
        // Copies of each message per folder in this run, so that identical
        // duplicates within one folder are known, and a second import of the
        // same source does not count them again.
        let mut copies: HashMap<(i64, String), i64> = HashMap::new();
        let mut flush = |batch: &mut Vec<SourceMessage>, report: &mut ImportReport| -> Result<()> {
            self.write_batch(batch, source_id, opts.dry_run, report, &mut copies)?;
            batch.clear();
            progress(report);
            Ok(())
        };
        match kind {
            ImportKind::Mbox => {
                report.folders = 1;
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.read_mbox(
                    &path,
                    &name,
                    opts.limit,
                    &mut report,
                    &mut batch,
                    &mut flush,
                )?;
            }
            ImportKind::MboxTree => {
                for (folder, file) in mbox_tree_files(&path)? {
                    if limit_reached(opts.limit, &report, &batch) {
                        break;
                    }
                    report.folders += 1;
                    self.read_mbox(
                        &file,
                        &folder,
                        opts.limit,
                        &mut report,
                        &mut batch,
                        &mut flush,
                    )?;
                }
            }
            ImportKind::Maildir => {
                let folders =
                    maildir::folders(&path).map_err(|e| Error::io("read import source", e))?;
                'folders: for folder in folders {
                    if limit_reached(opts.limit, &report, &batch) {
                        break;
                    }
                    report.folders += 1;
                    let entries = match maildir::entries(&folder.path) {
                        Ok(e) => e,
                        Err(_) => {
                            report.error("read");
                            continue;
                        }
                    };
                    for e in entries {
                        if e.trashed {
                            report.skipped_trashed += 1;
                            continue;
                        }
                        match fs::read(&e.path) {
                            Ok(raw) => batch.push(SourceMessage {
                                folder: folder.name.clone(),
                                raw,
                                flags: e.flags,
                                keywords: e.keywords,
                                received: e.received,
                            }),
                            Err(_) => report.error("read"),
                        }
                        if limit_reached(opts.limit, &report, &batch) {
                            break 'folders;
                        }
                        if batch.len() >= BATCH {
                            flush(&mut batch, &mut report)?;
                        }
                    }
                }
            }
        }
        flush(&mut batch, &mut report)?;
        if let Some(id) = source_id {
            self.db().conn().execute(
                "UPDATE import_sources SET last_import = ?2 WHERE id = ?1",
                params![id, crate::time::now()],
            )?;
        }
        if !opts.dry_run && report.imported > 0 {
            self.harvest_addresses()?;
        }
        Ok(report)
    }

    fn read_mbox(
        &self,
        file: &Path,
        folder: &str,
        limit: Option<u64>,
        report: &mut ImportReport,
        batch: &mut Vec<SourceMessage>,
        flush: &mut dyn FnMut(&mut Vec<SourceMessage>, &mut ImportReport) -> Result<()>,
    ) -> Result<()> {
        let f = match fs::File::open(file) {
            Ok(f) => f,
            Err(_) => {
                report.error("read");
                return Ok(());
            }
        };
        for m in mbox::MboxReader::new(BufReader::with_capacity(1 << 20, f)) {
            let m = match m {
                Ok(m) => m,
                Err(_) => {
                    report.error("read");
                    break;
                }
            };
            if m.expunged {
                report.skipped_expunged += 1;
                continue;
            }
            if m.partial {
                report.skipped_partial += 1;
                continue;
            }
            batch.push(SourceMessage {
                folder: folder.to_string(),
                raw: m.raw,
                flags: m.flags,
                keywords: m.keywords,
                received: m.received,
            });
            if limit_reached(limit, report, batch) {
                break;
            }
            if batch.len() >= BATCH {
                flush(batch, report)?;
            }
        }
        Ok(())
    }

    fn import_source_id(&self, kind: ImportKind, path: &Path) -> Result<i64> {
        let conn = self.db().conn();
        let kind_s = match kind {
            ImportKind::Mbox | ImportKind::MboxTree => "mbox",
            ImportKind::Maildir => "maildir",
        };
        let p = path.to_string_lossy();
        if let Some(id) = conn
            .query_row("SELECT id FROM import_sources WHERE path = ?1", [&p], |r| {
                r.get(0)
            })
            .optional()?
        {
            return Ok(id);
        }
        conn.execute(
            "INSERT INTO import_sources (kind, path) VALUES (?1, ?2)",
            params![kind_s, p],
        )?;
        Ok(conn.last_insert_rowid())
    }

    fn write_batch(
        &self,
        batch: &[SourceMessage],
        source_id: Option<i64>,
        dry_run: bool,
        report: &mut ImportReport,
        copies: &mut HashMap<(i64, String), i64>,
    ) -> Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let mut conn = self.db().conn();
        if dry_run {
            // Count what would be new, including duplicates within the run.
            let mut seen_now = std::collections::HashSet::new();
            for m in batch {
                let raw = canonicalize(&m.raw);
                let hash = hash_bytes(&raw);
                report.messages += 1;
                report.bytes += raw.len() as u64;
                // Check that the parser copes, without storing anything.
                if std::panic::catch_unwind(|| crate::mail::parse::parse_unguarded(&raw)).is_err() {
                    report.error("parser_panic");
                }
                if find_by_hash(&conn, &hash)?.is_some() || !seen_now.insert(hash) {
                    report.already_present += 1;
                } else {
                    report.imported += 1;
                }
            }
            return Ok(());
        }
        let tx = conn.transaction()?;
        let mut new_ids = Vec::new();
        let mut pending = crate::store::PendingSync::default();
        for m in batch {
            let raw = canonicalize(&m.raw);
            report.messages += 1;
            report.bytes += raw.len() as u64;
            let added = add_message(
                &tx,
                self.store(),
                &mut pending,
                NewMessage {
                    raw: &raw,
                    flags: m.flags,
                    keywords: &m.keywords,
                    received: m.received,
                    kept: true,
                },
            );
            let added = match added {
                Ok(a) => a,
                Err(e) => {
                    report.error(match e.kind {
                        ErrorKind::Io | ErrorKind::NotFound => "store",
                        ErrorKind::Integrity => "integrity",
                        _ => "database",
                    });
                    continue;
                }
            };
            match added {
                crate::mail::Added::New(id) => {
                    report.imported += 1;
                    new_ids.push(id);
                }
                crate::mail::Added::Existing(_) => report.already_present += 1,
            }
            if let Some(sid) = source_id {
                let n = copies.entry((added.id(), m.folder.clone())).or_insert(0);
                *n += 1;
                tx.prepare_cached(
                    "INSERT INTO message_imports (message_id, source_id, folder, copies, role) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (message_id, source_id, folder) DO UPDATE SET copies = max(copies, excluded.copies)",
                )?
                .execute(params![
                    added.id(),
                    sid,
                    m.folder,
                    *n,
                    role_of_import(&m.folder)
                ])?;
            }
        }
        // Its keywords set its tags, and then it goes through the filters,
        // after its import folder is recorded so that folder: filters see it.
        crate::tags::from_keywords(&tx, &new_ids)?;
        crate::rules::apply(&tx, Some(&new_ids), None)?;
        // The stored files are durable before the rows that point at them.
        pending.sync()?;
        tx.commit()?;
        drop(conn);
        // Statistics from when there was little mail make SQLite scan the
        // whole table for lookups as the mail grows; this redoes them when
        // the tables have grown a lot, and costs next to nothing otherwise.
        self.db().optimize()?;
        Ok(())
    }
}
