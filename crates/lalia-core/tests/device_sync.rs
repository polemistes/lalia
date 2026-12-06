// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! M6 sync between devices: two Lalia instances share categories, rules,
//! views and contacts through the settings folder on the test Dovecot.

use std::sync::Arc;
use std::time::Duration;

use futures_util::TryStreamExt;
use lalia_core::Core;
use lalia_core::accounts::{AccountInput, Security, ServerSettings};
use lalia_core::categories::{CategoryInput, InboxPolicy, RuleInput};
use lalia_core::contacts::{ContactAddress, ContactInput};
use lalia_core::secrets::MemorySecrets;
use lalia_core::sync::SyncReport;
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

    fn category(&self, name: &str) -> Option<lalia_core::categories::Category> {
        self.core
            .list_categories()
            .unwrap()
            .into_iter()
            .find(|c| c.name == name)
    }

    /// Everything that is synced, in a form two devices can compare.
    fn state(&self) -> String {
        let mut out = Vec::new();
        for c in self.core.list_categories().unwrap() {
            out.push(format!(
                "category {} {} {:?} {:?}",
                c.id, c.name, c.color, c.inbox_policy
            ));
            for r in c.rules {
                out.push(format!(
                    "rule {} {} {} {} {}",
                    r.id, c.id, r.query, r.enabled, r.notify
                ));
            }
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
            .list_contacts("", None, 0, 10_000)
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
        .save_category(&CategoryInput {
            id: None,
            name: "Work".into(),
            color: Some("#336699".into()),
            inbox_policy: InboxPolicy::Never,
        })
        .unwrap();
    a.core
        .save_rule(&RuleInput {
            id: None,
            category_id: work.id.clone(),
            query: "is:read OR is:unread".into(),
            enabled: true,
            notify: true,
        })
        .unwrap();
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
    assert_eq!(a.category("Work").unwrap().total, MAIL as u64);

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

    // B turns it on and gets everything; the rule runs on B's mail.
    b.core.set_device_sync_account(Some(&b.account)).unwrap();
    let r = b.sync().await;
    let ds = r.device_sync.unwrap();
    assert!(ds.received > 0);
    assert!(!ds.uploaded, "B had nothing A did not have");
    assert_eq!(ds.rule_additions, MAIL as u64);
    assert_eq!(b.count("SELECT count(*) FROM messages"), MAIL as i64);
    assert_eq!(
        b.count("SELECT count(*) FROM locations l JOIN folders f ON f.id = l.folder_id WHERE f.path = 'Lalia-Settings'"),
        0
    );
    let bw = b.category("Work").unwrap();
    assert_eq!(bw.id, work.id);
    assert_eq!(bw.total, MAIL as u64);
    assert_eq!(bw.inbox_policy, InboxPolicy::Never);
    let bada = b.core.get_contact(&ada.id).unwrap();
    assert_eq!(bada.notes, "met at the conference");
    assert_eq!(b.state(), a.state());

    // Both change the same category; the later change wins everywhere,
    // whichever device syncs first.
    tick().await;
    let mut input = CategoryInput {
        id: Some(work.id.clone()),
        name: "Job".into(),
        color: None,
        inbox_policy: InboxPolicy::Never,
    };
    a.core.save_category(&input).unwrap();
    tick().await;
    input.name = "Office".into();
    b.core.save_category(&input).unwrap();
    a.sync().await;
    b.sync().await;
    a.sync().await;
    assert!(a.category("Office").is_some());
    assert!(a.category("Job").is_none());
    assert_eq!(b.state(), a.state());

    // A rule that keeps quiet about its mail goes to the other device
    // too. Until there is one, the folder is written in the first format,
    // which an older program reads; after that in the second.
    assert_eq!(
        format_of(&folder(&mut s).await, "organizing").as_deref(),
        Some("1")
    );
    tick().await;
    let rule = a.category("Office").unwrap().rules[0].clone();
    assert!(rule.notify);
    a.core
        .save_rule(&RuleInput {
            id: Some(rule.id.clone()),
            category_id: rule.category_id.clone(),
            query: rule.query.clone(),
            enabled: true,
            notify: false,
        })
        .unwrap();
    a.sync().await;
    b.sync().await;
    assert!(!b.category("Office").unwrap().rules[0].notify);
    assert_eq!(b.state(), a.state());
    assert_eq!(
        format_of(&folder(&mut s).await, "organizing").as_deref(),
        Some("2")
    );
    assert_eq!(
        format_of(&folder(&mut s).await, "contacts").as_deref(),
        Some("1")
    );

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

    // The same new category and group made on both before they sync: one
    // of each is left, the same on both, with the rules and members of
    // both.
    for (d, query) in [(&a, "from:a"), (&b, "from:b")] {
        let c = d
            .core
            .save_category(&CategoryInput {
                id: None,
                name: "Receipts".into(),
                color: None,
                inbox_policy: InboxPolicy::UntilRead,
            })
            .unwrap();
        d.core
            .save_rule(&RuleInput {
                id: None,
                category_id: c.id,
                query: query.into(),
                enabled: true,
                notify: true,
            })
            .unwrap();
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
    assert_eq!(r.device_sync.unwrap().merged, 2);
    a.sync().await;
    assert_eq!(b.state(), a.state());
    let receipts = a.category("Receipts").unwrap();
    let mut queries: Vec<String> = receipts.rules.iter().map(|r| r.query.clone()).collect();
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

    // A newer program's message: sync between devices stops with an error
    // and leaves it alone; mail sync goes on.
    let newer = "From: Lalia <lalia@lalia.invalid>\r\nSubject: Lalia settings: organizing\r\n\
         Message-ID: <newer@lalia.invalid>\r\nX-Lalia-Settings: 3; part=organizing\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\nnewer\r\n\
         --b\r\nContent-Type: application/json\r\n\
         Content-Disposition: attachment; filename=\"lalia-settings.json\"\r\n\r\n\
         {\"format\":3,\"part\":\"organizing\",\"device\":\"x\",\"written\":0,\"items\":{}}\r\n\
         --b--\r\n";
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
