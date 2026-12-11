// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! M1 duplicate detection: every planted duplicate is found at its level
//! (identical bytes, same Message-ID, same sender/date/body), nothing else
//! is reported, and removing duplicates can be undone.

use std::collections::{BTreeSet, HashMap};

use lalia_core::Core;
use lalia_core::duplicates::{DuplicateLevel, DuplicateOptions, PlaceKind};
use lalia_core::import::ImportOptions;
use lalia_core::query::parse;
use lalia_testkit::fixtures::mbox::{MboxOptions, write_mbox, write_thunderbird_tree};
use lalia_testkit::fixtures::{Config, DupLevel, Fixture, Message, generate};

fn id_by_hash(core: &Core) -> HashMap<String, i64> {
    core.db()
        .conn()
        .prepare("SELECT hash, id FROM messages")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn all(core: &Core) -> lalia_core::duplicates::DuplicateReport {
    core.find_duplicates(&DuplicateOptions {
        query: None,
        offset: 0,
        limit: u64::MAX,
    })
    .unwrap()
}

/// Check the report against the planted duplicates in the manifest.
fn check_planted(core: &Core, fx: &Fixture) {
    let ids = id_by_hash(core);
    let report = all(core);
    let m = &fx.manifest;
    let planted: Vec<_> = m
        .entries
        .iter()
        .filter_map(|e| e.duplicate.as_ref().map(|d| (e, d)))
        .collect();
    let n = |l: DupLevel| planted.iter().filter(|(_, d)| d.level == l).count() as u64;
    assert!(n(DupLevel::Identical) > 0 && n(DupLevel::MessageId) > 0 && n(DupLevel::Content) > 0);

    // Group membership by message id.
    let mut group_of: HashMap<i64, usize> = HashMap::new();
    for (gi, g) in report.groups.iter().enumerate() {
        group_of.insert(g.keep.id, gi);
        for o in &g.others {
            group_of.insert(o.message.id, gi);
        }
    }
    for &(e, d) in &planted {
        let src = &m.entries[d.of];
        let src_id = ids[&src.sha256];
        let dup_id = ids[&e.sha256];
        match d.level {
            DupLevel::Identical => {
                assert_eq!(src_id, dup_id, "identical copies are stored once");
                let g = &report.groups[group_of[&src_id]];
                assert_eq!(g.keep.id, src_id);
                assert!(g.keep.copies() >= 2);
                assert!(g.keep.places.iter().all(|p| p.kind == PlaceKind::Import));
            }
            DupLevel::MessageId | DupLevel::Content => {
                assert_ne!(src_id, dup_id);
                let g = &report.groups[group_of[&src_id]];
                assert_eq!(group_of[&dup_id], group_of[&src_id], "planted pair split");
                assert_eq!(
                    g.others.len(),
                    1,
                    "{:?} {:?}",
                    d.level,
                    g.others
                        .iter()
                        .map(|o| (o.level, o.message.id))
                        .collect::<Vec<_>>()
                );
                let want = if d.level == DupLevel::MessageId {
                    DuplicateLevel::MessageId
                } else {
                    DuplicateLevel::Content
                };
                assert_eq!(g.others[0].level, want);
                // The first imported one is kept.
                assert_eq!(g.keep.id, src_id.min(dup_id));
            }
        }
    }
    assert_eq!(report.identical, n(DupLevel::Identical));
    assert_eq!(report.message_id, n(DupLevel::MessageId));
    assert_eq!(report.content, n(DupLevel::Content));
    assert_eq!(
        report.total_groups as usize,
        m.entries.iter().filter(|e| e.duplicate.is_some()).count()
    );
}

#[test]
fn finds_planted_duplicates_in_one_mbox() {
    let fx = generate(&Config {
        count: 3000,
        seed: 5,
        large_every: 0,
    });
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("all.mbox");
    let msgs: Vec<&Message> = fx.messages.iter().collect();
    write_mbox(
        std::fs::File::create(&mbox).unwrap(),
        &msgs,
        &[],
        MboxOptions::default(),
    )
    .unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    check_planted(&core, &fx);
    // Identical copies in one folder are counted there.
    let r = all(&core);
    let g = r.groups.iter().find(|g| g.others.is_empty()).unwrap();
    assert_eq!(g.keep.places.len(), 1);
    assert_eq!(g.keep.places[0].copies, 2);
    assert_eq!(g.keep.places[0].name, "all.mbox");

    // Importing the same file again changes nothing.
    core.import(&mbox, &ImportOptions::default()).unwrap();
    assert_eq!(all(&core), r);
}

#[test]
fn finds_planted_duplicates_across_folders() {
    let fx = generate(&Config {
        count: 2000,
        seed: 6,
        large_every: 0,
    });
    let dir = tempfile::tempdir().unwrap();
    let tb = dir.path().join("tb");
    write_thunderbird_tree(&tb, &fx, MboxOptions::default()).unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    core.import(&tb, &ImportOptions::default()).unwrap();
    check_planted(&core, &fx);
    // Identical copies in two folders show both places.
    let r = all(&core);
    let g = r.groups.iter().find(|g| g.others.is_empty()).unwrap();
    assert_eq!(g.keep.places.len(), 2, "{:?}", g.keep.places);
    assert!(
        g.keep
            .places
            .iter()
            .any(|p| p.name == "INBOX" || p.name == "Backup")
    );
}

#[test]
fn query_scope_and_paging() {
    let fx = generate(&Config {
        count: 2000,
        seed: 8,
        large_every: 0,
    });
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("all.mbox");
    let msgs: Vec<&Message> = fx.messages.iter().collect();
    write_mbox(
        std::fs::File::create(&mbox).unwrap(),
        &msgs,
        &[],
        MboxOptions::default(),
    )
    .unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    let full = all(&core);
    let mut seen = Vec::new();
    let mut off = 0;
    loop {
        let p = core
            .find_duplicates(&DuplicateOptions {
                query: None,
                offset: off,
                limit: 7,
            })
            .unwrap();
        assert_eq!(p.total_groups, full.total_groups);
        if p.groups.is_empty() {
            break;
        }
        seen.extend(p.groups);
        off += 7;
    }
    assert_eq!(seen, full.groups);
    // Scope: only groups touching the query.
    let scoped = core
        .find_duplicates(&DuplicateOptions {
            query: Some("has:attachment".into()),
            offset: 0,
            limit: u64::MAX,
        })
        .unwrap();
    let att: BTreeSet<i64> = core
        .matching_ids(&parse("has:attachment").unwrap())
        .unwrap()
        .into_iter()
        .collect();
    assert!(scoped.total_groups > 0 && scoped.total_groups < full.total_groups);
    for g in &scoped.groups {
        assert!(att.contains(&g.keep.id) || g.others.iter().any(|o| att.contains(&o.message.id)));
    }
    assert!(
        core.find_duplicates(&DuplicateOptions {
            query: Some("frm:x".into()),
            ..Default::default()
        })
        .is_err()
    );
}

#[test]
fn trash_duplicates_merges_state_and_undoes() {
    let fx = generate(&Config {
        count: 2000,
        seed: 9,
        large_every: 0,
    });
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("all.mbox");
    let msgs: Vec<&Message> = fx.messages.iter().collect();
    write_mbox(
        std::fs::File::create(&mbox).unwrap(),
        &msgs,
        &[],
        MboxOptions::default(),
    )
    .unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    let before = all(&core);
    let separate = before.message_id + before.content;
    let dup_yes = core
        .matching_ids(&parse("duplicate:yes").unwrap())
        .unwrap()
        .len() as u64;
    assert_eq!(dup_yes, 2 * separate);

    // Give one duplicate a flag, a box and a tag the kept copy lacks.
    let g = before.groups.iter().find(|g| !g.others.is_empty()).unwrap();
    let (keep, other) = (g.keep.id, g.others[0].message.id);
    {
        let conn = core.db().conn();
        conn.execute(
            "UPDATE messages SET is_flagged = 0, is_read = 0 WHERE id = ?1",
            [keep],
        )
        .unwrap();
        conn.execute(
            "UPDATE messages SET is_flagged = 1, is_read = 1 WHERE id = ?1",
            [other],
        )
        .unwrap();
    }
    core.save_box(&lalia_core::boxes::MailBoxInput {
        id: None,
        name: "Saved".into(),
        color: None,
        stay_until_read: true,
        notify: true,
    })
    .unwrap();
    core.move_to_box("saved", &[other]).unwrap();
    core.save_tag(&lalia_core::tags::TagInput {
        id: None,
        name: "Receipt".into(),
        color: None,
    })
    .unwrap();
    core.tag_messages("receipt", &[other]).unwrap();

    let total = core.matching_ids(&parse("").unwrap()).unwrap().len() as u64;
    let dry = core.trash_duplicates(None, true).unwrap();
    assert_eq!(dry.changed, separate);
    assert_eq!(dry.action_id, None);
    assert_eq!(
        core.matching_ids(&parse("").unwrap()).unwrap().len() as u64,
        total
    );

    let done = core.trash_duplicates(None, false).unwrap();
    assert_eq!(done.changed, separate);
    assert_eq!(
        core.matching_ids(&parse("").unwrap()).unwrap().len() as u64,
        total - separate
    );
    assert!(
        core.matching_ids(&parse("duplicate:yes").unwrap())
            .unwrap()
            .is_empty()
    );
    let after = all(&core);
    assert_eq!(after.message_id + after.content, 0);
    assert_eq!(after.identical, before.identical);
    // The kept copy took over the flag, read state, box and tag.
    let (f, r): (bool, bool) = core
        .db()
        .conn()
        .query_row(
            "SELECT is_flagged, is_read FROM messages WHERE id = ?1",
            [keep],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(f && r);
    assert_eq!(core.message_box(keep).unwrap().unwrap().name, "Saved");
    assert!(
        core.message_tags(keep)
            .unwrap()
            .iter()
            .any(|t| t.name == "Receipt")
    );
    // In the trash, they are found with in:trash.
    assert_eq!(
        core.matching_ids(&parse("in:trash").unwrap())
            .unwrap()
            .len() as u64,
        separate
    );

    // Undo puts them back.
    let undo = core.undo_bulk(done.action_id.unwrap()).unwrap();
    assert_eq!(undo.changed, separate);
    assert_eq!(
        core.matching_ids(&parse("").unwrap()).unwrap().len() as u64,
        total
    );
    assert_eq!(all(&core).message_id + all(&core).content, separate);
    assert!(core.undo_bulk(done.action_id.unwrap()).is_err());
}

#[test]
fn finds_planted_duplicates_for_many_seeds() {
    for seed in 100..108 {
        let fx = generate(&Config {
            count: 1500,
            seed,
            large_every: 0,
        });
        let dir = tempfile::tempdir().unwrap();
        let mbox = dir.path().join("all.mbox");
        let msgs: Vec<&Message> = fx.messages.iter().collect();
        write_mbox(
            std::fs::File::create(&mbox).unwrap(),
            &msgs,
            &[],
            MboxOptions::default(),
        )
        .unwrap();
        let core = Core::open(dir.path().join("data")).unwrap();
        core.import(&mbox, &ImportOptions::default()).unwrap();
        check_planted(&core, &fx);
    }
}
