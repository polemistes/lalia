// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! M1 bulk actions: dry run, execute, undo; the trash and its retention.

use std::collections::BTreeSet;

use lalia_core::Core;
use lalia_core::boxes::MailBoxInput;
use lalia_core::bulk::{BulkAction, BulkRequest};
use lalia_core::import::ImportOptions;
use lalia_core::query::parse;
use lalia_core::scope::{Scope, ScopeLocation};
use lalia_core::settings::Settings;
use lalia_core::tags::TagInput;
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
        scope: Scope::default(),
        dry_run,
    }
}

#[test]
fn dry_run_execute_undo_for_every_action() {
    let (_d, core) = setup();
    let target = core
        .save_box(&MailBoxInput {
            id: None,
            name: "Bulk".into(),
            color: None,
            stay_until_read: false,
            notify: true,
        })
        .unwrap();
    core.save_box(&MailBoxInput {
        id: None,
        name: "Before".into(),
        color: None,
        stay_until_read: false,
        notify: true,
    })
    .unwrap();
    // Some of the mail the actions change is in another box already, and
    // some has the tag already: undo must put back exactly that.
    core.move_to_box(
        "before",
        &ids(&core, "has:attachment larger:20K")
            .into_iter()
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let tag = core
        .save_tag(&TagInput {
            id: None,
            name: "Pile".into(),
            color: None,
        })
        .unwrap();
    core.tag_messages(
        "pile",
        &ids(&core, "has:list").into_iter().collect::<Vec<_>>(),
    )
    .unwrap();
    let off: Vec<i64> = ids(&core, "has:attachment has:list").into_iter().collect();
    assert!(!off.is_empty());
    core.untag_messages("pile", &off).unwrap();
    let cases: Vec<(BulkAction, &str, &str)> = vec![
        // action, query, query that holds for every changed message after
        (BulkAction::MarkRead, "has:attachment", "is:read"),
        (BulkAction::MarkUnread, "larger:10K", "is:unread"),
        (BulkAction::Flag, "has:list", "is:flagged"),
        (BulkAction::Unflag, "is:flagged", "is:unflagged"),
        (
            BulkAction::MoveToBox {
                target: "bulk".into(),
            },
            "has:attachment",
            "box:bulk",
        ),
        (BulkAction::ToInbox, "has:attachment", "box:none"),
        (
            BulkAction::AddTag { tag: "pile".into() },
            "has:attachment",
            "tag:pile",
        ),
        (
            BulkAction::RemoveTag {
                tag: tag.id.clone(),
            },
            "larger:5K",
            "-tag:pile",
        ),
        (BulkAction::Trash, "has:list", "in:trash"),
        (BulkAction::Restore, "larger:5K", "-in:trash"),
    ];
    for (action, query, after) in cases {
        type State = (i64, bool, bool, Option<i64>, Option<String>);
        let snapshot = |core: &Core| -> Vec<State> {
            core.db()
                .conn()
                .prepare(
                    "SELECT id, is_read, is_flagged, trashed_at IS NOT NULL,
                            (SELECT count(*) || coalesce(max(box_id || source), '') FROM box_messages b WHERE b.message_id = m.id)
                            || '/' || (SELECT count(*) FROM placed_by_hand p WHERE p.message_id = m.id)
                            || '/' || (SELECT coalesce(group_concat(tag_id), '') FROM (SELECT tag_id FROM message_tags t WHERE t.message_id = m.id ORDER BY tag_id))
                            || '/' || (SELECT coalesce(group_concat(tag_id), '') FROM (SELECT tag_id FROM tag_removals t WHERE t.message_id = m.id ORDER BY tag_id))
                            FROM messages m ORDER BY id",
                )
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, Option<i64>>(3)?, r.get(4)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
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
        assert!(snapshot(&core) != before, "{action:?} changed nothing");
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
    assert_eq!(log.len(), 11);
    assert!(log.windows(2).all(|p| p[0].id > p[1].id));
    assert_eq!(log.iter().filter(|r| r.undone_at.is_some()).count(), 10);
    // Recorded with the ids, so undo survives a rename.
    for action in [
        BulkAction::MoveToBox { target: target.id },
        BulkAction::AddTag { tag: tag.id },
    ] {
        assert!(log.iter().any(|r| r.action == action));
    }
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
    for action in [
        BulkAction::MoveToBox {
            target: "nope".into(),
        },
        BulkAction::AddTag { tag: "nope".into() },
        BulkAction::RemoveTag { tag: "nope".into() },
    ] {
        assert!(core.bulk(&req(action, "", true)).is_err());
    }
    assert!(core.undo_bulk(999).is_err());
    // An action that changes nothing is not recorded.
    let none = core
        .bulk(&req(BulkAction::MarkRead, "zzqqxxnothing", false))
        .unwrap();
    assert_eq!((none.changed, none.action_id), (0, None));
}

/// A bulk action changes what is shown: the query and the scope together.
#[test]
fn a_scope_narrows_a_bulk_action() {
    let (_d, core) = setup();
    let kept = ids(&core, "has:attachment");
    core.db()
        .conn()
        .execute_batch(
            "INSERT INTO accounts (id, name, email, created_at, updated_at) VALUES ('a', 'A', 'a@example.org', 0, 0);
             INSERT INTO folders (id, account_id, path) VALUES (1, 'a', 'INBOX');
             INSERT INTO locations (message_id, folder_id, uid) SELECT id, 1, id FROM messages WHERE id % 3 = 0;",
        )
        .unwrap();
    let request = BulkRequest {
        scope: Scope {
            location: ScopeLocation::Both,
            accounts: vec!["a".into()],
            ..Scope::default()
        },
        ..req(BulkAction::Trash, "has:attachment", false)
    };
    let dry = core
        .bulk(&BulkRequest {
            dry_run: true,
            ..request.clone()
        })
        .unwrap();
    let done = core.bulk(&request).unwrap();
    let want: BTreeSet<i64> = kept.into_iter().filter(|id| id % 3 == 0).collect();
    assert!(!want.is_empty());
    assert_eq!(ids(&core, "in:trash"), want);
    assert_eq!(
        (dry.changed, done.changed),
        (want.len() as u64, dry.changed)
    );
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

/// Acting on the messages selected in the list: their ids in one term,
/// however many they are. Only a short form is kept in the list of actions.
#[test]
fn many_selected_messages() {
    let (_d, core) = setup();
    let all = core
        .matching_ids(&lalia_core::query::parse("is:unflagged").unwrap())
        .unwrap();
    assert!(all.len() > 1000);
    let joined = |sep: &str| {
        all.iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(sep)
    };
    let ids = format!("id:{}", joined(","));
    let p = core
        .bulk(&BulkRequest {
            action: BulkAction::Flag,
            query: ids.clone(),
            scope: Scope::default(),
            dry_run: false,
        })
        .unwrap();
    assert_eq!((p.matched, p.changed), (all.len() as u64, all.len() as u64));
    let log = core.list_bulk_actions(1).unwrap();
    assert!(log[0].query.starts_with("id:") && log[0].query.len() < 600);
    let undone = core.undo_bulk(p.action_id.unwrap()).unwrap();
    assert_eq!(undone.changed, all.len() as u64);

    // The same text comes back from the syntax tree.
    let q = lalia_core::query::parse(&ids).unwrap();
    assert_eq!(lalia_core::query::print(&q), ids);
    // A list longer than any other query may be.
    let long = format!("id:{}", vec!["123456"; 100_000].join(","));
    assert!(lalia_core::query::parse(&long).is_ok());
    assert!(lalia_core::query::parse(&"from:a ".repeat(3000)).is_err());
    for bad in ["id:1,", "id:,", "id:1,x"] {
        assert!(
            core.matching_ids(&lalia_core::query::parse(bad).unwrap())
                .is_err(),
            "{bad} accepted"
        );
    }
}
