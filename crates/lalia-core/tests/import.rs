// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! M1 store and import: checked against the fixture manifest.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use lalia_core::Core;
use lalia_core::import::{ImportKind, ImportOptions};
use lalia_testkit::fixtures::maildir::{MaildirOptions, write_maildir};
use lalia_testkit::fixtures::mbox::{MboxOptions, write_mbox, write_thunderbird_tree};
use lalia_testkit::fixtures::{Config, DupLevel, Entry, Fixture, Message, generate, sha256_hex};

fn fixture(count: usize, seed: u64) -> Fixture {
    generate(&Config {
        count,
        seed,
        large_every: 2000,
    })
}

fn write_fixture_mbox(fx: &Fixture, path: &Path) {
    let msgs: Vec<&Message> = fx.messages.iter().collect();
    let exp: Vec<&Message> = fx.expunged.iter().collect();
    write_mbox(
        std::fs::File::create(path).unwrap(),
        &msgs,
        &exp,
        MboxOptions::default(),
    )
    .unwrap();
}

fn distinct_hashes(fx: &Fixture) -> BTreeSet<String> {
    fx.manifest
        .entries
        .iter()
        .map(|e| e.sha256.clone())
        .collect()
}

fn db_hashes(core: &Core) -> BTreeSet<String> {
    let conn = core.db().conn();
    let mut st = conn.prepare("SELECT hash FROM messages").unwrap();
    st.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// The first entry for each hash: identical duplicates collapse into it.
fn first_by_hash(fx: &Fixture) -> HashMap<&str, &Entry> {
    let mut m = HashMap::new();
    for e in &fx.manifest.entries {
        m.entry(e.sha256.as_str()).or_insert(e);
    }
    m
}

fn file_fingerprint(path: &Path) -> (String, std::time::SystemTime, u64) {
    let meta = std::fs::metadata(path).unwrap();
    (
        sha256_hex(&std::fs::read(path).unwrap()),
        meta.modified().unwrap(),
        meta.len(),
    )
}

#[test]
fn mbox_import_is_complete_repeatable_and_keeps_flags() {
    let fx = fixture(10_000, 1);
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("fixture.mbox");
    write_fixture_mbox(&fx, &mbox);
    let before = file_fingerprint(&mbox);

    let core = Core::open(dir.path().join("data")).unwrap();
    let r = core.import(&mbox, &ImportOptions::default()).unwrap();
    let identical = fx
        .manifest
        .entries
        .iter()
        .filter(|e| matches!(&e.duplicate, Some(d) if d.level == DupLevel::Identical))
        .count() as u64;
    assert_eq!(r.kind, Some(ImportKind::Mbox));
    assert_eq!(r.messages, 10_000);
    assert_eq!(r.skipped_expunged, 50);
    assert_eq!(r.imported, distinct_hashes(&fx).len() as u64);
    assert_eq!(r.already_present, identical);
    assert!(r.errors.is_empty(), "{:?}", r.errors);

    // Complete: exactly the manifest's messages, byte for byte.
    assert_eq!(db_hashes(&core), distinct_hashes(&fx));
    for h in distinct_hashes(&fx) {
        core.store().verify(&h).unwrap();
    }

    // Repeatable: a second run adds nothing.
    let r2 = core.import(&mbox, &ImportOptions::default()).unwrap();
    assert_eq!(r2.imported, 0);
    assert_eq!(r2.already_present, 10_000);
    assert_eq!(
        core.status().unwrap().messages,
        distinct_hashes(&fx).len() as u64
    );

    // The source is untouched.
    assert_eq!(file_fingerprint(&mbox), before);

    // Thunderbird read status, flags and tags are kept.
    let first = first_by_hash(&fx);
    let conn = core.db().conn();
    let mut st = conn
        .prepare(
            "SELECT m.hash, m.is_read, m.is_flagged, m.is_answered,
                    (SELECT group_concat(keyword, ' ') FROM (SELECT keyword FROM message_keywords k WHERE k.message_id = m.id ORDER BY keyword))
             FROM messages m",
        )
        .unwrap();
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, bool>(2)?,
                r.get::<_, bool>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })
        .unwrap();
    for row in rows {
        let (hash, read, flagged, answered, kw) = row.unwrap();
        let e = first[hash.as_str()];
        assert_eq!(read, e.flags.seen, "read {}", e.index);
        assert_eq!(flagged, e.flags.flagged, "flagged {}", e.index);
        assert_eq!(answered, e.flags.answered, "answered {}", e.index);
        let mut want = e.keywords.clone();
        want.sort();
        let got: Vec<String> = kw
            .map(|k| k.split(' ').map(str::to_string).collect())
            .unwrap_or_default();
        assert_eq!(got, want, "keywords {}", e.index);
    }
}

