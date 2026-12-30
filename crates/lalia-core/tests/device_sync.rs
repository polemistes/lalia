// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! M6 sync between devices: two Lalia instances share boxes, filters, tags,
//! views and contacts through the settings folder on the test Dovecot.

use std::sync::Arc;
use std::time::Duration;

use futures_util::TryStreamExt;
use lalia_core::Core;
use lalia_core::accounts::{AccountInput, Security, ServerSettings};
use lalia_core::addresses::PeopleSort;
use lalia_core::boxes::{MailBox, MailBoxInput};
use lalia_core::contacts::{ContactAddress, ContactInput};
use lalia_core::query::parse;
use lalia_core::rules::{JUNK_RULE_ID, RuleInput};
use lalia_core::secrets::MemorySecrets;
use lalia_core::sync::SyncReport;
use lalia_core::tags::TagInput;
use lalia_core::views::{ViewInput, ViewTarget};
use lalia_testkit::dovecot::{Dovecot, User};
use lalia_testkit::fixtures::{Config, generate};
use lalia_testkit::imap_fill::{Session, fill, login};

const PASSWORD: &str = "device-sync-password";
const MAIL: usize = 30;

struct Device {
    core: Arc<Core>,
    account: String,
    _dir: tempfile::TempDir,
}

fn device(port: u16) -> Device {
    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(
        Core::open_with_secrets(dir.path().join("data"), Arc::new(MemorySecrets::default()))
            .unwrap(),
    );
    let account = core
        .save_account(&AccountInput {
            name: "Test".into(),
            email: "tester@example.org".into(),
            imap: Some(ServerSettings {
                host: "127.0.0.1".into(),
                port,
                security: Security::None,
            }),
            username: "tester".into(),
            password: Some(PASSWORD.into()),
            ..Default::default()
        })
        .unwrap()
        .id;
    Device {
        core,
        account,
        _dir: dir,
    }
}

impl Device {
    async fn sync(&self) -> SyncReport {
        let r = self.core.sync_account(&self.account).await.unwrap();
        assert!(r.folder_errors.is_empty(), "{:?}", r.folder_errors);
        r
    }

    fn count(&self, sql: &str) -> i64 {
        self.core
            .db()
            .conn()
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }

    fn mail_box(&self, name: &str) -> Option<MailBox> {
        self.core
            .list_boxes()
            .unwrap()
            .into_iter()
            .find(|b| b.name == name)
    }

    fn rule(&self, query: &str, target: Option<&str>, tags: &[&str]) -> String {
        self.core
            .save_rule(&RuleInput {
                id: None,
                query: query.into(),
                box_id: target.map(Into::into),
                tags: tags.iter().map(|t| t.to_string()).collect(),
                enabled: true,
            })
            .unwrap()
            .id
    }

    fn tag(&self, name: &str) -> String {
        self.core
            .save_tag(&TagInput {
                id: None,
                name: name.into(),
                color: Some("#aa3300".into()),
            })
            .unwrap()
            .id
    }

    fn found(&self, q: &str) -> usize {
        self.core.matching_ids(&parse(q).unwrap()).unwrap().len()
    }

    /// Everything that is synced, in a form two devices can compare.
    fn state(&self) -> String {
        let mut out = Vec::new();
        for b in self.core.list_boxes().unwrap() {
            out.push(format!(
                "box {} {} {:?} {} {} {}",
                b.id, b.name, b.color, b.position, b.stay_until_read, b.notify
            ));
        }
        for t in self.core.list_tags().unwrap() {
            out.push(format!(
                "tag {} {} {:?} {} {}",
                t.id, t.name, t.color, t.position, t.keyword
            ));
        }
        for (i, r) in self.core.list_rules().unwrap().iter().enumerate() {
            let mut tags = r.tags.clone();
            tags.sort();
            out.push(format!(
                "rule {i} {} {} {:?} {tags:?} {}",
                r.id, r.query, r.box_id, r.enabled
            ));
        }
        for v in self.core.list_views().unwrap() {
            let id = v.builtin.clone().unwrap_or(v.id.clone());
            out.push(format!(
                "view {id} {} {:?} {} {:?} {:?} {}",
                v.name, v.target, v.query, v.grouping, v.sort, v.layout
            ));
        }
        for g in self.core.list_contact_groups().unwrap() {
            out.push(format!("group {} {} {}", g.id, g.name, g.members));
        }
        for c in self
            .core
            .list_contacts("", None, PeopleSort::Name, 0, 10_000)
            .unwrap()
            .contacts
        {
            let mut groups = c.groups.clone();
            groups.sort();
            out.push(format!(
                "contact {} {} {} {:?} {:?}",
                c.id, c.display_name, c.notes, c.addresses, groups
            ));
        }
        out.sort();
        out.join("\n")
    }
}

