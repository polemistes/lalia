// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Mail broken in known ways and at random (PLAN.md section 8, M3): import,
//! the reader, attachment extraction and thumbnails get through all of it
//! without a crash, and every message read is imported or counted as an
//! error.

use std::path::Path;

use lalia_core::Core;
use lalia_core::import::{ImportKind, ImportOptions, ImportReport};
use lalia_core::query::{Query, SearchOptions, Target};
use lalia_testkit::fixtures::malformed;

fn import(core: &Core, path: &Path) -> ImportReport {
    import_as(core, path, None)
}

fn import_as(core: &Core, path: &Path, kind: Option<ImportKind>) -> ImportReport {
    let r = core
        .import(
            path,
            &ImportOptions {
                kind,
                ..Default::default()
            },
        )
        .unwrap();
    let errors: u64 = r.errors.values().sum();
    assert_eq!(
        r.imported + r.already_present + errors + r.skipped_partial,
        r.messages,
        "every message is imported or counted: {r:?}"
    );
    r
}

/// Everything the UI can do with a message, on every message.
fn use_everything(core: &Core) {
    let ids = core.matching_ids(&Query::default()).unwrap();
    assert!(!ids.is_empty());
    for &id in &ids {
        for remote in [false, true] {
            // An error is fine (an unreadable part, say); a panic is not.
            let _ = core.read_message(id, remote);
            let _ = core.read_message_as(id, remote, Some(true));
        }
    }
    let atts = core
        .search(
            "",
            &SearchOptions {
                target: Target::Attachments,
                limit: 10_000,
                ..Default::default()
            },
        )
        .unwrap();
    for a in &atts.attachments {
        let _ = core.attachment_content(a.id);
        let _ = core.ensure_thumbnail(a.id);
    }
    core.make_thumbnails(u64::MAX).unwrap();
    for q in [
        "",
        "group:thread sort:date",
        "group:sender",
        "group:year sort:attachment-size-desc",
        "has:attachment",
        "nul",
        "subject:\"many fields\"",
    ] {
        core.search(q, &SearchOptions::default()).unwrap();
    }
    core.search(
        "group:type sort:size-desc",
        &SearchOptions {
            target: Target::Attachments,
            ..Default::default()
        },
    )
    .unwrap();
    core.find_duplicates(&Default::default()).unwrap();
}

#[test]
fn the_corpus_is_imported_or_counted() {
    let corpus = malformed::corpus();
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let raws: Vec<Vec<u8>> = corpus.iter().map(|b| b.raw.clone()).collect();
    malformed::write(&src, &raws).unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();

    let maildir = import(&core, &src.join("maildir"));
    assert_eq!(maildir.messages, corpus.len() as u64);
    let mbox = import(&core, &src.join("mail.mbox"));
    // The same mail again, from an mbox: nothing new, except where the mbox
    // form differs (line ends).
    assert!(mbox.messages >= corpus.len() as u64 - 1);

    // Which cases did not make it in; the test output says, for a person
    // reading it. The kinds are synthetic names.
    let failed: u64 = maildir.errors.values().sum();
    println!(
        "{} cases: {} imported, {failed} counted as errors {:?}",
        corpus.len(),
        maildir.imported,
        maildir.errors
    );
    assert!(
        maildir.imported as usize >= corpus.len() - 3,
        "almost all broken mail is still kept: {maildir:?}"
    );
    use_everything(&core);
}

#[test]
fn mbox_with_unescaped_from_lines() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("odd.mbox");
    std::fs::write(
        &path,
        "Subject: text before the first separator\n\nstray\n\n\
         From - Mon Mar  2 10:00:00 2026\nSubject: one\n\nFrom the start, unescaped.\n\n\
         From here on, after a blank line, but not a separator.\nFrom: not a header\n\n\
         From - Mon Mar  2 10:01:00 2026\n\n\
         From - Mon Mar  2 10:02:00 2026\nSubject: after an empty message\n\nbody\n\n\
         From \nSubject: a From line without a date, so still the message above\n\nbody\n\n\
         From - Mon Mar  2 10:03:00 2026\n",
    )
    .unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    // It does not start like an mbox, so it is not taken for one unless
    // the user says it is.
    assert!(
        core.import(&path, &ImportOptions::default()).is_err(),
        "detection refuses it"
    );
    let r = import_as(&core, &path, Some(ImportKind::Mbox));
    assert_eq!(r.messages, 4, "{r:?}");
    // Body lines that start with "From " stay in their message.
    let one = core
        .search("unescaped \"not a separator\"", &SearchOptions::default())
        .unwrap();
    assert_eq!(one.total, 1);
    let after = core
        .search("\"without a date\"", &SearchOptions::default())
        .unwrap();
    assert_eq!(after.messages[0].subject, "after an empty message");
    use_everything(&core);
}

#[test]
fn damaged_mail_is_imported_or_counted() {
    let raws = malformed::damaged(3000, 77);
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    malformed::write(&src, &raws).unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    let r = import(&core, &src.join("maildir"));
    assert_eq!(r.messages, raws.len() as u64);
    println!(
        "{} damaged: {} imported, errors {:?}",
        raws.len(),
        r.imported,
        r.errors
    );
    import(&core, &src.join("mail.mbox"));
    use_everything(&core);
}
