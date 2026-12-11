// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Boxes, filters and tags on mail that is already here: a rule from a
//! message's features, runs on existing and new mail, placing by hand,
//! replies, the Junk box, the Inbox, Sent and Drafts.

use std::collections::BTreeSet;

use lalia_core::Core;
use lalia_core::boxes::{JUNK_BOX_ID, MailBoxInput, PlacementSource};
use lalia_core::import::ImportOptions;
use lalia_core::query::parse;
use lalia_core::reader::FlagChange;
use lalia_core::rules::{JUNK_RULE_ID, RuleInput, SuggestionKind};
use lalia_core::scope::Scope;
use lalia_core::tags::TagInput;
use lalia_testkit::fixtures::mbox::{MboxOptions, write_mbox};
use lalia_testkit::fixtures::{Config, Message, generate};

fn write_fixture(dir: &std::path::Path, name: &str, count: usize, seed: u64) -> std::path::PathBuf {
    let fx = generate(&Config {
        count,
        seed,
        large_every: 0,
    });
    let path = dir.join(name);
    let msgs: Vec<&Message> = fx.messages.iter().collect();
    write_mbox(
        std::fs::File::create(&path).unwrap(),
        &msgs,
        &[],
        MboxOptions::default(),
    )
    .unwrap();
    path
}

fn setup(count: usize) -> (tempfile::TempDir, Core) {
    let dir = tempfile::tempdir().unwrap();
    let mbox = write_fixture(dir.path(), "a.mbox", count, 42);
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

fn mail_box(core: &Core, name: &str) -> String {
    core.save_box(&MailBoxInput {
        id: None,
        name: name.into(),
        color: None,
        stay_until_read: false,
        notify: true,
    })
    .unwrap()
    .id
}

fn tag(core: &Core, name: &str) -> String {
    core.save_tag(&TagInput {
        id: None,
        name: name.into(),
        color: None,
    })
    .unwrap()
    .id
}

fn input(q: &str, target: Option<&str>, tags: &[&str]) -> RuleInput {
    RuleInput {
        id: None,
        query: q.into(),
        box_id: target.map(Into::into),
        tags: tags.iter().map(|t| t.to_string()).collect(),
        enabled: true,
    }
}

fn rule(core: &Core, q: &str, target: &str) -> String {
    core.save_rule(&input(q, Some(target), &[])).unwrap().id
}

fn members(core: &Core, target: &str) -> BTreeSet<i64> {
    ids(core, &format!("box:{target}"))
}

/// What a run added to each box, by name.
fn added(run: &lalia_core::rules::RuleRun) -> Vec<(&str, u64)> {
    run.boxes.iter().map(|b| (&b.name[..], b.added)).collect()
}

/// A message for the small hand-made mailboxes. `headers` are further
/// header lines.
fn mail(id: &str, from: &str, to: &str, headers: &str) -> String {
    format!(
        "From - Mon Jan  1 10:00:00 2024\nMessage-ID: <{id}@example.org>\nDate: Mon, 1 Jan 2024 10:00:00 +0000\n\
         From: {from}\nTo: {to}\nSubject: {id}\n{headers}Content-Type: text/plain\n\nBody of {id}\n\n"
    )
}

/// Import messages from a file of this name.
fn import(core: &Core, file: &str, mails: &[String]) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(file);
    std::fs::write(&path, mails.concat()).unwrap();
    let r = core.import(&path, &ImportOptions::default()).unwrap();
    assert!(r.errors.is_empty(), "{:?}", r.errors);
}

/// The message with this subject (each made by [`mail`]).
fn id(core: &Core, subject: &str) -> i64 {
    core.db()
        .conn()
        .query_row(
            "SELECT id FROM messages WHERE subject = ?1",
            [subject],
            |r| r.get(0),
        )
        .unwrap()
}

fn place(core: &Core, subject: &str) -> Option<(String, PlacementSource)> {
    core.message_box(id(core, subject))
        .unwrap()
        .map(|p| (p.name, p.source))
}

fn in_box(name: &str, source: PlacementSource) -> Option<(String, PlacementSource)> {
    Some((name.into(), source))
}

fn own(core: &Core, address: &str) {
    core.db()
        .conn()
        .execute(
            "INSERT INTO accounts (id, name, email, created_at, updated_at) VALUES ('me', 'Me', ?1, 0, 0)",
            [address],
        )
        .unwrap();
}

