// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! M1 categories and rules: a rule from a message's features, retroactive
//! runs, rules on new mail, manual override and the inbox policy.

use std::collections::BTreeSet;

use lalia_core::Core;
use lalia_core::categories::{
    CategoryInput, InboxPolicy, MembershipSource, RuleInput, SuggestionKind,
};
use lalia_core::import::ImportOptions;
use lalia_core::query::parse;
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

fn category(core: &Core, name: &str, policy: InboxPolicy) -> String {
    core.save_category(&CategoryInput {
        id: None,
        name: name.into(),
        color: None,
        inbox_policy: policy,
    })
    .unwrap()
    .id
}

fn rule(core: &Core, cat: &str, q: &str) -> String {
    core.save_rule(&RuleInput {
        id: None,
        category_id: cat.into(),
        query: q.into(),
        enabled: true,
        notify: true,
    })
    .unwrap()
    .id
}

fn members(core: &Core, cat: &str) -> BTreeSet<i64> {
    let name = core.get_category(cat).unwrap().name;
    ids(core, &format!("category:\"{name}\""))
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

    let cat = category(&core, "Lists", InboxPolicy::Never);
    let preview = core.preview_rule(&cat, &list.query).unwrap();
    assert_eq!(preview.matches, list.matches);
    assert_eq!(preview.would_add, list.matches);
    rule(&core, &cat, &list.query);
    // Saving a rule does not touch existing mail.
    assert!(members(&core, &cat).is_empty());

    // A dry run counts and writes nothing.
    let dry = core.run_rules(Some(&cat), true).unwrap();
    assert!(dry.dry_run);
    assert_eq!(dry.categories.len(), 1);
    assert_eq!(dry.categories[0].added, list.matches);
    assert!(members(&core, &cat).is_empty());

    let run = core.run_rules(Some("lists"), false).unwrap();
    assert_eq!(run.categories[0].added, list.matches);
    assert_eq!(members(&core, &cat), ids(&core, &list.query));
    let c = core.get_category(&cat).unwrap();
    assert_eq!(c.total, list.matches);
    assert_eq!(c.rules.len(), 1);
    assert_eq!(
        c.unread,
        ids(&core, &format!("{} is:unread", list.query)).len() as u64
    );
    // A second run adds nothing.
    assert_eq!(core.run_rules(None, false).unwrap().categories[0].added, 0);
    assert_eq!(core.preview_rule(&cat, &list.query).unwrap().would_add, 0);

    // Two rules in one category: the run adds the union once.
    let cat2 = category(&core, "Two", InboxPolicy::Always);
    rule(&core, &cat2, "has:attachment");
    rule(&core, &cat2, "larger:20K");
    let want = ids(&core, "has:attachment OR larger:20K");
    assert_eq!(
        core.run_rules(Some(&cat2), true).unwrap().categories[0].added,
        want.len() as u64
    );
    assert_eq!(
        core.run_rules(Some(&cat2), false).unwrap().categories[0].added,
        want.len() as u64
    );
    assert_eq!(members(&core, &cat2), want);
    let mem = core
        .message_categories(*want.iter().next().unwrap())
        .unwrap();
    assert!(
        mem.iter()
            .any(|m| m.category_id == cat2 && m.source == MembershipSource::Rule)
    );
}

