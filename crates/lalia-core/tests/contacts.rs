// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! M1 contacts: harvesting, merge, groups, vCard import and export.

use std::collections::{BTreeMap, BTreeSet};

use lalia_core::Core;
use lalia_core::addresses::{AddressFilter, PeopleSort};
use lalia_core::contacts::{ContactAddress, ContactInput};
use lalia_core::import::ImportOptions;
use lalia_core::query::parse;
use lalia_core::settings::Settings;
use lalia_core::vcard::{VcardParam, VcardProperty};
use lalia_testkit::fixtures::mbox::{MboxOptions, write_mbox};
use lalia_testkit::fixtures::{Config, Message, generate};
use lalia_testkit::rng::Rng;

const ME: &str = "tester@example.org";

fn setup(count: usize) -> (tempfile::TempDir, Core) {
    let fx = generate(&Config {
        count,
        seed: 33,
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
    core.save_settings(&Settings {
        own_addresses: vec![ME.into()],
        ..Settings::default()
    })
    .unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    (dir, core)
}

fn input(name: &str, addrs: &[&str]) -> ContactInput {
    ContactInput {
        id: None,
        display_name: name.into(),
        notes: String::new(),
        addresses: addrs
            .iter()
            .map(|a| ContactAddress {
                address: a.to_string(),
                label: String::new(),
            })
            .collect(),
        groups: Vec::new(),
        extra: Vec::new(),
    }
}

#[test]
fn harvesting_counts_senders_and_people_written_to() {
    let (_d, core) = setup(1500);
    // Reference counts straight from the messages.
    let mut from: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
    let mut to: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
    {
        let conn = core.db().conn();
        let mut st = conn
            .prepare(
                "SELECT a.address, a.kind, m.id, m.from_addr FROM message_addresses a JOIN messages m ON m.id = a.message_id
                 WHERE m.trashed_at IS NULL",
            )
            .unwrap();
        for r in st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .unwrap()
        {
            let (a, kind, id, sender) = r.unwrap();
            match kind.as_str() {
                "from" => {
                    from.entry(a).or_default().insert(id);
                }
                "to" | "cc" | "bcc" => {
                    let e = to.entry(a).or_default();
                    if sender == ME {
                        e.insert(id);
                    }
                }
                _ => {}
            }
        }
    }
    let harvested: BTreeMap<String, (u64, u64)> = core
        .db()
        .conn()
        .prepare("SELECT address, seen_from, seen_to FROM harvested_addresses")
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                (r.get::<_, i64>(1)? as u64, r.get::<_, i64>(2)? as u64),
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let all: BTreeSet<&String> = from.keys().chain(to.keys()).collect();
    assert_eq!(harvested.len(), all.len());
    let mut wrote_to_someone = false;
    for a in all {
        let f = from.get(a).map(|s| s.len()).unwrap_or(0) as u64;
        let t = to.get(a).map(|s| s.len()).unwrap_or(0) as u64;
        assert_eq!(harvested[a], (f, t), "{a}");
        wrote_to_someone |= t > 0;
    }
    assert!(wrote_to_someone);

    // Suggestions: ordered by score, without the user, contacts or
    // dismissed addresses.
    let s = core.contact_suggestions(u64::MAX).unwrap();
    assert!(!s.is_empty());
    assert!(
        s.windows(2)
            .all(|p| p[0].seen_to * 5 + p[0].seen_from >= p[1].seen_to * 5 + p[1].seen_from)
    );
    assert!(s.iter().all(|x| x.address != ME));
    assert!(s.iter().any(|x| !x.name.is_empty()));
    let top = s[0].clone();
    let c = core.accept_suggestion(&top.address).unwrap();
    assert_eq!(c.display_name, top.name);
    let second = s[1].address.clone();
    core.hide_address(&second).unwrap();
    let s2 = core.contact_suggestions(u64::MAX).unwrap();
    assert!(
        s2.iter()
            .all(|x| x.address != top.address && x.address != second)
    );
    assert_eq!(s2.len(), s.len() - 2);
    // Harvesting again keeps the dismissal.
    let r = core.harvest_addresses().unwrap();
    assert_eq!(r.suggestions, s2.len() as u64);
    assert!(
        core.contact_suggestions(u64::MAX)
            .unwrap()
            .iter()
            .all(|x| x.address != second)
    );
}

#[test]
fn automatic_senders_are_not_suggested() {
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("x.mbox");
    let m = |n: u32, from: &str| {
        format!(
            "From - Sat Dec  5 10:4{n}:38 2026\nFrom: {from}\nTo: {ME}\nSubject: s{n}\nMessage-ID: <x{n}@example.org>\n\nbody {n}\n\n"
        )
    };
    std::fs::write(
        &mbox,
        m(1, "Shop <noreply@shop.example.com>")
            + &m(2, "bounces+77@lists.example.com")
            + &m(3, "Kari <kari@example.net>"),
    )
    .unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    core.save_settings(&Settings {
        own_addresses: vec![ME.into()],
        ..Settings::default()
    })
    .unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    let s: Vec<String> = core
        .contact_suggestions(100)
        .unwrap()
        .into_iter()
        .map(|s| s.address)
        .collect();
    assert_eq!(s, vec!["kari@example.net"]);
}

/// The collected address book: names, dates and counts from the mail, in
/// both orders, page by page, and hiding by every criterion.
#[test]
fn the_collected_address_book() {
    let (dir, core) = setup(1500);
    // The fixture has no automatic senders.
    let mbox = dir.path().join("auto.mbox");
    let mails: String = ["Shop <noreply@shop.example.com>", "bounces+77@lists.example.com"]
        .iter()
        .map(|from| {
            format!("From - Sat Dec  5 10:40:38 2020\nFrom: {from}\nTo: {ME}\nDate: Sat, 05 Dec 2020 10:40:38 +0000\nSubject: auto\n\nbody of {from}\n\n")
        })
        .collect();
    std::fs::write(&mbox, mails).unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    struct Seen {
        name: (i64, String),
        mails: BTreeSet<i64>,
        to: BTreeSet<i64>,
        last: i64,
    }
    let mut want: BTreeMap<String, Seen> = BTreeMap::new();
    {
        let conn = core.db().conn();
        let mut st = conn
            .prepare(
                "SELECT a.address, a.name, a.kind, m.id, m.from_addr, coalesce(m.date, 0) FROM message_addresses a
                 JOIN messages m ON m.id = a.message_id WHERE a.kind IN ('from', 'to', 'cc', 'bcc')",
            )
            .unwrap();
        let mut rows = st.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            let address: String = r.get(0).unwrap();
            if address == ME {
                continue;
            }
            let (name, kind): (String, String) = (r.get(1).unwrap(), r.get(2).unwrap());
            let (id, from): (i64, String) = (r.get(3).unwrap(), r.get(4).unwrap());
            let date: i64 = r.get(5).unwrap();
            let e = want.entry(address).or_insert(Seen {
                name: (i64::MIN, String::new()),
                mails: BTreeSet::new(),
                to: BTreeSet::new(),
                last: i64::MIN,
            });
            if !name.is_empty() && date > e.name.0 {
                e.name = (date, name);
            }
            if kind != "from" && from == ME {
                e.to.insert(id);
            }
            e.mails.insert(id);
            e.last = e.last.max(date);
        }
    }
    let everything = AddressFilter::default();
    let all = core
        .list_addresses(&everything, PeopleSort::Name, 0, u64::MAX)
        .unwrap();
    assert_eq!(all.total as usize, want.len());
    assert_eq!(all.addresses.len(), want.len());
    for a in &all.addresses {
        let w = &want[&a.address];
        assert_eq!(a.seen, w.mails.len() as u64, "{}", a.address);
        assert_eq!(a.seen_to, w.to.len() as u64);
        assert_eq!(a.last_seen, Some(w.last), "the newest mail with it");
        assert_eq!(a.name, w.name.1);
        assert!(!a.hidden && a.contact_id.is_none());
    }
    let key = |a: &lalia_core::addresses::CollectedAddress| {
        if a.name.is_empty() {
            &a.address
        } else {
            &a.name
        }
        .to_lowercase()
    };
    assert!(all.addresses.windows(2).all(|p| key(&p[0]) <= key(&p[1])));
    // The other order, in pages.
    let mut recent = Vec::new();
    loop {
        let page = core
            .list_addresses(&everything, PeopleSort::Recent, recent.len() as u64, 7)
            .unwrap();
        assert_eq!(page.total, all.total);
        if page.addresses.is_empty() {
            break;
        }
        recent.extend(page.addresses);
    }
    assert_eq!(recent.len(), want.len());
    assert!(recent.windows(2).all(|p| p[0].last_seen >= p[1].last_seen));

    // One that is in the personal book is marked.
    let top = recent[0].clone();
    let contact = core.accept_suggestion(&top.address).unwrap();
    let found = |f: &AddressFilter| -> BTreeSet<String> {
        core.list_addresses(f, PeopleSort::Name, 0, u64::MAX)
            .unwrap()
            .addresses
            .into_iter()
            .map(|a| a.address)
            .collect()
    };
    let one = AddressFilter {
        text: top.address.to_uppercase(),
        ..AddressFilter::default()
    };
    let marked = core.list_addresses(&one, PeopleSort::Name, 0, 10).unwrap();
    assert_eq!(marked.addresses[0].contact_id.as_ref(), Some(&contact.id));

    // Each criterion, and some together: what the list shows is what is
    // counted, what is hidden, and what comes back.
    let domain = top.address.split_once('@').unwrap().1.to_string();
    let parent = domain.split_once('.').unwrap().1.to_string();
    let middle = recent[recent.len() / 2].last_seen.unwrap();
    type Check = Box<dyn Fn(&str, &Seen) -> bool>;
    let automatic = |a: &str| {
        ["noreply", "no-reply", "bounce", "newsletter", "notif"]
            .iter()
            .any(|p| a.starts_with(p))
    };
    let d = AddressFilter::default;
    let cases: Vec<(AddressFilter, Check)> = vec![
        (
            AddressFilter {
                domain: Some(format!("@{}", domain.to_uppercase())),
                ..d()
            },
            Box::new({
                let at = format!("@{domain}");
                move |a, _| a.ends_with(&at)
            }),
        ),
        (
            AddressFilter {
                domain: Some(parent.clone()),
                ..d()
            },
            Box::new(move |a, _| {
                a.ends_with(&format!("@{parent}")) || a.ends_with(&format!(".{parent}"))
            }),
        ),
        (
            AddressFilter {
                automatic: true,
                ..d()
            },
            Box::new(move |a, _| automatic(a)),
        ),
        (
            AddressFilter {
                never_written: true,
                ..d()
            },
            Box::new(|_, s| s.to.is_empty()),
        ),
        (
            AddressFilter {
                seen_fewer: Some(5),
                ..d()
            },
            Box::new(|_, s| s.mails.len() < 5),
        ),
        (
            AddressFilter {
                not_seen_since: Some(middle),
                ..d()
            },
            Box::new(move |_, s| s.last < middle),
        ),
        (
            AddressFilter {
                text: "AN".into(),
                never_written: true,
                seen_fewer: Some(20),
                ..d()
            },
            Box::new(|a, s| {
                (a.contains("an") || s.name.1.to_lowercase().contains("an"))
                    && s.to.is_empty()
                    && s.mails.len() < 20
            }),
        ),
    ];
    for (filter, check) in cases {
        let expected: BTreeSet<String> = want
            .iter()
            .filter(|(a, s)| check(a, s))
            .map(|(a, _)| a.clone())
            .collect();
        assert!(
            !expected.is_empty() && expected.len() < want.len(),
            "{filter:?} finds {} of {}",
            expected.len(),
            want.len()
        );
        assert_eq!(found(&filter), expected, "{filter:?}");
        let n = expected.len() as u64;
        assert_eq!(core.hide_addresses(&filter, true).unwrap(), n);
        assert_eq!(
            found(&everything).len(),
            want.len(),
            "a dry run hides nothing"
        );
        assert_eq!(core.hide_addresses(&filter, false).unwrap(), n);
        assert_eq!(core.hide_addresses(&filter, true).unwrap(), 0);
        let hidden = AddressFilter {
            hidden: true,
            ..filter.clone()
        };
        assert_eq!(found(&hidden), expected);
        assert_eq!(
            found(&AddressFilter {
                hidden: true,
                ..d()
            }),
            expected
        );
        assert!(found(&everything).is_disjoint(&expected));
        // Counting again after new mail keeps them hidden.
        core.harvest_addresses().unwrap();
        assert_eq!(found(&hidden), expected);
        assert_eq!(core.unhide_addresses(&filter, true).unwrap(), n);
        assert_eq!(found(&hidden), expected);
        assert_eq!(core.unhide_addresses(&filter, false).unwrap(), n);
        assert_eq!(found(&everything).len(), want.len());
    }

    // One at a time.
    core.hide_address(&top.address).unwrap();
    assert!(!found(&everything).contains(&top.address));
    core.unhide_address(&top.address).unwrap();
    assert!(found(&everything).contains(&top.address));
    assert!(core.hide_address("not an address").is_err());
}

/// The personal book with the newest mail first.
#[test]
fn contacts_by_newest_mail() {
    let (_d, core) = setup(600);
    let seen = core
        .list_addresses(&AddressFilter::default(), PeopleSort::Recent, 0, 10)
        .unwrap()
        .addresses;
    core.save_contact(&input("Aa never", &["never@example.net"]))
        .unwrap();
    core.save_contact(&input("Bb old", &[&seen[8].address]))
        .unwrap();
    // The newest of a contact's addresses counts.
    core.save_contact(&input(
        "Cc new",
        &[&seen[9].address, "unused@example.net", &seen[0].address],
    ))
    .unwrap();
    core.save_contact(&input("Dd middle", &[&seen[4].address]))
        .unwrap();
    let names = |sort| -> Vec<String> {
        core.list_contacts("", None, sort, 0, 10)
            .unwrap()
            .contacts
            .into_iter()
            .map(|c| c.display_name)
            .collect()
    };
    assert_eq!(
        names(PeopleSort::Name),
        ["Aa never", "Bb old", "Cc new", "Dd middle"]
    );
    assert_eq!(
        names(PeopleSort::Recent),
        ["Cc new", "Dd middle", "Bb old", "Aa never"]
    );
}

#[test]
fn contacts_groups_and_queries() {
    let (_d, core) = setup(800);
    let senders: Vec<String> = core
        .db()
        .conn()
        .prepare("SELECT from_addr FROM messages WHERE from_addr != ?1 GROUP BY from_addr ORDER BY count(*) DESC LIMIT 4")
        .unwrap()
        .query_map([ME], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut i = input("Åse Ødegård", &[&senders[0].to_uppercase(), &senders[1]]);
    i.groups = vec!["Familie".into()];
    i.notes = "Met at the cabin; likes blåbær, bread.".into();
    let a = core.save_contact(&i).unwrap();
    assert_eq!(
        a.addresses[0].address, senders[0],
        "addresses are lower-cased, order kept"
    );
    assert_eq!(a.groups.len(), 1);
    let b = core.save_contact(&input("Bjørn", &[&senders[2]])).unwrap();

    let groups = core.list_contact_groups().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!((groups[0].name.as_str(), groups[0].members), ("Familie", 1));
    let g2 = core.save_contact_group(None, "Venner").unwrap();
    assert!(core.save_contact_group(None, "venner").is_err());
    assert_eq!(
        core.set_group_members("venner", &[a.id.clone(), b.id.clone()], false)
            .unwrap(),
        2
    );
    assert_eq!(
        core.set_group_members(&g2.id, std::slice::from_ref(&b.id), false)
            .unwrap(),
        0
    );

    // Queries see contacts and groups.
    let ids = |q: &str| -> BTreeSet<i64> {
        core.matching_ids(&parse(q).unwrap())
            .unwrap()
            .into_iter()
            .collect()
    };
    let by_addr = ids(&format!("address:{} OR address:{}", senders[0], senders[1]));
    let by_contact = ids("contact:\"åse ødegård\"");
    assert!(!by_contact.is_empty());
    assert!(by_contact.is_subset(&by_addr));
    // Any one of the contact's addresses stands for the whole contact.
    assert_eq!(
        ids(&format!("contact:{}", senders[1].to_uppercase())),
        by_contact
    );
    let from_either = ids(&format!("from:{} OR from:{}", senders[0], senders[1]));
    assert!(from_either.is_subset(&by_contact));
    let venner = ids("contact-group:venner");
    assert!(by_contact.is_subset(&venner));
    assert!(ids(&format!("from:{}", senders[2])).is_subset(&venner));
    assert!(ids("contact-group:familie").is_subset(&by_contact));

    // Listing and finding.
    let l = core
        .list_contacts("", None, PeopleSort::Name, 0, 10)
        .unwrap();
    assert_eq!(l.total, 2);
    // By lower-cased name in code point order; the UI sorts for display
    // with the user's locale.
    assert_eq!(l.contacts[0].display_name, "Bjørn");
    assert_eq!(
        core.list_contacts("BLÅBÆR", None, PeopleSort::Name, 0, 10)
            .unwrap()
            .total,
        1
    );
    assert_eq!(
        core.list_contacts(&senders[2][..4], None, PeopleSort::Name, 0, 10)
            .unwrap()
            .contacts[0]
            .id,
        b.id
    );
    assert_eq!(
        core.list_contacts("", Some("familie"), PeopleSort::Name, 0, 10)
            .unwrap()
            .total,
        1
    );
    assert_eq!(
        core.contact_for_address(&senders[1]).unwrap().unwrap().id,
        a.id
    );
    assert!(
        core.contact_for_address("nobody@example.org")
            .unwrap()
            .is_none()
    );

    // Changing and removing.
    let mut change = i.clone();
    change.id = Some(a.id.clone());
    change.addresses.pop();
    change.groups.clear();
    let a2 = core.save_contact(&change).unwrap();
    assert_eq!(a2.addresses.len(), 1);
    assert!(a2.groups.is_empty(), "groups are set as given");
    assert_eq!(a2.created_at, a.created_at);
    assert_eq!(
        core.set_group_members("venner", std::slice::from_ref(&b.id), true)
            .unwrap(),
        1
    );
    core.delete_contact_group("familie").unwrap();
    assert_eq!(core.list_contact_groups().unwrap().len(), 1);
    core.delete_contact(&b.id).unwrap();
    assert!(core.get_contact(&b.id).is_err());
    assert!(core.delete_contact(&b.id).is_err());
    for bad in [input("", &[]), input("x", &["not-an-address"])] {
        assert!(core.save_contact(&bad).is_err());
    }
}

#[test]
fn merging() {
    let (_d, core) = setup(100);
    let mut x = input("Kari Nordmann", &["kari@example.org"]);
    x.groups = vec!["Work".into()];
    x.notes = "Colleague".into();
    x.extra = vec![prop("TEL", &[("TYPE", "CELL")], "+47 900 00 000")];
    let x = core.save_contact(&x).unwrap();
    let mut y = input("kari  nordmann", &["kari.n@example.net"]);
    y.groups = vec!["Choir".into()];
    y.notes = "Sings alto".into();
    y.extra = vec![prop("TEL", &[("TYPE", "HOME")], "+47 22 00 00 00")];
    let y = core.save_contact(&y).unwrap();
    let z = core
        .save_contact(&input("", &["kari@example.org", "k@example.com"]))
        .unwrap();
    let other = core
        .save_contact(&input("Ola", &["ola@example.org"]))
        .unwrap();

    let cands = core.merge_candidates().unwrap();
    assert_eq!(cands.len(), 1, "{cands:?}");
    let want: BTreeSet<String> = [x.id.clone(), y.id.clone(), z.id.clone()]
        .into_iter()
        .collect();
    assert_eq!(cands[0].iter().cloned().collect::<BTreeSet<_>>(), want);

    let m = core
        .merge_contacts(&x.id, &[y.id.clone(), z.id.clone()])
        .unwrap();
    assert_eq!(m.display_name, "Kari Nordmann");
    let addrs: BTreeSet<&str> = m.addresses.iter().map(|a| a.address.as_str()).collect();
    assert_eq!(
        addrs,
        ["k@example.com", "kari.n@example.net", "kari@example.org"]
            .into_iter()
            .collect()
    );
    assert_eq!(
        m.addresses[0].address, "kari@example.org",
        "the target's first address stays first"
    );
    assert_eq!(m.groups.len(), 2);
    assert!(m.notes.contains("Colleague") && m.notes.contains("Sings alto"));
    assert_eq!(m.extra.len(), 2);
    assert!(core.get_contact(&y.id).is_err() && core.get_contact(&z.id).is_err());
    assert!(core.get_contact(&other.id).is_ok());
    assert!(core.merge_candidates().unwrap().is_empty());
    assert!(core.merge_contacts(&x.id, &["nope".into()]).is_err());
}

fn prop(name: &str, params: &[(&str, &str)], value: &str) -> VcardProperty {
    VcardProperty {
        name: name.into(),
        params: params
            .iter()
            .map(|(n, v)| VcardParam {
                name: n.to_string(),
                value: v.to_string(),
            })
            .collect(),
        value: value.into(),
    }
}

/// Random contacts with awkward content.
fn random_contacts(core: &Core, n: usize) {
    let mut r = Rng::new(4);
    let names = [
        "Åse",
        "Øystein",
        "Zoë",
        "François",
        "Ngozi",
        "李雷",
        "Mary-Jane",
        "O'Brien",
        "Hà",
        "Ægir",
    ];
    let groups = ["Familie", "Work, old", "Kor; alt", "Venner", "Ærlige"];
    for i in 0..n {
        let first = r.pick(&names);
        let last = r.pick(&names);
        let mut c = input(&format!("{first} {last} {i}"), &[]);
        for k in 0..r.below(4) {
            c.addresses.push(ContactAddress {
                address: format!("p{i}.{k}@example{}.org", r.below(5)),
                label: r.pick(&["", "work", "home", "other"]).to_string(),
            });
        }
        if r.chance(0.5) {
            c.notes = (0..r.range(1, 5))
                .map(|_| {
                    "Notes with, commas; semicolons \\ and æøå ".repeat(r.range(1, 4) as usize)
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
        for g in groups {
            if r.chance(0.3) {
                c.groups.push(g.to_string());
            }
        }
        c.extra.push(prop("N", &[], &format!("{last};{first};;;")));
        if r.chance(0.7) {
            c.extra.push(prop(
                "TEL",
                &[("TYPE", r.pick(&["CELL", "HOME", "WORK,VOICE"]))],
                &format!("+47 {} {}", r.range(100, 999), r.range(10000, 99999)),
            ));
        }
        if r.chance(0.4) {
            c.extra.push(prop(
                "ADR",
                &[("TYPE", "HOME")],
                ";;Storgata 1\\, oppgang B;Oslo;;0155;Norge",
            ));
        }
        if r.chance(0.3) {
            c.extra.push(prop("ORG", &[], "Lalia AS;Utvikling"));
        }
        if r.chance(0.3) {
            c.extra.push(prop(
                "X-CUSTOM",
                &[("X-LABEL", "\"a:b;c\"")],
                "custom value",
            ));
        }
        if r.chance(0.2) {
            c.extra
                .push(prop("ITEM1.URL", &[], "https://example.org/~x"));
        }
        core.save_contact(&c).unwrap();
    }
}

#[test]
fn vcard_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let a = Core::open(dir.path().join("a")).unwrap();
    random_contacts(&a, 120);
    let text = a.export_vcards(None).unwrap();
    assert_eq!(text.matches("BEGIN:VCARD").count(), 120);
    assert!(
        text.split("\r\n").all(|l| l.len() <= 75),
        "lines are folded"
    );

    let b = Core::open(dir.path().join("b")).unwrap();
    let dry = b.import_vcards(&text, true).unwrap();
    assert_eq!((dry.cards, dry.created), (120, 120));
    assert_eq!(
        b.list_contacts("", None, PeopleSort::Name, 0, 1)
            .unwrap()
            .total,
        0,
        "a dry run writes nothing"
    );
    let r = b.import_vcards(&text, false).unwrap();
    assert_eq!((r.cards, r.created, r.updated, r.skipped), (120, 120, 0, 0));
    assert_eq!(r.groups_created, 5);
    // Export from the second address book gives the same text.
    assert_eq!(b.export_vcards(None).unwrap(), text);
    // And the same contacts, with the same ids.
    let la = a
        .list_contacts("", None, PeopleSort::Name, 0, 1000)
        .unwrap()
        .contacts;
    let lb = b
        .list_contacts("", None, PeopleSort::Name, 0, 1000)
        .unwrap()
        .contacts;
    let strip = |c: &lalia_core::contacts::Contact| {
        (
            c.id.clone(),
            c.display_name.clone(),
            c.notes.clone(),
            c.addresses.clone(),
            c.extra.clone(),
            c.groups.len(),
        )
    };
    assert_eq!(
        la.iter().map(strip).collect::<Vec<_>>(),
        lb.iter().map(strip).collect::<Vec<_>>()
    );
    let gname = |core: &Core| {
        core.list_contact_groups()
            .unwrap()
            .into_iter()
            .map(|g| (g.name, g.members))
            .collect::<Vec<_>>()
    };
    assert_eq!(gname(&a), gname(&b));

    // Importing again updates instead of duplicating.
    let again = b.import_vcards(&text, false).unwrap();
    assert_eq!(
        (again.created, again.updated, again.groups_created),
        (0, 120, 0)
    );
    assert_eq!(
        b.list_contacts("", None, PeopleSort::Name, 0, 1)
            .unwrap()
            .total,
        120
    );
    // Exporting a selection.
    let one = b.export_vcards(Some(&[lb[0].id.clone()])).unwrap();
    assert_eq!(one.matches("BEGIN:VCARD").count(), 1);
}

#[test]
fn vcard_import_from_other_programs() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(dir.path().join("a")).unwrap();
    let text = "\
BEGIN:VCARD\r\nVERSION:2.1\r\nN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:Ber=C3=B8;P=C3=A5l\r\nTEL;CELL:+4790000000\r\nEMAIL;INTERNET;HOME;PREF:PAL@example.org\r\nEMAIL;INTERNET;WORK:pal@work.example.org\r\nNOTE;ENCODING=QUOTED-PRINTABLE:Line one=0D=0ALine two\r\nEND:VCARD\r\n\
BEGIN:VCARD\r\nVERSION:4.0\r\nUID:thunderbird-1234\r\nFN:Grete Hansen\r\nEMAIL;PREF=1:grete@example.com\r\nCATEGORIES:Kor,Nabo\r\nBDAY:19700101\r\nEND:VCARD\r\n\
BEGIN:VCARD\r\nVERSION:3.0\r\nUID:urn:uuid:0b6f4b3e-9a51-4c7e-8a8f-5f6d0e0a1b2c\r\nFN:Ivar\r\n  Aasen\r\nitem1.EMAIL;type=INTERNET:ivar@example.net\r\nitem1.X-ABLabel:Old\r\nEND:VCARD\r\n\
BEGIN:VCARD\r\nVERSION:3.0\r\nTEL:12345\r\nEND:VCARD\r\n\
not a card\r\n";
    let r = core.import_vcards(text, false).unwrap();
    assert_eq!(
        (r.cards, r.created, r.skipped, r.groups_created),
        (4, 3, 1, 2)
    );
    let all = core
        .list_contacts("", None, PeopleSort::Name, 0, 10)
        .unwrap()
        .contacts;
    let by: BTreeMap<&str, &lalia_core::contacts::Contact> =
        all.iter().map(|c| (c.display_name.as_str(), c)).collect();
    let pal = by["Pål Berø"];
    assert_eq!(pal.addresses[0].address, "pal@example.org");
    assert_eq!(pal.addresses[0].label, "home");
    assert_eq!(pal.addresses[1].label, "work");
    assert_eq!(pal.notes, "Line one\nLine two");
    assert!(pal.extra.iter().any(|p| p.name == "TEL"));
    let grete = by["Grete Hansen"];
    assert_eq!(grete.groups.len(), 2);
    assert!(grete.extra.iter().any(|p| p.name == "BDAY"));
    let ivar = by["Ivar Aasen"];
    assert_eq!(ivar.id, "0b6f4b3e-9a51-4c7e-8a8f-5f6d0e0a1b2c");
    assert!(ivar.extra.iter().any(|p| p.name == "ITEM1.X-ABLABEL"));
}