#[test]
fn rule_from_message_features_and_retroactive_run() {
    let (_d, core) = setup(1500);
    let msg: i64 = core
        .db()
        .conn()
        .query_row(
            "SELECT id FROM messages WHERE list_id IS NOT NULL ORDER BY id LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let sugg = core.suggest_rules(msg).unwrap();
    let kinds: Vec<SuggestionKind> = sugg.iter().map(|s| s.kind).collect();
    for k in [
        SuggestionKind::Sender,
        SuggestionKind::Domain,
        SuggestionKind::List,
        SuggestionKind::Subject,
    ] {
        assert!(kinds.contains(&k), "missing {k:?} in {kinds:?}");
    }
    for s in &sugg {
        let found = ids(&core, &s.query);
        assert_eq!(found.len() as u64, s.matches, "{}", s.query);
        assert!(
            found.contains(&msg),
            "{} does not find its own message",
            s.query
        );
    }
    let list = sugg
        .iter()
        .find(|s| s.kind == SuggestionKind::List)
        .unwrap();
    assert!(list.matches > 5);
    let matching = ids(&core, &list.query);

    mail_box(&core, "Lists");
    let new = input(&list.query, Some("lists"), &[]);
    let preview = core.preview_rule(&new).unwrap();
    assert_eq!(preview.matches, list.matches);
    assert!(preview.run.dry_run);
    // The replies to list mail that are not list mail themselves go along.
    let total = preview.run.boxes[0].added;
    assert!(total >= list.matches);
    // The same with a box and a tag that are still to be made.
    let planned = core
        .preview_rule(&input(&new.query, Some("Not made yet"), &["Nor this"]))
        .unwrap();
    assert_eq!(added(&planned.run), [("Not made yet", total)]);
    assert_eq!(
        (&planned.run.tags[0].name[..], planned.run.tags[0].added),
        ("Nor this", list.matches)
    );
    assert_eq!(core.list_boxes().unwrap().len(), 2, "with Junk");
    assert!(core.get_tag("Nor this").is_err());
    let r = core.save_rule(&new).unwrap();
    // Neither a preview nor saving a rule touches existing mail.
    assert!(members(&core, "lists").is_empty());
    assert_eq!(core.list_rules().unwrap().len(), 2, "with the Junk rule");

    // A dry run counts and writes nothing.
    let dry = core.run_rules(Some(&r.id), true).unwrap();
    assert!(dry.dry_run);
    assert_eq!(added(&dry), [("Lists", total)]);
    assert!(members(&core, "lists").is_empty());

    let run = core.run_rules(Some(&r.id), false).unwrap();
    assert_eq!(added(&run), [("Lists", total)]);
    let now = members(&core, "lists");
    assert_eq!(now.len() as u64, total);
    assert!(matching.is_subset(&now));
    let b = core.get_box("LISTS").unwrap();
    assert_eq!(b.total, total);
    assert_eq!(b.unread, ids(&core, "box:lists is:unread").len() as u64);
    let p = core.message_box(msg).unwrap().unwrap();
    assert_eq!(
        (p.source, p.rule_id.as_deref()),
        (PlacementSource::Filter, Some(&r.id[..]))
    );
    // A second run adds nothing.
    assert!(core.run_rules(None, false).unwrap().boxes.is_empty());
    assert!(core.preview_rule(&new).unwrap().run.boxes.is_empty());
}

/// The first rule in the list that names a box decides; all rules that
/// match add their tags; a message is in one box only, and a later run
/// never moves it to another.
#[test]
fn one_list_of_rules() {
    let (_d, core) = setup(1500);
    mail_box(&core, "Files");
    mail_box(&core, "Big");
    let (t1, t2) = (tag(&core, "Attached"), tag(&core, "Heavy load"));
    let files = core
        .save_rule(&input("has:attachment", Some("files"), &["attached"]))
        .unwrap();
    let only_tags = core
        .save_rule(&input("larger:15K", None, &["heavy load", "attached"]))
        .unwrap();
    let big = core
        .save_rule(&input("larger:20K", Some("big"), &[]))
        .unwrap();
    assert_eq!(files.tags, [t1.as_str()]);
    assert_eq!(
        only_tags.tags.iter().collect::<BTreeSet<_>>(),
        [&t1, &t2].into_iter().collect()
    );
    let order = |core: &Core| -> Vec<String> {
        core.list_rules()
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect()
    };
    assert_eq!(
        order(&core),
        [JUNK_RULE_ID, &files.id, &only_tags.id, &big.id]
    );

    let att = ids(&core, "has:attachment");
    let large = ids(&core, "larger:20K");
    let heavy = ids(&core, "larger:15K");
    let both = att.intersection(&large).count();
    assert!(both > 0 && large.len() > both && heavy.len() > large.len());

    let dry = core.run_rules(None, true).unwrap();
    assert!(ids(&core, "has:box OR tag:attached OR tag:\"heavy load\"").is_empty());
    let run = core.run_rules(None, false).unwrap();
    assert_eq!((dry.boxes, dry.tags), (run.boxes.clone(), run.tags.clone()));
    let by_rule = |target: &str, rule: &str| -> BTreeSet<i64> {
        members(&core, target)
            .into_iter()
            .filter(|m| core.message_box(*m).unwrap().unwrap().rule_id.as_deref() == Some(rule))
            .collect()
    };
    assert_eq!(by_rule("files", &files.id), att);
    assert_eq!(
        by_rule("big", &big.id),
        large.difference(&att).copied().collect()
    );
    assert_eq!(
        ids(&core, "tag:attached"),
        att.union(&heavy).copied().collect()
    );
    assert_eq!(ids(&core, "tag:\"heavy load\""), heavy);
    let t = core.get_tag("heavy load").unwrap();
    assert_eq!(
        (t.total, &t.keyword[..]),
        (heavy.len() as u64, "heavy_load")
    );
    assert_eq!(
        run.tags.iter().find(|t| t.tag_id == t2).unwrap().added,
        t.total
    );
    // One box per message.
    assert!(members(&core, "files").is_disjoint(&members(&core, "big")));

    // The other way round, on new mail from the start.
    let order_now = [big.id.clone(), files.id.clone(), only_tags.id.clone()];
    core.order_rules(&order_now).unwrap();
    assert_eq!(order(&core)[0], JUNK_RULE_ID);
    assert_eq!(order(&core)[1..], order_now);
    // A run on existing mail moves nothing between boxes.
    let before = (members(&core, "files"), members(&core, "big"));
    let again = core.run_rules(None, false).unwrap();
    assert!(again.boxes.is_empty() && again.tags.is_empty());
    assert_eq!((members(&core, "files"), members(&core, "big")), before);
    // New mail goes by the new order.
    let more = tempfile::tempdir().unwrap();
    let b = write_fixture(more.path(), "b.mbox", 900, 7);
    core.import(&b, &ImportOptions::default()).unwrap();
    let new_large = ids(
        &core,
        "folder:b.mbox -folder:a.mbox larger:20K has:attachment",
    );
    assert!(!new_large.is_empty());
    assert!(new_large.is_subset(&members(&core, "big")));

    // A tag taken off by hand is not put back; a box and a tag that go
    // leave a rule without anything to do, which goes with them.
    let off: Vec<i64> = heavy.iter().take(3).copied().collect();
    assert_eq!(core.untag_messages("heavy load", &off).unwrap(), 3);
    assert!(core.run_rules(None, false).unwrap().tags.is_empty());
    assert!(ids(&core, "tag:\"heavy load\"").is_disjoint(&off.iter().copied().collect()));
    // Put on by hand again, it counts as any other.
    assert_eq!(core.tag_messages(&t2, &off[..1]).unwrap(), 1);
    assert!(ids(&core, "tag:\"heavy load\"").contains(&off[0]));
    core.delete_box("big").unwrap();
    assert!(core.get_rule(&big.id).is_err());
    core.delete_tag(&t2, false).unwrap();
    assert_eq!(core.get_rule(&only_tags.id).unwrap().tags, [t1.as_str()]);
    let d = core.delete_tag(&t1, true).unwrap();
    assert!(d.dry_run && d.messages > 0 && d.filters == 1);
    core.delete_tag(&t1, false).unwrap();
    assert!(core.get_rule(&only_tags.id).is_err());
    assert!(core.get_rule(&files.id).unwrap().tags.is_empty());
}

#[test]
fn rules_apply_to_new_mail() {
    let dir = tempfile::tempdir().unwrap();
    let a = write_fixture(dir.path(), "a.mbox", 800, 1);
    let b = write_fixture(dir.path(), "b.mbox", 800, 2);
    let core = Core::open(dir.path().join("data")).unwrap();
    mail_box(&core, "Rust");
    tag(&core, "From A");
    let q = "list:rust-users OR subject:borrow";
    rule(&core, q, "rust");
    core.save_rule(&input("folder:a.mbox", None, &["from a"]))
        .unwrap();

    core.import(&a, &ImportOptions::default()).unwrap();
    let after_a = members(&core, "rust");
    assert!(!ids(&core, q).is_empty());
    assert!(ids(&core, q).is_subset(&after_a));
    let all_a = ids(&core, "");
    assert_eq!(ids(&core, "tag:\"from a\""), all_a);

    // A dry-run import places nothing.
    core.import(
        &b,
        &ImportOptions {
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(members(&core, "rust"), after_a);

    core.import(&b, &ImportOptions::default()).unwrap();
    let after_b = members(&core, "rust");
    assert!(after_b.len() > after_a.len());
    assert!(ids(&core, q).is_subset(&after_b));
    // Mail from b that is not also in a does not have its tag.
    let only_b: BTreeSet<i64> = ids(&core, "folder:b.mbox")
        .difference(&all_a)
        .copied()
        .collect();
    assert!(!only_b.is_empty());
    assert!(ids(&core, "tag:\"from a\"").is_disjoint(&only_b));
    // Nothing left for a run on existing mail to do.
    let rest = core.run_rules(None, true).unwrap();
    assert!(rest.boxes.is_empty() && rest.tags.is_empty());
}

#[test]
fn placing_by_hand_wins_over_rules() {
    let (_d, core) = setup(1000);
    let files = mail_box(&core, "Files");
    mail_box(&core, "Other");
    let r_att = rule(&core, "has:attachment", "files");
    let r_big = rule(&core, "larger:30K", "files");
    core.run_rules(None, false).unwrap();
    let before = members(&core, "files");
    assert!(ids(&core, "has:attachment OR larger:30K").is_subset(&before));

    // Back to the Inbox by hand: rules do not move them again.
    let out: Vec<i64> = before.iter().take(3).copied().collect();
    let out_set: BTreeSet<i64> = out.iter().copied().collect();
    assert_eq!(core.to_inbox(&out).unwrap(), 3);
    assert_eq!(core.to_inbox(&out).unwrap(), 0);
    assert!(members(&core, "files").is_disjoint(&out_set));
    assert!(out_set.is_subset(&ids(&core, "in:inbox OR is:mine")));
    assert!(core.run_rules(None, false).unwrap().boxes.is_empty());
    assert!(members(&core, "files").is_disjoint(&out_set));

    // Into another box by hand: it stays there, and is in that one only.
    let moved = *before.iter().nth(10).unwrap();
    assert_eq!(core.move_to_box("other", &[moved]).unwrap(), 1);
    assert_eq!(core.move_to_box("other", &[moved]).unwrap(), 0);
    assert!(core.run_rules(None, false).unwrap().boxes.is_empty());
    assert_eq!(members(&core, "other"), [moved].into());
    assert!(!members(&core, "files").contains(&moved));
    assert_eq!(
        core.message_box(moved).unwrap().unwrap().source,
        PlacementSource::Hand
    );

    // Deleting a rule and the mail it placed: what was placed by hand stays.
    let kept = *before.iter().nth(12).unwrap();
    // By hand where a rule already put it: now by hand.
    core.move_to_box(&files, &[kept, out[0]]).unwrap();
    let of_rule: BTreeSet<i64> = members(&core, "files")
        .into_iter()
        .filter(|m| core.message_box(*m).unwrap().unwrap().rule_id.as_deref() == Some(&r_att[..]))
        .collect();
    let now = members(&core, "files");
    let removed = core.delete_rule(&r_att, true).unwrap();
    let after = members(&core, "files");
    assert!(removed > 0);
    assert_eq!(removed, (now.len() - after.len()) as u64);
    assert!(after.contains(&kept) && after.contains(&out[0]));
    // Those another rule also matches stay in the box, under that rule, and
    // so does an answer to mail that stays.
    let big: BTreeSet<i64> = ids(&core, "larger:30K");
    for m in &of_rule {
        let p = core.message_box(*m).unwrap();
        match p.map(|p| (p.source, p.rule_id)) {
            Some((PlacementSource::Filter, r)) => {
                assert_eq!(r.as_ref(), Some(&r_big));
                assert!(big.contains(m));
            }
            Some((source, _)) => assert_eq!(source, PlacementSource::Reply),
            None => assert!(!big.contains(m)),
        }
    }

    // Deleting a rule without its mail keeps the mail where it is.
    assert_eq!(core.delete_rule(&r_big, false).unwrap(), 0);
    assert_eq!(members(&core, "files"), after);

    // Deleting a box keeps the mail, which is in the Inbox again.
    let total = ids(&core, "").len();
    core.delete_box("other").unwrap();
    assert_eq!(ids(&core, "").len(), total);
    assert!(core.message_box(moved).unwrap().is_none());
    assert!(core.get_box("other").is_err());
    assert!(core.move_to_box("other", &[moved]).is_err());
    assert!(core.move_to_box("files", &[i64::MAX]).is_err());
}

/// Own mail and the mail of others go to the box of the message they
/// answer, when no rule places them, also when the answer came first.
#[test]
fn replies_follow_their_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(dir.path()).unwrap();
    own(&core, "me@example.org");
    mail_box(&core, "Board");
    mail_box(&core, "Choir");
    let r = rule(&core, "from:board@example.org", "board");
    rule(&core, "subject:choir", "choir");
    let (me, anna, board) = ("me@example.org", "anna@example.org", "board@example.org");
    import(
        &core,
        "a.mbox",
        &[
            mail("start", board, me, ""),
            mail("answer", me, anna, "In-Reply-To: <start@example.org>\n"),
            // Only References, and the nearest message is not known here.
            mail(
                "later",
                anna,
                me,
                "References: <start@example.org> <unknown@example.org>\n",
            ),
            // A rule goes before the conversation.
            mail("choir", anna, me, "In-Reply-To: <start@example.org>\n"),
            mail(
                "second",
                me,
                anna,
                "In-Reply-To: <choir@example.org>\nReferences: <start@example.org> <choir@example.org>\n",
            ),
            mail("alone", anna, me, ""),
            // Its parent comes with the next file.
            mail("early", me, anna, "In-Reply-To: <late-start@example.org>\n"),
            mail("early2", anna, me, "In-Reply-To: <early@example.org>\n"),
        ],
    );
    use PlacementSource::{Filter, Hand, Reply};
    assert_eq!(place(&core, "start"), in_box("Board", Filter));
    assert_eq!(place(&core, "answer"), in_box("Board", Reply));
    assert_eq!(place(&core, "later"), in_box("Board", Reply));
    assert_eq!(place(&core, "choir"), in_box("Choir", Filter));
    assert_eq!(place(&core, "second"), in_box("Choir", Reply));
    assert_eq!(place(&core, "alone"), None);
    assert_eq!(place(&core, "early"), None);

    import(&core, "b.mbox", &[mail("late-start", board, me, "")]);
    assert_eq!(place(&core, "early"), in_box("Board", Reply));
    assert_eq!(place(&core, "early2"), in_box("Board", Reply));

    // An answer to mail the user moved goes to its new box, and an answer
    // to mail back in the Inbox stays there.
    core.move_to_box("choir", &[id(&core, "alone")]).unwrap();
    core.to_inbox(&[id(&core, "second")]).unwrap();
    import(
        &core,
        "c.mbox",
        &[
            mail("to-alone", me, anna, "In-Reply-To: <alone@example.org>\n"),
            mail(
                "to-second",
                anna,
                me,
                "In-Reply-To: <second@example.org>\nReferences: <choir@example.org> <second@example.org>\n",
            ),
        ],
    );
    assert_eq!(place(&core, "alone"), in_box("Choir", Hand));
    assert_eq!(place(&core, "to-alone"), in_box("Choir", Reply));
    assert_eq!(place(&core, "to-second"), None);

    // Without the rule, its mail and what followed it go out of the box.
    core.delete_rule(&r, true).unwrap();
    assert_eq!(place(&core, "start"), None);
    assert_eq!(place(&core, "answer"), None);
    assert_eq!(place(&core, "choir"), in_box("Choir", Filter));
}

#[test]
fn junk_comes_from_folders_of_that_name() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(dir.path()).unwrap();
    let junk = core.get_box("junk").unwrap();
    assert_eq!((&junk.id[..], junk.notify), (JUNK_BOX_ID, false));
    assert_eq!(junk.builtin.as_deref(), Some("junk"));
    mail_box(&core, "All of it");
    rule(&core, "is:read OR is:unread", "All of it");
    let m = |id| mail(id, "a@example.com", "b@example.com", "");
    import(&core, "Spam", &[m("one"), m("two")]);
    import(&core, "Junk.mbox", &[m("three")]);
    import(&core, "Inbox", &[m("four")]);
    // The Junk rule is first in the list.
    for s in ["one", "two", "three"] {
        assert_eq!(place(&core, s).unwrap().0, "Junk", "{s}");
    }
    assert_eq!(place(&core, "four").unwrap().0, "All of it");
    assert_eq!(ids(&core, "role:junk"), members(&core, "junk"));
    assert_eq!(core.list_boxes().unwrap()[0].id, JUNK_BOX_ID);

    // It cannot be deleted, nor can its rule; both can be changed in what
    // makes sense, and `box:junk` finds it by any name.
    assert!(core.delete_box("junk").is_err());
    assert!(core.delete_rule(JUNK_RULE_ID, false).is_err());
    let renamed = core
        .save_box(&MailBoxInput {
            id: Some(JUNK_BOX_ID.into()),
            name: "Søppel".into(),
            color: None,
            stay_until_read: false,
            notify: true,
        })
        .unwrap();
    assert_eq!((&renamed.name[..], renamed.notify), ("Søppel", false));
    assert_eq!(ids(&core, "box:junk").len(), 3);
    assert_eq!(ids(&core, "box:søppel").len(), 3);
    let r = core.get_rule(JUNK_RULE_ID).unwrap();
    assert!(
        core.save_rule(&RuleInput {
            id: Some(r.id.clone()),
            query: "from:x".into(),
            box_id: r.box_id.clone(),
            tags: vec![],
            enabled: true
        })
        .is_err()
    );
    let off = core
        .save_rule(&RuleInput {
            id: Some(r.id.clone()),
            query: r.query.clone(),
            box_id: r.box_id.clone(),
            tags: vec![],
            enabled: false,
        })
        .unwrap();
    assert!(!off.enabled);
    import(&core, "Spam", &[m("five")]);
    assert_eq!(place(&core, "five").unwrap().0, "All of it");
    // Not junk after all.
    core.to_inbox(&[id(&core, "one")]).unwrap();
    assert_eq!(members(&core, "junk").len(), 2);
    drop(core);
    let core = Core::open(dir.path()).unwrap();
    assert_eq!(members(&core, "junk").len(), 2);
    assert!(!core.get_rule(JUNK_RULE_ID).unwrap().enabled);
}

/// The views: Inbox, Sent, Drafts and Unread, as PLAN.md section 4 defines
/// them.
#[test]
fn inbox_sent_drafts_and_unread() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(dir.path()).unwrap();
    own(&core, "Me@Example.org");
    let (me, anna) = ("me@example.org", "anna@example.org");
    import(
        &core,
        "a.mbox",
        &[
            mail("plain", anna, me, ""),
            mail("mine", me, anna, ""),
            mail("to-self", me, me, ""),
            mail("cc-self", me, anna, "Cc: ME@example.org\n"),
            mail("boxed", anna, me, ""),
            mail("waiting", anna, me, ""),
            mail("mine-boxed", me, anna, ""),
            mail("spam", anna, me, ""),
        ],
    );
    import(&core, "Drafts", &[mail("draft", me, me, "")]);
    import(
        &core,
        "Sent",
        &[mail("old-address", "me@example.com", anna, "")],
    );
    mail_box(&core, "Work");
    core.save_box(&MailBoxInput {
        id: None,
        name: "Family".into(),
        color: Some("#336699".into()),
        stay_until_read: true,
        notify: true,
    })
    .unwrap();
    core.move_to_box("work", &[id(&core, "boxed"), id(&core, "mine-boxed")])
        .unwrap();
    core.move_to_box("family", &[id(&core, "waiting")]).unwrap();
    core.move_to_box("junk", &[id(&core, "spam")]).unwrap();

    let view = |v: &str| -> BTreeSet<String> {
        core.run_view(v, None, &Scope::default(), 0, 100)
            .unwrap()
            .messages
            .into_iter()
            .map(|m| m.subject)
            .collect()
    };
    let set = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    // Imported mail in a folder named Sent is sent mail only when it is
    // from an own address.
    assert_eq!(
        view("inbox"),
        set(&["plain", "to-self", "cc-self", "waiting", "old-address"])
    );
    assert_eq!(
        view("sent"),
        set(&["mine", "to-self", "cc-self", "mine-boxed"])
    );
    assert_eq!(view("drafts"), set(&["draft"]));
    assert_eq!(
        view("unread"),
        set(&["plain", "boxed", "waiting", "old-address"])
    );
    assert_eq!(view("all").len(), 10);

    // Read, the mail in "stay until read" leaves the Inbox, not its box.
    core.set_flags(&FlagChange {
        ids: vec![id(&core, "waiting")],
        read: Some(true),
        flagged: None,
    })
    .unwrap();
    assert!(!view("inbox").contains("waiting"));
    assert_eq!(members(&core, "family").len(), 1);
    assert_eq!(core.get_box("family").unwrap().unread, 0);

    // A further own address makes its mail own mail at once.
    let mut s = core.settings().unwrap();
    s.own_addresses = vec!["me@example.com".into()];
    core.save_settings(&s).unwrap();
    assert!(view("sent").contains("old-address"));
    assert!(!view("inbox").contains("old-address"));
}