/// hash, message_id, subject, from_addr, date, list_id, size, id
type IndexedRow = (
    String,
    Option<String>,
    String,
    String,
    i64,
    Option<String>,
    i64,
    i64,
);

#[test]
fn indexed_fields_match_manifest() {
    let fx = fixture(3000, 11);
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("f.mbox");
    write_fixture_mbox(&fx, &mbox);
    let core = Core::open(dir.path().join("data")).unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    let first = first_by_hash(&fx);
    let conn = core.db().conn();

    let mut st = conn
        .prepare(
            "SELECT hash, message_id, subject, from_addr, date, list_id, size, id FROM messages",
        )
        .unwrap();
    let rows: Vec<IndexedRow> = st
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut att_st = conn
        .prepare("SELECT filename, content_hash FROM attachments WHERE message_id = ?1 ORDER BY filename, content_hash")
        .unwrap();
    for (hash, mid, subject, from, date, list_id, size, id) in rows {
        let e = first[hash.as_str()];
        assert_eq!(mid, e.message_id, "message-id {}", e.index);
        if !e.features.iter().any(|f| f == "no_subject") {
            assert_eq!(subject, e.subject.trim(), "subject {}", e.index);
        }
        assert_eq!(from, e.from, "from {}", e.index);
        // Without a valid Date header, the mbox From-line time is used.
        assert_eq!(date, e.date.unwrap_or(e.received), "date {}", e.index);
        assert_eq!(list_id, e.list_id, "list {}", e.index);
        assert_eq!(size as usize, e.size);
        let got: Vec<(String, String)> = att_st
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let mut want: Vec<(String, String)> = e
            .attachments
            .iter()
            .map(|a| (a.filename.clone(), a.sha256.clone()))
            .collect();
        want.sort();
        assert_eq!(got, want, "attachments {}", e.index);
    }

    // Full-text search finds each message by its marker word, together with
    // its duplicates and nothing else.
    let mut by_marker: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for e in &fx.manifest.entries {
        by_marker
            .entry(e.marker.as_str())
            .or_default()
            .insert(e.sha256.as_str());
    }
    let mut st = conn
        .prepare("SELECT m.hash FROM messages_fts f JOIN messages m ON m.id = f.rowid WHERE messages_fts MATCH ?1")
        .unwrap();
    for (marker, want) in by_marker.iter().take(400) {
        let got: BTreeSet<String> = st
            .query_map([format!("body:{marker}")], |r| r.get::<_, String>(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let want: BTreeSet<String> = want.iter().map(|s| s.to_string()).collect();
        assert_eq!(got, want, "marker {marker}");
    }
}

#[test]
fn threads_match_manifest() {
    let fx = fixture(3000, 12);
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("f.mbox");
    write_fixture_mbox(&fx, &mbox);
    let core = Core::open(dir.path().join("data")).unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    let conn = core.db().conn();
    let thread_of: HashMap<String, i64> = conn
        .prepare("SELECT hash, thread_id FROM messages")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    // A resent copy of a message (content duplicate) has a new Message-ID
    // and is a thread of its own if it has no References; leave those out.
    let entries: Vec<&Entry> = fx
        .manifest
        .entries
        .iter()
        .filter(|e| !matches!(&e.duplicate, Some(d) if d.level == DupLevel::Content))
        .collect();
    let mut root_to_thread: HashMap<usize, i64> = HashMap::new();
    let mut thread_to_root: HashMap<i64, usize> = HashMap::new();
    for e in &entries {
        let t = thread_of[&e.sha256];
        assert_eq!(
            *root_to_thread.entry(e.thread_root).or_insert(t),
            t,
            "message {} split from its thread",
            e.index
        );
        assert_eq!(
            *thread_to_root.entry(t).or_insert(e.thread_root),
            e.thread_root,
            "message {} joined a wrong thread",
            e.index
        );
    }
    assert!(entries.iter().filter(|e| e.parent.is_some()).count() > 100);
}

#[test]
fn threads_join_when_replies_arrive_first() {
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("rev.mbox");
    let fx = fixture(600, 13);
    // Write the messages in reverse order: replies before their parents.
    let msgs: Vec<&Message> = fx.messages.iter().rev().collect();
    write_mbox(
        std::fs::File::create(&mbox).unwrap(),
        &msgs,
        &[],
        MboxOptions::default(),
    )
    .unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    let conn = core.db().conn();
    let thread_of: HashMap<String, i64> = conn
        .prepare("SELECT hash, thread_id FROM messages")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for e in &fx.manifest.entries {
        if let Some(p) = e.parent {
            let parent = &fx.manifest.entries[p];
            assert_eq!(
                thread_of[&e.sha256], thread_of[&parent.sha256],
                "reply {} and parent {}",
                e.index, p
            );
        }
    }
}

#[test]
fn maildir_and_thunderbird_imports_agree_with_mbox() {
    let fx = fixture(1500, 21);
    let dir = tempfile::tempdir().unwrap();
    let md = dir.path().join("Maildir");
    write_maildir(&md, &fx, MaildirOptions::default()).unwrap();
    let tb = dir.path().join("Local Folders");
    write_thunderbird_tree(&tb, &fx, MboxOptions::default()).unwrap();

    // Maildir
    let core = Core::open(dir.path().join("data-md")).unwrap();
    let r = core.import(&md, &ImportOptions::default()).unwrap();
    assert_eq!(r.kind, Some(ImportKind::Maildir));
    assert_eq!(r.messages, 1500);
    assert!(r.errors.is_empty());
    assert_eq!(db_hashes(&core), distinct_hashes(&fx));
    let folders = imported_folders(&core);
    let want: BTreeSet<String> = fx.manifest.folders.iter().cloned().collect();
    assert_eq!(folders, want);
    // Keywords survive Dovecot's letter scheme.
    let first = first_by_hash(&fx);
    {
        let conn = core.db().conn();
        let mut st = conn
            .prepare("SELECT m.hash, count(k.keyword), m.is_read FROM messages m LEFT JOIN message_keywords k ON k.message_id = m.id GROUP BY m.id")
            .unwrap();
        for row in st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            })
            .unwrap()
        {
            let (h, n, read) = row.unwrap();
            let e = first[h.as_str()];
            assert_eq!(n as usize, e.keywords.len(), "keywords {}", e.index);
            assert_eq!(read, e.flags.seen, "read {}", e.index);
        }
    }

    // Thunderbird tree, including expunged messages in the Inbox.
    let core = Core::open(dir.path().join("data-tb")).unwrap();
    let r = core.import(&tb, &ImportOptions::default()).unwrap();
    assert_eq!(r.kind, Some(ImportKind::MboxTree));
    assert_eq!(r.messages, 1500);
    assert_eq!(r.skipped_expunged, 7);
    assert_eq!(db_hashes(&core), distinct_hashes(&fx));
    assert_eq!(imported_folders(&core), want);

    // Importing the Maildir into the same index adds nothing new.
    let r = core.import(&md, &ImportOptions::default()).unwrap();
    assert_eq!(r.imported, 0);
}

