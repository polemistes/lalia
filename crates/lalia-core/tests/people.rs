// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! M11: finding people while a recipient is typed, a selection of people as
//! recipients, who is in a mail, groups, and what is asked before sending.

use std::sync::Arc;

use lalia_core::Core;
use lalia_core::accounts::{AccountInput, Security, ServerSettings};
use lalia_core::contacts::{Contact, ContactAddress, ContactInput};
use lalia_core::import::ImportOptions;
use lalia_core::mail::parse::raw_header;
use lalia_core::people::{FoundKind, FoundRecipient};
use lalia_core::secrets::MemorySecrets;
use lalia_core::send::{Draft, Recipient, ReplyKind};
use lalia_testkit::smtp_sink::{SinkOptions, SmtpSink};

const ME: &str = "me@example.org";
const WORK: &str = "me@work.example.com";

fn open() -> (tempfile::TempDir, Arc<Core>) {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open_with_secrets(dir.path().join("data"), Arc::new(MemorySecrets::default()))
        .unwrap();
    (dir, Arc::new(core))
}

fn account(core: &Core, name: &str, email: &str, port: Option<u16>) -> String {
    core.save_account(&AccountInput {
        name: name.into(),
        email: email.into(),
        smtp: port.map(|port| ServerSettings {
            host: "127.0.0.1".into(),
            port,
            security: Security::None,
        }),
        username: "me".into(),
        password: Some("pw".into()),
        ..Default::default()
    })
    .unwrap()
    .id
}

/// The header lines of one mail, and how many days ago it was sent.
type Mail<'a> = (i64, &'a str);

/// Import mails; their ids, in order.
fn import(core: &Core, dir: &std::path::Path, mails: &[Mail]) -> Vec<i64> {
    let now = lalia_core::time::now();
    let mut mbox = String::new();
    let tag = uuid(core);
    for (i, (days, head)) in mails.iter().enumerate() {
        let date = lalia_core::time::civil_from_days((now / 86_400) - days);
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        mbox += &format!(
            "From x Mon Nov 30 10:00:00 2026\n{head}\nSubject: Mail {i}\nMessage-ID: <{tag}-{i}@test>\nDate: {} {} {} 00:00:00 +0000\n\nText {i}\n\n",
            date.2,
            MONTHS[date.1 as usize - 1],
            date.0
        );
    }
    let path = dir.join(format!("{tag}.mbox"));
    std::fs::write(&path, mbox).unwrap();
    let r = core.import(&path, &ImportOptions::default()).unwrap();
    assert_eq!(r.imported as usize, mails.len());
    let conn = core.db().conn();
    (0..mails.len())
        .map(|i| {
            conn.query_row(
                "SELECT id FROM messages WHERE message_id = ?1",
                [format!("{tag}-{i}@test")],
                |r| r.get(0),
            )
            .unwrap()
        })
        .collect()
}

fn uuid(core: &Core) -> String {
    format!("m{}", core.status().unwrap().messages)
}

fn contact(core: &Core, name: &str, addresses: &[&str], groups: &[&str]) -> Contact {
    core.save_contact(&ContactInput {
        id: None,
        display_name: name.into(),
        notes: String::new(),
        addresses: addresses
            .iter()
            .map(|a| ContactAddress {
                address: a.to_string(),
                label: if a.contains("work") { "work" } else { "" }.into(),
            })
            .collect(),
        groups: groups.iter().map(|g| g.to_string()).collect(),
        extra: Vec::new(),
    })
    .unwrap()
}

fn rcpt(name: &str, address: &str) -> Recipient {
    Recipient {
        name: name.into(),
        address: address.into(),
    }
}