#[test]
fn rules_apply_to_new_mail() {
    let dir = tempfile::tempdir().unwrap();
    let a = write_fixture(dir.path(), "a.mbox", 800, 1);
    let b = write_fixture(dir.path(), "b.mbox", 800, 2);
    let core = Core::open(dir.path().join("data")).unwrap();
    let cat = category(&core, "Rust", InboxPolicy::UntilRead);
    rule(&core, &cat, "list:rust-users OR subject:borrow");
    let folders = category(&core, "Imported A", InboxPolicy::UntilRead);
    rule(&core, &folders, "folder:a.mbox");

    core.import(&a, &ImportOptions::default()).unwrap();
    let after_a = members(&core, &cat);
    assert!(!after_a.is_empty());
    assert_eq!(after_a, ids(&core, "list:rust-users OR subject:borrow"));
    let all_a = ids(&core, "");
    assert_eq!(members(&core, &folders), all_a);

    // A dry-run import assigns nothing.
    core.import(
        &b,
        &ImportOptions {
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(members(&core, &cat), after_a);

    core.import(&b, &ImportOptions::default()).unwrap();
    let after_b = members(&core, &cat);
    assert!(after_b.len() > after_a.len());
    assert_eq!(after_b, ids(&core, "list:rust-users OR subject:borrow"));
    // Mail from b that is not also in a is not in "Imported A".
    let only_b: BTreeSet<i64> = ids(&core, "folder:b.mbox")
        .difference(&all_a)
        .copied()
        .collect();
    assert!(!only_b.is_empty());
    assert!(members(&core, &folders).is_disjoint(&only_b));
    // Nothing left for a retroactive run to do.
    assert!(
        core.run_rules(None, true)
            .unwrap()
            .categories
            .iter()
            .all(|c| c.added == 0)
    );
}

#[test]
fn manual_override() {
    let (_d, core) = setup(1000);
    let cat = category(&core, "Files", InboxPolicy::UntilRead);
    let r_att = rule(&core, &cat, "has:attachment");
    rule(&core, &cat, "larger:30K");
    core.run_rules(None, false).unwrap();
    let before = members(&core, &cat);
    let att = ids(&core, "has:attachment");
    let big = ids(&core, "larger:30K");
    assert_eq!(before, att.union(&big).copied().collect());

    // Take three out by hand; rules do not put them back.
    let out: Vec<i64> = before.iter().take(3).copied().collect();
    assert_eq!(core.unassign_category(&cat, &out).unwrap(), 3);
    assert_eq!(core.unassign_category(&cat, &out).unwrap(), 0);
    assert!(members(&core, &cat).is_disjoint(&out.iter().copied().collect()));
    assert_eq!(core.run_rules(None, false).unwrap().categories[0].added, 0);
    assert!(members(&core, &cat).is_disjoint(&out.iter().copied().collect()));

    // Put one back by hand, and add one that no rule matches.
    let none_match = *ids(&core, "-has:attachment -larger:30K")
        .iter()
        .next()
        .unwrap();
    assert_eq!(
        core.assign_category(&cat, &[out[0], none_match]).unwrap(),
        2
    );
    assert_eq!(core.assign_category(&cat, &[none_match]).unwrap(), 0);
    let m = core.message_categories(none_match).unwrap();
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].source, MembershipSource::Manual);
    // Assigning by hand a message a rule already put there makes it manual.
    let rule_member = *before.iter().nth(5).unwrap();
    assert_eq!(core.assign_category(&cat, &[rule_member]).unwrap(), 0);

    // Delete the attachment rule and its members: manual ones stay, and so
    // do those the size rule still matches.
    let now = members(&core, &cat);
    let change = core.delete_rule(&r_att, true).unwrap();
    let after = members(&core, &cat);
    let manual: BTreeSet<i64> = [out[0], none_match, rule_member].into_iter().collect();
    let still_excluded: BTreeSet<i64> = out[1..].iter().copied().collect();
    let want: BTreeSet<i64> = big
        .difference(&still_excluded)
        .copied()
        .chain(manual.iter().copied())
        .collect();
    assert_eq!(after, want);
    assert_eq!(change.removed, (now.len() - after.len()) as u64);
    assert!(change.removed > 0);

    // Deleting a rule without removing members keeps everything.
    let cat2 = category(&core, "Keep", InboxPolicy::UntilRead);
    let r = rule(&core, &cat2, "has:attachment");
    core.run_rules(Some(&cat2), false).unwrap();
    let kept = members(&core, &cat2);
    assert_eq!(core.delete_rule(&r, false).unwrap().removed, 0);
    assert_eq!(members(&core, &cat2), kept);

    // Deleting a category keeps the mail.
    let total = ids(&core, "").len();
    core.delete_category("keep").unwrap();
    assert_eq!(ids(&core, "").len(), total);
    assert!(core.get_category(&cat2).is_err());
    assert!(core.assign_category(&cat, &[i64::MAX]).is_err());
}