fn imported_folders(core: &Core) -> BTreeSet<String> {
    let conn = core.db().conn();
    let mut st = conn
        .prepare("SELECT DISTINCT folder FROM message_imports")
        .unwrap();
    st.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn dry_run_writes_nothing() {
    let fx = fixture(500, 31);
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("f.mbox");
    write_fixture_mbox(&fx, &mbox);
    let core = Core::open(dir.path().join("data")).unwrap();
    let r = core
        .import(
            &mbox,
            &ImportOptions {
                dry_run: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(r.dry_run);
    assert_eq!(r.messages, 500);
    assert_eq!(r.imported, distinct_hashes(&fx).len() as u64);
    assert_eq!(core.status().unwrap().messages, 0);
    let stored = walk_files(core.store().root());
    assert_eq!(stored, 0);
    let conn = core.db().conn();
    let n: i64 = conn
        .query_row("SELECT count(*) FROM import_sources", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

fn walk_files(dir: &Path) -> usize {
    let mut n = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            n += walk_files(&e.path());
        } else {
            n += 1;
        }
    }
    n
}

#[test]
fn detect_rejects_non_mail() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("notes.txt");
    std::fs::write(&f, "hello").unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    let err = core.import(&f, &ImportOptions::default()).unwrap_err();
    assert_eq!(err.kind, lalia_core::ErrorKind::InvalidInput);
    let empty = dir.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    assert!(core.import(&empty, &ImportOptions::default()).is_err());
    let _ = HashSet::<u8>::new();
}

/// A bounded sample stops early; the check-only pass parses every message.
#[test]
fn sample_limit_and_parse_check() {
    let fx = fixture(700, 12);
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("a.mbox");
    write_fixture_mbox(&fx, &mbox);
    let tree = dir.path().join("Maildir");
    write_maildir(&tree, &fx, MaildirOptions::default()).unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();

    let check = core
        .import(
            &mbox,
            &ImportOptions {
                dry_run: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(check.errors.is_empty(), "{:?}", check.errors);
    assert_eq!(check.messages as usize, fx.messages.len());

    for (i, path) in [&mbox, &tree].into_iter().enumerate() {
        let core = Core::open(dir.path().join(format!("sample{i}"))).unwrap();
        let r = core
            .import(
                path,
                &ImportOptions {
                    limit: Some(123),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(r.messages, 123, "{}", path.display());
        assert_eq!(core.status().unwrap().messages, r.imported);
    }
}