/// UIDs and raw messages in the settings folder.
async fn folder(s: &mut Session) -> Vec<(u32, Vec<u8>)> {
    s.select("Lalia-Settings").await.unwrap();
    let mut out: Vec<(u32, Vec<u8>)> = s
        .uid_fetch("1:*", "(UID BODY.PEEK[])")
        .await
        .unwrap()
        .try_collect::<Vec<_>>()
        .await
        .unwrap()
        .iter()
        .filter_map(|f| Some((f.uid?, f.body()?.to_vec())))
        .collect();
    out.sort();
    out
}

fn parts(messages: &[(u32, Vec<u8>)]) -> Vec<String> {
    let mut v: Vec<String> = messages
        .iter()
        .filter_map(|(_, raw)| {
            let text = String::from_utf8_lossy(raw);
            let line = text.lines().find(|l| l.starts_with("X-Lalia-Settings:"))?;
            Some(line.split("part=").nth(1)?.trim().to_string())
        })
        .collect();
    v.sort();
    v
}

/// The format number of the message that carries a part.
fn format_of(messages: &[(u32, Vec<u8>)], part: &str) -> Option<String> {
    messages.iter().find_map(|(_, raw)| {
        let text = String::from_utf8_lossy(raw);
        let line = text.lines().find(|l| l.starts_with("X-Lalia-Settings:"))?;
        let (format, p) = line.split_once(':')?.1.split_once("; part=")?;
        (p.trim() == part).then(|| format.trim().to_string())
    })
}

/// The organizing part as another version of the program might write it,
/// with nothing in it.
fn message_in_format(format: u32) -> String {
    format!(
        "From: Lalia <lalia@lalia.invalid>\r\nSubject: Lalia settings: organizing\r\n\
         Message-ID: <format{format}@lalia.invalid>\r\nX-Lalia-Settings: {format}; part=organizing\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\nsettings\r\n\
         --b\r\nContent-Type: application/json\r\n\
         Content-Disposition: attachment; filename=\"lalia-settings.json\"\r\n\r\n\
         {{\"format\":{format},\"part\":\"organizing\",\"device\":\"x\",\"written\":0,\"items\":{{}}}}\r\n\
         --b--\r\n"
    )
}