fn keys(list: &[FoundRecipient]) -> Vec<&str> {
    list.iter()
        .map(|f| {
            if f.address.is_empty() {
                f.name.as_str()
            } else {
                f.address.as_str()
            }
        })
        .collect()
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn the_likeliest_people_come_first() {
    let (dir, core) = open();
    account(&core, "Berit Me", ME, None);
    let to = |who: &str| format!("From: {ME}\nTo: {who}");
    let from = |who: &str| format!("From: {who}\nTo: {ME}");
    let seldom = to("Berg Seldom <seldom@example.net>");
    let often = to("Berg Often <often@example.net>");
    let once = to("Berg Lately <lately@example.net>");
    let heard = from("Berg Heard <heard@example.net>");
    let newer = from("Berg Newer <newer@example.net>");
    let robot = from("Berg Robot <no-reply@example.net>");
    let hidden = from("Berg Hidden <hidden@example.net>");
    let inside = to("Sandberg <sand@example.net>");
    let oysters = to("Øyvind Åsberg <oyvind@example.net>");
    let old = to("Mona <mona@work.example.net>");
    import(
        &core,
        dir.path(),
        &[
            (900, &seldom),
            (12, &often),
            (13, &often),
            (14, &often),
            (2, &once),
            (40, &heard),
            (4, &newer),
            (1, &robot),
            (1, &hidden),
            (1, &inside),
            (1, &inside),
            (1, &inside),
            (1, &inside),
            (5, &oysters),
            (7, &old),
        ],
    );
    core.hide_address("hidden@example.net").unwrap();
    let find = |t: &str| core.suggest_recipients(t, &[], 20).unwrap();
    let written: (Option<i64>, Option<i64>) = core
        .db()
        .conn()
        .query_row(
            "SELECT max(CASE WHEN address = 'often@example.net' THEN last_to END),
                    max(CASE WHEN address = 'heard@example.net' THEN last_to END) FROM harvested_addresses",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let days = (lalia_core::time::now() / 86_400) - written.0.unwrap() / 86_400;
    assert_eq!((days, written.1), (12, None));

    // Written to often and lately, then seldom; those only heard from by
    // their newest mail; then those with the word inside another. The robot
    // and the hidden one are left out.
    let list = find("berg");
    assert_eq!(
        keys(&list),
        [
            "often@example.net",
            "lately@example.net",
            "seldom@example.net",
            "newer@example.net",
            "heard@example.net",
            "sand@example.net",
            "oyvind@example.net",
        ]
    );
    assert!(list.iter().all(|f| f.kind == FoundKind::Collected));
    assert_eq!(list[0].name, "Berg Often");

    // As contacts, all of them count. A contact that was never written to
    // comes before the collected addresses that were not either.
    contact(&core, "Berg Robot", &["no-reply@example.net"], &[]);
    contact(&core, "Berg Hidden", &["hidden@example.net"], &[]);
    // Under another name than in mail; both find it.
    let mona = contact(
        &core,
        "Mor",
        &[
            "mor@example.net",
            "mona@work.example.net",
            "third@example.net",
        ],
        &["Bergens venner", "Familie"],
    );
    contact(&core, "Nobody There", &[], &["Bergens venner"]);
    let list = find("berg");
    assert_eq!(
        keys(&list)[3..8],
        [
            "Bergens venner",
            "hidden@example.net",
            "no-reply@example.net",
            "newer@example.net",
            "heard@example.net",
        ]
    );
    assert_eq!((list[3].kind, list[3].members), (FoundKind::Group, 2));
    assert_eq!(list[3].key, core.list_contact_groups().unwrap()[0].id);
    assert_eq!(list[4].kind, FoundKind::Contact);

    // By name, all the addresses of a contact, the preferred one first. By
    // an address or by the name seen in mail, the ones that fit.
    let list = find("MOR");
    assert_eq!(
        keys(&list),
        [
            "mor@example.net",
            "mona@work.example.net",
            "third@example.net"
        ]
    );
    assert_eq!(
        (list[1].name.as_str(), list[1].label.as_str()),
        ("Mor", "work")
    );
    assert_eq!(keys(&find("mona")), ["mona@work.example.net"]);
    assert_eq!(keys(&find("mor work")), ["mona@work.example.net"]);

    // Words in any order, letters in any case, also outside ASCII.
    for t in ["ås øy", "ØYVIND ÅSBERG", "\"Åsberg, Øyvind", "oyvind@ex"] {
        assert_eq!(keys(&find(t)), ["oyvind@example.net"], "{t}");
    }
    assert!(find("berg nobody-like-this").is_empty());
    assert!(find("  , ").is_empty());
    // LIKE's special characters are ordinary here.
    assert!(find("%").is_empty() && find("_").is_empty());

    // The user, under the account's name.
    let me = find("berit");
    assert_eq!((keys(&me), me[0].kind), (vec![ME], FoundKind::Own));

    // Those already in the message make room for others.
    let some = core
        .suggest_recipients("berg", &strings(&["Often@example.net"]), 2)
        .unwrap();
    assert_eq!(some[0].address, "lately@example.net");
    // A group that fits is never pushed out by people.
    assert_eq!(some[1].name, "Bergens venner");
    assert_eq!(core.suggest_recipients("berg", &[], 0).unwrap(), []);
    core.delete_contact(&mona.id).unwrap();
}

#[test]
fn a_selection_becomes_recipients() {
    let (dir, core) = open();
    account(&core, "Me", ME, None);
    import(
        &core,
        dir.path(),
        &[(1, &format!("From: \"Øst, Bo\" <bo@example.net>\nTo: {ME}"))],
    );
    let anna = contact(
        &core,
        "Anna Berg",
        &["anna@example.org", "anna@work.example.org"],
        &["Venner"],
    );
    let kari = contact(&core, "Kari", &["kari@example.org"], &["Venner"]);
    let lost = contact(&core, "No Address", &[], &["Venner"]);
    let group = core.list_contact_groups().unwrap()[0].id.clone();

    // Everyone once, in the order given; a group as its members by name.
    let r = core
        .recipients_of(
            &[
                "Bo@example.net".into(),
                kari.id.clone(),
                group.clone(),
                "anna@example.org".into(),
                "anna@work.example.org".into(),
                "new@example.net".into(),
                lost.id.clone(),
            ],
            &[
                rcpt("Kari N", "KARI@example.org"),
                rcpt("Ola N", "ola@example.org"),
                rcpt("", "not one"),
            ],
        )
        .unwrap();
    assert_eq!(
        r.recipients,
        [
            rcpt("Øst, Bo", "Bo@example.net"),
            rcpt("Kari", "kari@example.org"),
            rcpt("Anna Berg", "anna@example.org"),
            rcpt("Anna Berg", "anna@work.example.org"),
            rcpt("", "new@example.net"),
            rcpt("Ola N", "ola@example.org"),
            rcpt("", "not one"),
        ]
    );
    assert_eq!(r.without_address, 2);
    assert_eq!(
        r.text,
        "\"Øst, Bo\" <Bo@example.net>, Kari <kari@example.org>, Anna Berg <anna@example.org>, \
         Anna Berg <anna@work.example.org>, new@example.net, Ola N <ola@example.org>, not one"
    );
    assert!(
        r.addresses
            .starts_with("Bo@example.net, kari@example.org, ")
    );
    assert_eq!(core.recipients_of(&[], &[]).unwrap(), Default::default());
    assert!(core.recipients_of(&["nobody".into()], &[]).is_err());
    // Collected from broken mail: it can be selected, but not written to.
    let broken = core
        .recipients_of(&["a@".into(), "bo@example.net".into()], &[])
        .unwrap();
    assert_eq!((broken.recipients.len(), broken.without_address), (1, 1));

    // A filter from them: a contact by all addresses, a group by name.
    assert_eq!(
        core.people_query(&[
            "Bo@example.net".into(),
            anna.id.clone(),
            "anna@example.org".into()
        ])
        .unwrap(),
        "from:bo@example.net OR from:anna@example.org OR from:anna@work.example.org"
    );
    core.save_contact_group(Some(&group), "Gamle venner")
        .unwrap();
    assert_eq!(
        core.people_query(std::slice::from_ref(&group)).unwrap(),
        "contact-group:\"Gamle venner\""
    );
    assert_eq!(core.people_query(&[]).unwrap(), "");
}

#[test]
fn who_is_in_a_mail() {
    let (dir, core) = open();
    account(&core, "Me", ME, None);
    let ids = import(
        &core,
        dir.path(),
        &[
            (
                3,
                &format!(
                    "From: Anna <anna@example.org>\nTo: {ME}, Bo <bo@example.net>\nCc: kari@example.org, ANNA@example.org\nBcc: secret@example.org"
                ),
            ),
            (
                2,
                &format!(
                    "From: List <list-bounces@example.org>\nReply-To: The list <list@example.org>\nTo: list@example.org\nCc: {ME}"
                ),
            ),
            (
                1,
                &format!("From: {ME}\nTo: Bo Øst <bo@example.net>\nCc: Ola <ola@example.net>"),
            ),
        ],
    );
    assert_eq!(
        core.people_in_mail(&ids[..1], false).unwrap(),
        [rcpt("Anna", "anna@example.org")]
    );
    assert_eq!(
        core.people_in_mail(&ids[..1], true).unwrap(),
        [
            rcpt("Anna", "anna@example.org"),
            rcpt("Bo", "bo@example.net"),
            rcpt("", "kari@example.org")
        ]
    );
    // Reply-To in the place of From; the user's own mail counts for the
    // people it went to; everyone once.
    assert_eq!(
        core.people_in_mail(&ids[1..], false).unwrap(),
        [
            rcpt("The list", "list@example.org"),
            rcpt("Bo Øst", "bo@example.net")
        ]
    );
    assert_eq!(core.people_in_mail(&ids, true).unwrap().len(), 5);
    assert!(core.people_in_mail(&[99_999], true).unwrap().is_empty());
}

#[test]
fn people_are_put_in_groups() {
    let (dir, core) = open();
    account(&core, "Me", ME, None);
    import(
        &core,
        dir.path(),
        &[(1, &format!("From: Bo Øst <bo@example.net>\nTo: {ME}"))],
    );
    let anna = contact(&core, "Anna", &["anna@example.org"], &["Kolleger"]);
    // A new group, from the collected book and as written in a message.
    let g = core
        .add_to_group(
            " Turlag ",
            &strings(&["bo@example.net", &anna.id]),
            &[
                rcpt("Kari Nordmann", "Kari@example.org"),
                rcpt("Other Name", "anna@example.org"),
            ],
        )
        .unwrap();
    assert_eq!(
        (
            g.group.name.as_str(),
            g.group.members,
            g.added,
            g.contacts_made
        ),
        ("Turlag", 3, 3, 2)
    );
    let members = core
        .recipients_of(std::slice::from_ref(&g.group.id), &[])
        .unwrap();
    assert_eq!(
        members.recipients,
        [
            rcpt("Anna", "anna@example.org"),
            rcpt("Bo Øst", "bo@example.net"),
            rcpt("Kari Nordmann", "kari@example.org"),
        ]
    );
    // Again, by name in another case, with another group's members.
    let again = core
        .add_to_group(
            "TURLAG",
            &strings(&["bo@example.net", &anna.groups[0]]),
            &[],
        )
        .unwrap();
    assert_eq!(
        (again.group.id, again.added, again.contacts_made),
        (g.group.id, 0, 0)
    );
    // A wrong one changes nothing.
    let before = core.list_contact_groups().unwrap();
    assert!(
        core.add_to_group("Ny", &strings(&["x@example.org", "nobody"]), &[])
            .is_err()
    );
    assert!(core.add_to_group("Ny", &[], &[]).is_err());
    assert!(
        core.add_to_group(" ", &strings(&["bo@example.net"]), &[])
            .is_err()
    );
    assert_eq!(core.list_contact_groups().unwrap(), before);
    assert!(core.contact_for_address("x@example.org").unwrap().is_none());
}

#[test]
fn the_account_last_used_with_someone() {
    let (dir, core) = open();
    let home = account(&core, "Home", ME, Some(2525));
    let work = account(&core, "Work", WORK, Some(2525));
    let quiet = account(&core, "No sending", "me@quiet.example.org", None);
    let old = format!("From: {ME}\nTo: anna@example.org, bo@example.net");
    let new = format!("From: {WORK}\nTo: kari@example.org\nCc: Anna@example.org");
    let mute = "From: me@quiet.example.org\nTo: anna@example.org";
    let got = format!("From: bo@example.net\nTo: {WORK}");
    import(
        &core,
        dir.path(),
        &[(9, &old), (5, &new), (1, mute), (1, &got)],
    );
    let of = |a: &[&str]| core.account_for(&strings(a)).unwrap();
    assert_eq!(of(&["ANNA@example.org"]).as_ref(), Some(&work));
    assert_eq!(of(&["bo@example.net"]).as_ref(), Some(&home));
    assert_eq!(
        of(&["bo@example.net", "kari@example.org"]).as_ref(),
        Some(&work)
    );
    assert_eq!(of(&["new@example.org"]), None);
    assert_eq!(of(&[]), None);
    let _ = quiet;
}

#[tokio::test(flavor = "multi_thread")]
async fn many_who_see_each_other_are_asked_about() {
    let (dir, core) = open();
    let sink = SmtpSink::start_with(SinkOptions::default()).await.unwrap();
    let acc = account(&core, "Me", ME, Some(sink.port));
    let many = |n: usize| -> Vec<Recipient> {
        (0..n)
            .map(|i| rcpt("", &format!("p{i}@example.org")))
            .collect()
    };
    let draft = |to: Vec<Recipient>, cc: Vec<Recipient>, bcc: Vec<Recipient>| Draft {
        account: acc.clone(),
        to,
        cc,
        bcc,
        subject: "Tur".into(),
        text: "Hei".into(),
        ..Default::default()
    };
    // Ten are fine, however they are written; eleven are not.
    let mut ten = many(10);
    ten.push(rcpt("Again", "P1@example.org"));
    let r = core
        .send(&draft(ten, vec![], many(30)), true)
        .await
        .unwrap();
    assert_eq!((r.visible, r.ask_bcc), (10, false));
    let eleven = draft(many(6), many(11), vec![]);
    let r = core.send_with_care(&eleven).await.unwrap();
    assert_eq!((r.visible, r.ask_bcc, r.dry_run), (11, true, true));
    assert!(r.message.is_none() && sink.deliveries().is_empty());
    // Sent when the user has answered.
    let r = core.send(&eleven, false).await.unwrap();
    assert!(!r.dry_run && r.ask_bcc);

    // All in Bcc: nobody is named in what is sent, and the user's own copy
    // still says who got it.
    let hidden = draft(vec![], vec![], many(12));
    let r = core.send_with_care(&hidden).await.unwrap();
    assert_eq!((r.dry_run, r.visible, r.recipients), (false, 0, 12));
    let d = sink
        .wait_for(2, std::time::Duration::from_secs(5))
        .await
        .pop()
        .unwrap();
    assert_eq!(d.rcpt_to.len(), 12);
    let sent = String::from_utf8_lossy(&d.data).into_owned();
    assert!(!sent.contains("p1@example.org"), "{sent}");
    assert_eq!(
        raw_header(&d.data, "To").map(|h| h.trim().to_string()),
        Some("undisclosed-recipients:;".into())
    );
    let copy = core.read_message(r.message.unwrap(), false).unwrap();
    assert_eq!((copy.to.len(), copy.bcc.len()), (0, 12));
    let to_p11: i64 = core
        .db()
        .conn()
        .query_row(
            "SELECT seen_to FROM harvested_addresses WHERE address = 'p11@example.org'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(to_p11, 1, "written to, though only as Bcc");

    // A reply to all asks only when someone has been added.
    let to: Vec<String> = (0..14).map(|i| format!("p{i}@example.org")).collect();
    let id = import(
        &core,
        dir.path(),
        &[(
            1,
            &format!("From: anna@example.org\nTo: {ME}, {}", to.join(",\n ")),
        )],
    )[0];
    let mut reply = core.reply_draft(id, ReplyKind::ReplyAll, None).unwrap();
    reply.account = acc.clone();
    let r = core.send(&reply, true).await.unwrap();
    assert_eq!((r.visible, r.ask_bcc), (15, false));
    reply.cc.push(rcpt("", "new@example.net"));
    assert!(core.send(&reply, true).await.unwrap().ask_bcc);
}

/// With very many addresses only the best are kept while looking through
/// them; it must be the same ones as when all are put in order.
#[test]
fn a_large_collected_book_gives_the_same_answer() {
    let (_dir, core) = open();
    let now = lalia_core::time::now();
    {
        let conn = core.db().conn();
        let mut st = conn
            .prepare(
                "INSERT INTO harvested_addresses (address, name, seen, seen_from, seen_to, last_seen, last_to)
                 VALUES (?1, ?2, 1, 1, ?3, ?4, CASE WHEN ?3 > 0 THEN ?4 END)",
            )
            .unwrap();
        for i in 0..5000i64 {
            // Spread out, so that good ones come late.
            let k = (i * 7919) % 5000;
            let name = if k % 3 == 0 { "Kari Nord" } else { "Nordkari" };
            let written = if k % 5 == 0 { k % 40 } else { 0 };
            st.execute(rusqlite::params![
                format!("p{i}@example.org"),
                name,
                written,
                now - k * 40_000
            ])
            .unwrap();
        }
    }
    let all = core.suggest_recipients("kari", &[], 1000).unwrap();
    assert_eq!(all.len(), 1000);
    for n in [1, 8, 100] {
        let some = core.suggest_recipients("kari", &[], n).unwrap();
        assert_eq!(some, all[..n as usize], "{n}");
    }
    let without = strings(&[&all[0].address, &all[2].address]);
    let some = core.suggest_recipients("kari", &without, 2).unwrap();
    assert_eq!(some, [all[1].clone(), all[3].clone()]);
}