#[test]
fn validation() {
    let (_d, core) = setup(50);
    let b = mail_box(&core, "Ære");
    let t = tag(&core, "Viktig");
    let box_named = |id: Option<&String>, name: &str| {
        core.save_box(&MailBoxInput {
            id: id.cloned(),
            name: name.into(),
            color: None,
            stay_until_read: false,
            notify: true,
        })
    };
    let tag_named = |id: Option<&String>, name: &str| {
        core.save_tag(&TagInput {
            id: id.cloned(),
            name: name.into(),
            color: None,
        })
    };
    // Names are unique ignoring case, also outside ASCII; "none" means no
    // box or tag, and "junk" the built-in box.
    for bad in ["ære", "ÆRE", " Ære ", "none", "NONE", "junk", "", "   "] {
        assert!(box_named(None, bad).is_err(), "box {bad:?} accepted");
    }
    for bad in ["viktig", " VIKTIG", "none", "", "  "] {
        assert!(tag_named(None, bad).is_err(), "tag {bad:?} accepted");
    }
    // Renaming to its own name is fine, and a tag keeps its keyword.
    box_named(Some(&b), "ÆRE").unwrap();
    assert_eq!(core.get_box("ære").unwrap().id, b);
    let renamed = tag_named(Some(&t), "Blåbær og & sånt").unwrap();
    assert_eq!(renamed.keyword, "viktig");
    assert_eq!(tag_named(None, "Blåbær").unwrap().keyword, "bl&AOU-b&AOY-r");

    for bad in [
        "box:x",
        "in:inbox",
        "in:sent",
        "has:box",
        "a OR box:none",
        "from:x group:year",
        "sort:date",
        "",
        "frm:x",
        "larger:big",
    ] {
        let i = input(bad, Some(&b), &[]);
        assert!(core.save_rule(&i).is_err(), "rule {bad:?} accepted");
        assert!(core.preview_rule(&i).is_err());
    }
    for good in ["role:sent", "is:mine in:all", "tag:viktig OR keyword:x"] {
        core.preview_rule(&input(good, Some(&b), &[])).unwrap();
    }
    // A rule does something: a box that exists, or a tag that exists.
    assert!(core.save_rule(&input("from:x", None, &[])).is_err());
    assert!(core.save_rule(&input("from:x", Some("nope"), &[])).is_err());
    assert!(core.save_rule(&input("from:x", None, &["nope"])).is_err());
    // Rule text is stored in canonical form.
    let r = core
        .save_rule(&input("  from:Anna   (a OR  b) ", Some("ære"), &[]))
        .unwrap();
    assert_eq!(r.query, "from:Anna (a OR b)");
    assert_eq!(r.box_id.as_deref(), Some(&b[..]));
    // A rule that is turned off does nothing.
    core.save_rule(&RuleInput {
        id: Some(r.id.clone()),
        enabled: false,
        ..input("is:read OR is:unread", Some(&b), &[])
    })
    .unwrap();
    assert!(core.run_rules(None, false).unwrap().boxes.is_empty());
    assert!(core.run_rules(Some(&r.id), false).is_err());
    assert!(members(&core, "ære").is_empty());
    // The order skips what is gone, and keeps what is not listed at the end.
    let c = mail_box(&core, "Last");
    let d = mail_box(&core, "First");
    core.order_boxes(&["gone".into(), d, b]).unwrap();
    let names: Vec<String> = core
        .list_boxes()
        .unwrap()
        .into_iter()
        .map(|b| b.name)
        .collect();
    assert_eq!(names, ["Junk", "First", "ÆRE", "Last"]);
    core.delete_box(&c).unwrap();
}