/// More than a second, so that change times (whole seconds) differ.
async fn tick() {
    tokio::time::sleep(Duration::from_millis(1100)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_devices_share_organizing_and_contacts() {
    let user = User::new("tester", PASSWORD);
    let Some(dv) = Dovecot::start_or_skip(std::slice::from_ref(&user)) else {
        return;
    };
    let fx = generate(&Config {
        count: MAIL,
        seed: 61,
        large_every: 0,
    });
    let mut s = login(&dv.host, dv.port, &user.name, &user.password)
        .await
        .unwrap();
    fill(&mut s, &fx).await.unwrap();

    let a = device(dv.port);
    let b = device(dv.port);

    // A sets things up, before sync between devices is on.
    let work = a
        .core
        .save_box(&MailBoxInput {
            id: None,
            name: "Work".into(),
            color: Some("#336699".into()),
            stay_until_read: true,
            notify: false,
        })
        .unwrap();
    a.tag("Viktig");
    let everything = a.rule("is:read OR is:unread", Some("work"), &["viktig"]);
    a.core
        .save_view(&ViewInput {
            id: None,
            name: "Big".into(),
            target: ViewTarget::Messages,
            query: "larger:1K".into(),
            grouping: Some("year".into()),
            sort: Some("size-desc".into()),
            layout: serde_json::json!({ "columns": ["from", "subject"] }),
        })
        .unwrap();
    let ada = a
        .core
        .save_contact(&ContactInput {
            id: None,
            display_name: "Ada Example".into(),
            notes: "met at the conference".into(),
            addresses: vec![ContactAddress {
                address: "ada@example.net".into(),
                label: "work".into(),
            }],
            groups: vec!["Friends".into()],
            extra: vec![],
        })
        .unwrap();

    // Off: mail sync does not touch the settings folder.
    let r = a.sync().await;
    assert_eq!(r.device_sync, None);
    assert_eq!(a.count("SELECT count(*) FROM messages"), MAIL as i64);
    let in_work = a.mail_box("Work").unwrap().total;
    let in_junk = a.mail_box("Junk").unwrap().total;
    assert_eq!(in_work + in_junk, MAIL as u64);
    assert!(in_work > 0);
    assert_eq!(a.found("tag:viktig"), MAIL);
    // The next sync sends the tag to the server as a keyword.
    a.sync().await;

    // A turns it on: the folder is made and gets one message per part.
    let st = a.core.set_device_sync_account(Some(&a.account)).unwrap();
    assert_eq!(st.account.as_deref(), Some(a.account.as_str()));
    let r = a.sync().await;
    assert_eq!(r.device_sync_error, None);
    let ds = r.device_sync.unwrap();
    assert!(ds.uploaded);
    assert!(ds.sent > 0);
    assert_eq!(ds.received, 0);
    assert_eq!(parts(&folder(&mut s).await), ["contacts", "organizing"]);
    let status = a.core.device_sync_status().unwrap();
    assert!(status.last_sync.is_some());
    assert_eq!(status.last_error, None);

    // The next mail sync sees the folder and leaves it out.
    let r = a.sync().await;
    assert_eq!(r.device_sync.unwrap(), Default::default());
    assert!(
        a.core
            .list_folders(&a.account)
            .unwrap()
            .iter()
            .all(|f| !f.path.contains("Lalia-Settings"))
    );
    assert_eq!(a.count("SELECT count(*) FROM messages"), MAIL as i64);

    // B turns it on and gets everything; the rule runs on B's mail. The
    // tags come with the mail, as keywords.
    b.core.set_device_sync_account(Some(&b.account)).unwrap();
    let r = b.sync().await;
    let ds = r.device_sync.unwrap();
    assert!(ds.received > 0);
    assert!(!ds.uploaded, "B had nothing A did not have");
    assert_eq!(ds.rule_additions, in_work);
    assert_eq!(b.count("SELECT count(*) FROM messages"), MAIL as i64);
    assert_eq!(
        b.count("SELECT count(*) FROM locations l JOIN folders f ON f.id = l.folder_id WHERE f.path = 'Lalia-Settings'"),
        0
    );
    assert_eq!(b.found("tag:viktig"), MAIL);
    let bw = b.mail_box("Work").unwrap();
    assert_eq!(bw.id, work.id);
    assert_eq!(bw.total, in_work);
    assert!(bw.stay_until_read && !bw.notify);
    let bada = b.core.get_contact(&ada.id).unwrap();
    assert_eq!(bada.notes, "met at the conference");
    assert_eq!(b.state(), a.state());

    // Both change the same box; the later change wins everywhere,
    // whichever device syncs first.
    tick().await;
    let mut input = MailBoxInput {
        id: Some(work.id.clone()),
        name: "Job".into(),
        color: None,
        stay_until_read: false,
        notify: true,
    };
    a.core.save_box(&input).unwrap();
    tick().await;
    input.name = "Office".into();
    b.core.save_box(&input).unwrap();
    a.sync().await;
    b.sync().await;
    a.sync().await;
    assert!(a.mail_box("Office").is_some());
    assert!(a.mail_box("Job").is_none());
    assert_eq!(b.state(), a.state());

    // Each part says the format it is written in.
    let now = folder(&mut s).await;
    assert_eq!(format_of(&now, "organizing").as_deref(), Some("3"));
    assert_eq!(format_of(&now, "contacts").as_deref(), Some("1"));

    // The order of filters, boxes and tags, a filter turned off (the Junk
    // one too), and a tag renamed, which keeps its keyword.
    tick().await;
    let later = a.tag("Later on");
    let second = a.rule("larger:2K", None, &["later on"]);
    a.core
        .order_rules(&[second.clone(), everything.clone()])
        .unwrap();
    a.core.order_tags(std::slice::from_ref(&later)).unwrap();
    a.core
        .save_tag(&TagInput {
            id: Some(later.clone()),
            name: "Some day".into(),
            color: None,
        })
        .unwrap();
    for id in [JUNK_RULE_ID, &everything] {
        let r = a.core.get_rule(id).unwrap();
        a.core
            .save_rule(&RuleInput {
                id: Some(r.id),
                query: r.query,
                box_id: r.box_id,
                tags: r.tags,
                enabled: false,
            })
            .unwrap();
    }
    a.sync().await;
    b.sync().await;
    let ids: Vec<String> = b
        .core
        .list_rules()
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, [JUNK_RULE_ID, &second, &everything]);
    assert!(!b.core.get_rule(JUNK_RULE_ID).unwrap().enabled);
    let t = b.core.get_tag("some day").unwrap();
    assert_eq!((&t.id, &t.keyword[..]), (&later, "later_on"));
    assert_eq!(b.state(), a.state());

    // A deleted tag goes from the other device, with the filter that had
    // nothing else to do.
    tick().await;
    b.core.delete_tag("some day", false).unwrap();
    b.sync().await;
    a.sync().await;
    assert!(a.core.get_tag(&later).is_err());
    assert!(a.core.get_rule(&second).is_err());
    assert_eq!(b.state(), a.state());

    // A deletion on one device and a change on the other, to other items.
    let big = b
        .core
        .list_views()
        .unwrap()
        .into_iter()
        .find(|v| v.name == "Big")
        .unwrap();
    b.core.delete_view(&big.id).unwrap();
    let mut ci = ContactInput {
        id: Some(ada.id.clone()),
        display_name: "Ada Example".into(),
        notes: "now in Oslo".into(),
        addresses: vec![ContactAddress {
            address: "ada@example.net".into(),
            label: "work".into(),
        }],
        groups: vec!["Friends".into()],
        extra: vec![],
    };
    a.core.save_contact(&ci).unwrap();
    b.sync().await;
    a.sync().await;
    b.sync().await;
    assert!(a.core.list_views().unwrap().iter().all(|v| v.name != "Big"));
    assert_eq!(b.core.get_contact(&ada.id).unwrap().notes, "now in Oslo");
    assert_eq!(b.state(), a.state());

    // A built-in view changed on one device reaches the other.
    let inbox = a
        .core
        .list_views()
        .unwrap()
        .into_iter()
        .find(|v| v.builtin.as_deref() == Some("inbox"))
        .unwrap();
    tick().await;
    a.core
        .save_view(&ViewInput {
            id: Some(inbox.id.clone()),
            name: inbox.name.clone(),
            target: inbox.target,
            query: inbox.query.clone(),
            grouping: Some("year".into()),
            sort: inbox.sort.clone(),
            layout: inbox.layout.clone(),
        })
        .unwrap();
    a.sync().await;
    b.sync().await;
    let binbox = b
        .core
        .list_views()
        .unwrap()
        .into_iter()
        .find(|v| v.builtin.as_deref() == Some("inbox"))
        .unwrap();
    assert_eq!(binbox.grouping.as_deref(), Some("year"));
    assert_eq!(b.state(), a.state());

    // The same new box, tag and group made on both before they sync: one
    // of each is left, the same on both, with the filters, mail and members
    // of both.
    for (d, query) in [(&a, "from:a"), (&b, "from:b")] {
        d.core
            .save_box(&MailBoxInput {
                id: None,
                name: "Receipts".into(),
                color: None,
                stay_until_read: false,
                notify: true,
            })
            .unwrap();
        d.tag("Taxes");
        d.rule(query, Some("receipts"), &["taxes"]);
        let pick = d.core.matching_ids(&parse("is:read").unwrap()).unwrap();
        d.core.tag_messages("taxes", &pick[..2]).unwrap();
        d.core.move_to_box("receipts", &pick[..1]).unwrap();
        tick().await;
    }
    let bob = b
        .core
        .save_contact(&ContactInput {
            id: None,
            display_name: "Bob Example".into(),
            notes: String::new(),
            addresses: vec![ContactAddress {
                address: "bob@example.net".into(),
                label: String::new(),
            }],
            groups: vec!["Family".into()],
            extra: vec![],
        })
        .unwrap();
    ci.groups = vec!["Friends".into(), "Family".into()];
    tick().await;
    a.core.save_contact(&ci).unwrap();
    a.sync().await;
    let r = b.sync().await;
    assert_eq!(r.device_sync.unwrap().merged, 3);
    a.sync().await;
    assert_eq!(b.state(), a.state());
    let receipts = a.mail_box("Receipts").unwrap();
    let mut queries = Vec::new();
    for d in [&a, &b] {
        assert_eq!(d.mail_box("Receipts").unwrap().total, 1);
        assert!(d.found("tag:taxes") >= 2);
    }
    let taxes = a.core.get_tag("taxes").unwrap().id;
    for r in a.core.list_rules().unwrap() {
        if r.box_id.as_ref() == Some(&receipts.id) {
            assert_eq!(r.tags, [taxes.as_str()]);
            queries.push(r.query);
        }
    }
    queries.sort();
    assert_eq!(queries, ["from:a", "from:b"]);
    let family: Vec<_> = a
        .core
        .list_contact_groups()
        .unwrap()
        .into_iter()
        .filter(|g| g.name == "Family")
        .collect();
    assert_eq!(family.len(), 1);
    assert_eq!(family[0].members, 2);
    assert!(a.core.get_contact(&bob.id).unwrap().groups.len() == 1);

    // People put in a group from a message: the group and the contact made
    // for the address are there on the other device.
    tick().await;
    let new = lalia_core::send::Recipient {
        name: "Carol".into(),
        address: "carol@example.net".into(),
    };
    a.core
        .add_to_group("Choir", std::slice::from_ref(&bob.id), &[new])
        .unwrap();
    a.sync().await;
    b.sync().await;
    assert_eq!(b.state(), a.state());
    let choir = b.core.recipients_of(&["choir".into()], &[]).unwrap();
    assert_eq!(
        choir.text,
        "Bob Example <bob@example.net>, Carol <carol@example.net>"
    );

    // Two devices wrote at once: the folder holds two messages for a part.
    // The next device to sync leaves one per part.
    let before = folder(&mut s).await;
    assert_eq!(parts(&before), ["contacts", "organizing"]);
    let copy = before[0].1.clone();
    s.append("Lalia-Settings", Some("(\\Seen)"), None, &copy)
        .await
        .unwrap();
    assert_eq!(folder(&mut s).await.len(), 3);
    let r = b.sync().await;
    assert!(r.device_sync.unwrap().uploaded);
    assert_eq!(parts(&folder(&mut s).await), ["contacts", "organizing"]);
    a.sync().await;
    assert_eq!(b.state(), a.state());

    // A message that is not Lalia's is left alone.
    let stray = b"From: someone@example.org\r\nSubject: hello\r\nMessage-ID: <stray@example.org>\r\n\r\nhi\r\n";
    s.append("Lalia-Settings", None, None, stray).await.unwrap();
    tick().await;
    b.core.delete_contact(&bob.id).unwrap();
    b.sync().await;
    a.sync().await;
    assert!(a.core.get_contact(&bob.id).is_err());
    let now = folder(&mut s).await;
    assert_eq!(now.len(), 3);
    assert_eq!(parts(&now), ["contacts", "organizing"]);
    assert_eq!(b.state(), a.state());

    // What an older program left is ignored, and replaced at the next
    // write.
    let older = message_in_format(2);
    s.append("Lalia-Settings", None, None, older.as_bytes())
        .await
        .unwrap();
    let r = a.sync().await;
    assert_eq!(r.device_sync_error, None);
    assert_eq!(b.state(), a.state());
    tick().await;
    a.tag("One more");
    a.sync().await;
    b.sync().await;
    assert_eq!(b.state(), a.state());
    let now = folder(&mut s).await;
    assert_eq!(now.len(), 3);
    assert_eq!(format_of(&now, "organizing").as_deref(), Some("3"));

    // A newer program's message: sync between devices stops with an error
    // and leaves it alone; mail sync goes on.
    let newer = message_in_format(4);
    s.append("Lalia-Settings", None, None, newer.as_bytes())
        .await
        .unwrap();
    let r = a.sync().await;
    assert_eq!(r.device_sync, None);
    assert!(r.device_sync_error.unwrap().contains("newer"));
    assert_eq!(folder(&mut s).await.len(), 4);
    assert!(a.core.device_sync_status().unwrap().last_error.is_some());
    let err = a.core.device_sync().await.unwrap_err();
    assert!(err.message.contains("newer"));

    // Turned off: mail sync no longer touches the folder.
    a.core.set_device_sync_account(None).unwrap();
    let r = a.sync().await;
    assert_eq!((r.device_sync, r.device_sync_error), (None, None));
    assert!(a.core.device_sync().await.is_err());
    s.logout().await.unwrap();
}