#[test]
fn inbox_policy() {
    let (_d, core) = setup(1200);
    let until = category(&core, "Until read", InboxPolicy::UntilRead);
    let always = category(&core, "Always", InboxPolicy::Always);
    let never = category(&core, "Never", InboxPolicy::Never);
    rule(&core, &until, "has:attachment");
    rule(&core, &always, "is:flagged");
    rule(&core, &never, "has:list");
    core.run_rules(None, false).unwrap();

    let check = |core: &Core| {
        let cats = core.list_categories().unwrap();
        let all = ids(core, "");
        let unread = ids(core, "is:unread");
        let mut want = BTreeSet::new();
        for &m in &all {
            let mem = core.message_categories(m).unwrap();
            let show = mem.is_empty()
                || mem.iter().any(|x| {
                    let p = cats
                        .iter()
                        .find(|c| c.id == x.category_id)
                        .unwrap()
                        .inbox_policy;
                    p == InboxPolicy::Always || (p == InboxPolicy::UntilRead && unread.contains(&m))
                });
            if show {
                want.insert(m);
            }
        }
        let inbox = core.run_view("inbox", None, 0, 0).unwrap();
        assert_eq!(inbox.total as usize, want.len());
        assert_eq!(ids(core, "in:inbox"), want);
        want
    };
    let first = check(&core);
    // Mail in no category is in the inbox; mail only in "Never" is not.
    let none = ids(&core, "category:none");
    assert!(!none.is_empty() && none.is_subset(&first));
    let only_never = ids(
        &core,
        "category:never -category:always -category:\"until read\"",
    );
    assert!(!only_never.is_empty() && only_never.is_disjoint(&first));
    // Read mail in "Until read" (and no other category) leaves the inbox.
    let read_until = ids(&core, "category:\"until read\" is:read -category:always");
    assert!(!read_until.is_empty() && read_until.is_disjoint(&first));

    // Changing a policy changes the inbox.
    core.save_category(&CategoryInput {
        id: Some(never.clone()),
        name: "Never".into(),
        color: Some("#336699".into()),
        inbox_policy: InboxPolicy::Always,
    })
    .unwrap();
    let second = check(&core);
    assert!(only_never.is_subset(&second));

    // Reading mail takes it out of the inbox under "until read".
    let unread_until: Vec<i64> = ids(
        &core,
        "category:\"until read\" is:unread -category:always -category:never",
    )
    .into_iter()
    .take(5)
    .collect();
    assert!(!unread_until.is_empty());
    assert!(unread_until.iter().all(|m| second.contains(m)));
    for m in &unread_until {
        core.db()
            .conn()
            .execute("UPDATE messages SET is_read = 1 WHERE id = ?1", [m])
            .unwrap();
    }
    let third = check(&core);
    assert!(unread_until.iter().all(|m| !third.contains(m)));
}

#[test]
fn validation() {
    let (_d, core) = setup(50);
    let cat = category(&core, "Ære", InboxPolicy::UntilRead);
    // Names are unique ignoring case, also outside ASCII; "none" is reserved.
    for bad in ["ære", "ÆRE", " Ære ", "none", "NONE", "", "   "] {
        assert!(
            core.save_category(&CategoryInput {
                id: None,
                name: bad.into(),
                color: None,
                inbox_policy: InboxPolicy::Never
            })
            .is_err(),
            "{bad:?} accepted"
        );
    }
    // Renaming to its own name is fine.
    core.save_category(&CategoryInput {
        id: Some(cat.clone()),
        name: "ÆRE".into(),
        color: None,
        inbox_policy: InboxPolicy::Never,
    })
    .unwrap();
    assert_eq!(core.get_category("ære").unwrap().id, cat);

    for bad in [
        "category:x",
        "in:inbox",
        "has:category",
        "a OR category:none",
        "from:x group:year",
        "sort:date",
        "",
        "frm:x",
        "larger:big",
    ] {
        let r = core.save_rule(&RuleInput {
            id: None,
            category_id: cat.clone(),
            query: bad.into(),
            enabled: true,
            notify: true,
        });
        assert!(r.is_err(), "rule {bad:?} accepted");
        assert!(core.preview_rule(&cat, bad).is_err());
    }
    assert!(
        core.save_rule(&RuleInput {
            id: None,
            category_id: "nope".into(),
            query: "from:x".into(),
            enabled: true,
            notify: true,
        })
        .is_err()
    );
    // Rule text is stored in canonical form.
    let r = core
        .save_rule(&RuleInput {
            id: None,
            category_id: "ære".into(),
            query: "  from:Anna   (a OR  b) ".into(),
            enabled: true,
            notify: true,
        })
        .unwrap();
    assert_eq!(r.query, "from:Anna (a OR b)");
    // A disabled rule does nothing.
    core.save_rule(&RuleInput {
        id: Some(r.id.clone()),
        category_id: cat.clone(),
        query: "".to_string() + "is:read OR is:unread",
        enabled: false,
        notify: true,
    })
    .unwrap();
    assert_eq!(core.run_rules(None, false).unwrap().categories[0].added, 0);
    assert!(members(&core, &cat).is_empty());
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
    let cat = category(&core, "Files", InboxPolicy::UntilRead);
    rule(&core, &cat, "has:attachment");
    core.run_rules(None, false).unwrap();
    let mem: BTreeSet<i64> = core
        .db()
        .conn()
        .prepare("SELECT message_id FROM message_categories WHERE category_id = ?1")
        .unwrap()
        .query_map([&cat], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(trashed.iter().all(|m| !mem.contains(m)));
    assert_eq!(mem, ids(&core, "has:attachment"));
}