#[test]
fn trash_is_left_alone() {
    let (_d, core) = setup(600);
    let trashed: Vec<i64> = ids(&core, "has:attachment").into_iter().take(10).collect();
    for m in &trashed {
        core.db()
            .conn()
            .execute("UPDATE messages SET trashed_at = 1 WHERE id = ?1", [m])
            .unwrap();
    }
    mail_box(&core, "Files");
    tag(&core, "File");
    core.save_rule(&input("has:attachment", Some("files"), &["file"]))
        .unwrap();
    core.run_rules(None, false).unwrap();
    let n: i64 = core
        .db()
        .conn()
        .query_row(
            "SELECT (SELECT count(*) FROM box_messages x JOIN messages m ON m.id = x.message_id WHERE m.trashed_at IS NOT NULL)
                  + (SELECT count(*) FROM message_tags x JOIN messages m ON m.id = x.message_id WHERE m.trashed_at IS NOT NULL)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0);
    assert_eq!(ids(&core, "tag:file"), ids(&core, "has:attachment"));
}

/// Thunderbird's labels and its own tags, from `X-Mozilla-Keys` in a
/// Thunderbird mailbox.
#[test]
fn keywords_become_tags() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(dir.path()).unwrap();
    let keys = |id, k: &str| {
        mail(
            id,
            "a@example.com",
            "b@example.com",
            &format!("X-Mozilla-Keys: {k}\n"),
        )
    };
    import(
        &core,
        "Arkiv",
        &[
            keys("a", "$label1 bl&AOU-b&AOY-r"),
            keys("b", "$label4 $Forwarded NonJunk"),
            keys("c", "bl&AOU-b&AOY-r $label1"),
            keys("d", "          "),
        ],
    );
    let tags: Vec<(String, String, u64)> = core
        .list_tags()
        .unwrap()
        .into_iter()
        .map(|t| (t.name, t.keyword, t.total))
        .collect();
    assert_eq!(
        tags,
        [
            ("Important".into(), "$label1".into(), 2),
            ("To Do".into(), "$label4".into(), 1)
        ]
    );
    // A keyword that is not a tag is offered as one; those of the system
    // are not.
    let unknown = core.unknown_keywords().unwrap();
    assert_eq!(unknown.len(), 1);
    assert_eq!(
        (&unknown[0].keyword[..], unknown[0].messages),
        ("bl&AOU-b&AOY-r", 2)
    );
    let t = core.adopt_keyword("bl&AOU-b&AOY-r", None).unwrap();
    assert_eq!((&t.name[..], t.total), ("blåbær", 2));
    assert!(core.unknown_keywords().unwrap().is_empty());
    assert!(core.adopt_keyword("bl&AOU-b&AOY-r", None).is_err());
    assert!(core.adopt_keyword("never-seen", None).is_err());
    let marks: Vec<String> = core
        .message_tags(id(&core, "a"))
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(marks, ["Important", "blåbær"]);
    // `keyword:` finds keywords, tags or not.
    assert_eq!(ids(&core, "keyword:$forwarded").len(), 1);
    assert_eq!(ids(&core, "keyword:$label1"), ids(&core, "tag:important"));
    // A deleted label is not made again by the next mail that has it.
    core.delete_tag("important", false).unwrap();
    import(&core, "Mer", &[keys("e", "$label1")]);
    assert_eq!(core.list_tags().unwrap().len(), 2);
    assert_eq!(core.unknown_keywords().unwrap()[0].keyword, "$label1");
}
