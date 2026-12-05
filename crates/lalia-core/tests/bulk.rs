// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! M1 bulk actions: dry run, execute, undo; the trash and its retention.

use std::collections::BTreeSet;

use lalia_core::Core;
use lalia_core::bulk::{BulkAction, BulkRequest};
use lalia_core::categories::{CategoryInput, InboxPolicy};
use lalia_core::import::ImportOptions;
use lalia_core::query::parse;
use lalia_core::settings::Settings;
use lalia_testkit::fixtures::mbox::{MboxOptions, write_mbox};
use lalia_testkit::fixtures::{Config, Message, generate};

fn setup() -> (tempfile::TempDir, Core) {
    let fx = generate(&Config {
        count: 1200,
        seed: 77,
        large_every: 0,
    });
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("a.mbox");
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
    (dir, core)
}

fn ids(core: &Core, q: &str) -> BTreeSet<i64> {
    core.matching_ids(&parse(q).unwrap())
        .unwrap()
        .into_iter()
        .collect()
}

fn req(action: BulkAction, query: &str, dry_run: bool) -> BulkRequest {
    BulkRequest {
        action,
        query: query.into(),
        dry_run,
    }
}

#[test]
fn dry_run_execute_undo_for_every_action() {
    let (_d, core) = setup();
    let cat = core
        .save_category(&CategoryInput {
            id: None,
            name: "Bulk".into(),
            color: None,
            inbox_policy: InboxPolicy::Always,
        })
        .unwrap();
    let cases: Vec<(BulkAction, &str, &str)> = vec![
        // action, query, query that holds for every changed message after
        (BulkAction::MarkRead, "has:attachment", "is:read"),
        (BulkAction::MarkUnread, "larger:10K", "is:unread"),
        (BulkAction::Flag, "has:list", "is:flagged"),
        (BulkAction::Unflag, "is:flagged", "is:unflagged"),
        (
            BulkAction::AssignCategory {
                category: "bulk".into(),
            },
            "has:attachment",
            "category:bulk",
        ),
        (
            BulkAction::UnassignCategory {
                category: cat.id.clone(),
            },
            "has:attachment larger:20K",
            "-category:bulk",
        ),
        (BulkAction::Trash, "has:list", "in:trash"),
        (BulkAction::Restore, "larger:5K", "-in:trash"),
    ];
    for (action, query, after) in cases {
        let snapshot = |core: &Core| -> Vec<(i64, bool, bool, Option<i64>, i64)> {
            core.db()
                .conn()
                .prepare(
                    "SELECT id, is_read, is_flagged, trashed_at IS NOT NULL,
                            (SELECT count(*) FROM message_categories mc WHERE mc.message_id = m.id) FROM messages m ORDER BY id",
                )
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, Option<i64>>(3)?, r.get(4)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        if matches!(action, BulkAction::UnassignCategory { .. }) {
            // The assign case was undone; give the category members.
            core.bulk(&req(
                BulkAction::AssignCategory {
                    category: cat.id.clone(),
                },
                "has:attachment",
                false,
            ))
            .unwrap();
        }
        let before = snapshot(&core);
        let dry = core.bulk(&req(action.clone(), query, true)).unwrap();
        assert!(dry.dry_run && dry.action_id.is_none());
        assert_eq!(
            snapshot(&core),
            before,
            "dry run of {action:?} changed something"
        );
        assert!(
            dry.changed > 0,
            "{action:?} on {query} changes nothing; pick another query"
        );
        assert!(dry.changed <= dry.matched);

        let done = core.bulk(&req(action.clone(), query, false)).unwrap();
        assert_eq!(done.changed, dry.changed, "{action:?}");
        assert_eq!(done.total_size, dry.total_size);
        let id = done.action_id.unwrap();
        // Every changed message now satisfies `after`.
        let changed: BTreeSet<i64> = core
            .db()
            .conn()
            .prepare("SELECT message_id FROM bulk_action_messages WHERE action_id = ?1")
            .unwrap()
            .query_map([id], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(changed.len() as u64, done.changed);
        let wants_trash = after.contains("in:trash");
        let sat = ids(
            &core,
            &if wants_trash {
                after.to_string()
            } else {
                format!("({after}) OR in:trash")
            },
        );
        assert!(
            changed.is_subset(&sat),
            "{action:?}: not all changed messages satisfy {after}"
        );
        assert_ne!(snapshot(&core), before);
        // Running it again changes nothing.
        assert_eq!(
            core.bulk(&req(action.clone(), query, true))
                .unwrap()
                .changed,
            0,
            "{action:?}"
        );

        let undo = core.undo_bulk(id).unwrap();
        assert_eq!(undo.changed, done.changed);
        assert_eq!(
            snapshot(&core),
            before,
            "undo of {action:?} did not restore the state"
        );
        assert!(core.undo_bulk(id).is_err());
        // Leave a trashed set for the Restore case.
        if matches!(action, BulkAction::Trash) {
            core.bulk(&req(BulkAction::Trash, "larger:5K", false))
                .unwrap();
        }
    }
    let log = core.list_bulk_actions(100).unwrap();
    assert_eq!(log.len(), 10);
    assert!(log.windows(2).all(|p| p[0].id > p[1].id));
    assert_eq!(log.iter().filter(|r| r.undone_at.is_some()).count(), 8);
    // Recorded with the category's id, so undo survives a rename.
    assert!(log.iter().any(|r| r.action
        == BulkAction::AssignCategory {
            category: cat.id.clone()
        }));
}

#[test]
fn restore_runs_on_the_trash_and_bad_input_is_refused() {
    let (_d, core) = setup();
    let t = core
        .bulk(&req(BulkAction::Trash, "has:attachment", false))
        .unwrap();
    assert!(t.changed > 0);
    assert!(ids(&core, "has:attachment").is_empty());
    let r = core.bulk(&req(BulkAction::Restore, "", true)).unwrap();
    assert_eq!(r.matched, t.changed);
    let r = core.bulk(&req(BulkAction::Restore, "", false)).unwrap();
    assert_eq!(r.changed, t.changed);
    assert!(ids(&core, "in:trash").is_empty());
    assert!(core.bulk(&req(BulkAction::Trash, "frm:x", true)).is_err());
    assert!(
        core.bulk(&req(BulkAction::Trash, "is:read group:year", true))
            .is_err()
    );
    assert!(
        core.bulk(&req(
            BulkAction::AssignCategory {
                category: "nope".into()
            },
            "",
            true
        ))
        .is_err()
    );
    assert!(core.undo_bulk(999).is_err());
    // An action that changes nothing is not recorded.
    let none = core
        .bulk(&req(BulkAction::MarkRead, "zzqqxxnothing", false))
        .unwrap();
    assert_eq!((none.changed, none.action_id), (0, None));
}

#[test]
fn empty_trash_respects_retention_and_servers() {
    let (_d, core) = setup();
    assert_eq!(core.settings().unwrap(), Settings::default());
    let all = ids(&core, "");
    let t = core
        .bulk(&req(BulkAction::Trash, "has:list", false))
        .unwrap();
    let trashed = ids(&core, "in:trash");
    assert_eq!(trashed.len() as u64, t.changed);

    // Nothing is due yet.
    let p = core.empty_trash(None, false).unwrap();
    assert_eq!((p.messages, p.not_yet_due), (0, t.changed));

    // Age them past the retention period; one has a server copy.
    let (on_server, hashes): (i64, Vec<String>) = {
        let conn = core.db().conn();
        conn.execute(
            "UPDATE messages SET trashed_at = trashed_at - 31 * 86400 WHERE trashed_at IS NOT NULL",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO accounts (id, name, email, created_at, updated_at) VALUES ('a', 'A', 'a@example.org', 0, 0)", [])
            .unwrap();
        conn.execute(
            "INSERT INTO folders (id, account_id, path) VALUES (1, 'a', 'INBOX')",
            [],
        )
        .unwrap();
        let first = *trashed.iter().next().unwrap();
        conn.execute(
            "INSERT INTO locations (message_id, folder_id, uid) VALUES (?1, 1, 1)",
            [first],
        )
        .unwrap();
        let hashes = conn
            .prepare("SELECT hash FROM messages WHERE trashed_at IS NOT NULL AND id != ?1")
            .unwrap()
            .query_map([first], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        (first, hashes)
    };
    let dry = core.empty_trash(None, true).unwrap();
    assert_eq!(dry.messages, t.changed - 1);
    assert_eq!(dry.kept_on_server, 1);
    assert!(dry.bytes > 0);
    assert_eq!(ids(&core, "in:trash"), trashed);

    // A longer retention keeps them.
    core.save_settings(&Settings {
        trash_retention_days: 60,
        ..Settings::default()
    })
    .unwrap();
    assert_eq!(core.empty_trash(None, true).unwrap().messages, 0);
    assert!(
        core.save_settings(&Settings {
            trash_retention_days: 100_000,
            ..Settings::default()
        })
        .is_err()
    );

    let done = core.empty_trash(Some(30), false).unwrap();
    assert_eq!(done.messages, t.changed - 1);
    assert_eq!(ids(&core, "in:trash"), [on_server].into_iter().collect());
    for h in &hashes {
        assert!(!core.store().contains(h), "stored file left behind");
    }
    // The rest is untouched and searchable; the purged are gone from search.
    let left: BTreeSet<i64> = all.difference(&trashed).copied().collect();
    assert_eq!(ids(&core, ""), left);
    assert!(ids(&core, "in:trash has:list").len() <= 1);
    // Undoing the trash action now restores only what is left.
    let undo = core.undo_bulk(t.action_id.unwrap()).unwrap();
    assert_eq!(undo.changed, 1);
    core.store()
        .verify(
            &core
                .db()
                .conn()
                .query_row(
                    "SELECT hash FROM messages WHERE id = ?1",
                    [on_server],
                    |r| r.get::<_, String>(0),
                )
                .unwrap(),
        )
        .unwrap();
}
