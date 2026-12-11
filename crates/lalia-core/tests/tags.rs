// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Tags on the server, against Dovecot: Lalia's tags are IMAP keywords on
//! every server copy, and keywords other programs set are tags here. Also
//! the Junk folder, the accounts of a message, and the location scopes,
//! which need a server too.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use futures_util::TryStreamExt;
use lalia_core::accounts::{AccountInput, Security, ServerSettings};
use lalia_core::bulk::{BulkAction, BulkRequest};
use lalia_core::import::ImportOptions;
use lalia_core::query::parse;
use lalia_core::rules::RuleInput;
use lalia_core::scope::{Scope, ScopeLocation};
use lalia_core::secrets::MemorySecrets;
use lalia_core::tags::TagInput;
use lalia_core::{Core, ErrorKind};
use lalia_testkit::dovecot::{Dovecot, User};
use lalia_testkit::imap_fill::{Session, login};
use lalia_testkit::proxy::{FlakyProxy, ProxyMode};

const PASSWORD: &str = "tag-test-password";

struct Env {
    dv: Dovecot,
    proxy: FlakyProxy,
    core: Arc<Core>,
    account: String,
    dir: tempfile::TempDir,
}

/// Dovecot with an empty account, and a Lalia that reaches it through a
/// proxy.
async fn setup() -> Option<Env> {
    let user = User::new("tester", PASSWORD);
    let dv = Dovecot::start_or_skip(std::slice::from_ref(&user))?;
    let proxy = FlakyProxy::start(dv.port).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(
        Core::open_with_secrets(dir.path().join("data"), Arc::new(MemorySecrets::default()))
            .unwrap(),
    );
    let account = core.save_account(&account(proxy.port, "Test")).unwrap().id;
    Some(Env {
        dv,
        proxy,
        core,
        account,
        dir,
    })
}

fn account(port: u16, name: &str) -> AccountInput {
    AccountInput {
        name: name.into(),
        email: "tester@example.org".into(),
        imap: Some(ServerSettings {
            host: "127.0.0.1".into(),
            port,
            security: Security::None,
        }),
        username: "tester".into(),
        password: Some(PASSWORD.into()),
        ..Default::default()
    }
}

fn mail(subject: &str) -> Vec<u8> {
    format!(
        "From: anna@friends.example\r\nTo: tester@example.org\r\nSubject: {subject}\r\n\
         Date: Sat, 05 Dec 2026 10:00:00 +0000\r\nMessage-ID: <{subject}@new.example>\r\n\r\nHello.\r\n"
    )
    .into_bytes()
}

impl Env {
    /// Another mail program, connected to the server directly.
    async fn other(&self) -> Session {
        login(&self.dv.host, self.dv.port, "tester", PASSWORD)
            .await
            .unwrap()
    }

    async fn sync(&self) {
        let r = self.core.sync_account(&self.account).await.unwrap();
        assert!(r.folder_errors.is_empty(), "{:?}", r.folder_errors);
        let ops = self.core.list_pending_ops(None).unwrap();
        assert!(ops.is_empty(), "left in the queue: {ops:?}");
    }

    fn found(&self, q: &str) -> BTreeSet<String> {
        let conn = self.core.matching_ids(&parse(q).unwrap()).unwrap();
        conn.into_iter().map(|id| self.subject(id)).collect()
    }

    fn subject(&self, id: i64) -> String {
        self.core
            .db()
            .conn()
            .query_row("SELECT subject FROM messages WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
    }

    fn id(&self, subject: &str) -> i64 {
        self.core
            .db()
            .conn()
            .query_row(
                "SELECT id FROM messages WHERE subject = ?1",
                [subject],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn tag(&self, name: &str) -> String {
        self.core
            .save_tag(&TagInput {
                id: None,
                name: name.into(),
                color: None,
            })
            .unwrap()
            .id
    }
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

/// The keywords of every message in a folder, by subject.
async fn keywords(s: &mut Session, folder: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mb = s.select(folder).await.unwrap();
    if mb.exists == 0 {
        return BTreeMap::new();
    }
    let fetched: Vec<async_imap::types::Fetch> = s
        .uid_fetch("1:*", "(FLAGS BODY.PEEK[HEADER.FIELDS (SUBJECT)])")
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    fetched
        .iter()
        .map(|f| {
            let header = String::from_utf8_lossy(f.header().unwrap()).to_string();
            let subject = header.trim().trim_start_matches("Subject: ").to_string();
            let words = f
                .flags()
                .filter_map(|x| match x {
                    // Dovecot sets these itself.
                    async_imap::types::Flag::Custom(k) if !k.contains("Attachment") => {
                        Some(k.to_string())
                    }
                    _ => None,
                })
                .collect();
            (subject, words)
        })
        .collect()
}

/// Change flags the way another program would. `what` as in
/// `+FLAGS (word)`.
async fn store(s: &mut Session, folder: &str, subject: &str, what: &str) {
    s.select(folder).await.unwrap();
    let uids = s
        .uid_search(format!("HEADER SUBJECT {subject}"))
        .await
        .unwrap();
    for uid in uids {
        let _: Vec<_> = s
            .uid_store(uid.to_string(), what)
            .await
            .unwrap()
            .try_collect()
            .await
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn tags_go_to_every_copy_and_come_from_other_programs() {
    let Some(env) = setup().await else { return };
    let mut s = env.other().await;
    for (folder, flags, subject) in [
        ("INBOX", None, "one"),
        ("INBOX", Some("($label2 own_word $Forwarded)"), "two"),
        ("INBOX", None, "three"),
        ("Archive", None, "one"),
    ] {
        s.append(folder, flags, None, &mail(subject)).await.unwrap();
    }
    env.sync().await;
    // Thunderbird's second label is the tag Work; its own words are offered.
    assert_eq!(env.found("tag:work"), set(&["two"]));
    assert_eq!(env.found("keyword:$label2"), set(&["two"]));
    let unknown: Vec<String> = env
        .core
        .unknown_keywords()
        .unwrap()
        .into_iter()
        .map(|k| k.keyword)
        .collect();
    assert_eq!(unknown, ["own_word"]);

    // A tag set here goes to both copies.
    env.tag("Blå bær");
    env.core.tag_messages("blå bær", &[env.id("one")]).unwrap();
    env.sync().await;
    for folder in ["INBOX", "Archive"] {
        let k = keywords(&mut s, folder).await;
        assert_eq!(k["one"], set(&["bl&AOU-_b&AOY-r"]), "{folder}");
    }

    // Set and taken off without a connection: sent when there is one.
    env.proxy.set_mode(ProxyMode::Refuse);
    env.core
        .tag_messages("blå bær", &[env.id("three")])
        .unwrap();
    env.core
        .untag_messages("blå bær", &[env.id("one")])
        .unwrap();
    env.core.untag_messages("work", &[env.id("two")]).unwrap();
    let e = env.core.sync_account(&env.account).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Network);
    assert!(!env.core.list_pending_ops(None).unwrap().is_empty());
    env.proxy.set_mode(ProxyMode::Pass);
    env.sync().await;
    let inbox = keywords(&mut s, "INBOX").await;
    assert_eq!(inbox["three"], set(&["bl&AOU-_b&AOY-r"]));
    assert_eq!(inbox["one"], set(&[]));
    assert_eq!(inbox["two"], set(&["own_word", "$Forwarded"]));
    assert_eq!(keywords(&mut s, "Archive").await["one"], set(&[]));

    // Another program sets one tag and takes off another.
    store(&mut s, "INBOX", "three", "-FLAGS (bl&AOU-_b&AOY-r)").await;
    store(&mut s, "INBOX", "two", "+FLAGS (bl&AOU-_b&AOY-r $label5)").await;
    env.sync().await;
    assert_eq!(env.found("tag:\"blå bær\""), set(&["two"]));
    assert_eq!(env.found("tag:later"), set(&["two"]));
    // That counts as taken off by hand: a filter does not put it back.
    let r = env
        .core
        .save_rule(&RuleInput {
            id: None,
            query: "from:anna".into(),
            box_id: None,
            tags: vec!["blå bær".into()],
            enabled: true,
        })
        .unwrap();
    env.core.run_rules(Some(&r.id), false).unwrap();
    assert_eq!(env.found("tag:\"blå bær\""), set(&["two"]));
    env.core.delete_rule(&r.id, false).unwrap();

    // A change waiting here wins over one on the server.
    env.core
        .tag_messages("blå bær", &[env.id("three")])
        .unwrap();
    env.core.untag_messages("later", &[env.id("two")]).unwrap();
    store(&mut s, "INBOX", "three", "-FLAGS (bl&AOU-_b&AOY-r)").await;
    store(&mut s, "INBOX", "two", "+FLAGS ($label5)").await;
    env.sync().await;
    env.sync().await;
    assert_eq!(env.found("tag:\"blå bær\""), set(&["two", "three"]));
    assert_eq!(env.found("tag:later"), set(&[]));
    let inbox = keywords(&mut s, "INBOX").await;
    assert_eq!(inbox["three"], set(&["bl&AOU-_b&AOY-r"]));
    assert!(!inbox["two"].contains("$label5"));

    // One copy changed elsewhere: the tag follows, on the other copy too.
    store(&mut s, "Archive", "one", "+FLAGS ($label2)").await;
    env.sync().await;
    assert_eq!(env.found("tag:work"), set(&["one"]));
    assert_eq!(keywords(&mut s, "INBOX").await["one"], set(&["$label2"]));

    // A renamed tag keeps its keyword; a deleted one goes from the server.
    let t = env.core.get_tag("blå bær").unwrap();
    env.core
        .save_tag(&TagInput {
            id: Some(t.id.clone()),
            name: "Berries".into(),
            color: None,
        })
        .unwrap();
    env.sync().await;
    assert_eq!(env.found("tag:berries"), set(&["two", "three"]));
    let dry = env.core.delete_tag(&t.id, true).unwrap();
    assert_eq!((dry.messages, dry.server_copies), (2, 2));
    assert!(env.core.list_pending_ops(None).unwrap().is_empty());
    env.core.delete_tag(&t.id, false).unwrap();
    env.sync().await;
    let inbox = keywords(&mut s, "INBOX").await;
    assert_eq!(inbox["three"], set(&[]));
    assert_eq!(inbox["two"], set(&["own_word", "$Forwarded"]));

    // A word of another program, made a tag with one click.
    env.core.adopt_keyword("own_word", Some("Mine")).unwrap();
    assert_eq!(env.found("tag:mine"), set(&["two"]));
    s.logout().await.unwrap();
}

/// Mail put on a server brings its tags; mail taken to this device keeps
/// them, and its account.
#[tokio::test(flavor = "multi_thread")]
async fn tags_and_accounts_follow_mail_between_places() {
    let Some(env) = setup().await else { return };
    let mut s = env.other().await;
    s.append("INBOX", Some("($label1)"), None, &mail("server"))
        .await
        .unwrap();
    s.append("INBOX", None, None, &mail("both")).await.unwrap();
    env.sync().await;
    let file = env.dir.path().join("Backup");
    let mut mbox = Vec::new();
    for subject in ["both", "local"] {
        mbox.extend_from_slice(b"From - Mon Jan  1 10:00:00 2024\n");
        mbox.extend(mail(subject).into_iter().filter(|b| *b != b'\r'));
        mbox.push(b'\n');
    }
    std::fs::write(&file, mbox).unwrap();
    env.core.import(&file, &ImportOptions::default()).unwrap();

    // The four locations: in both places is only what was imported too.
    let shown = |location: ScopeLocation, accounts: &[&str]| -> BTreeSet<String> {
        let scope = Scope {
            location,
            accounts: accounts.iter().map(|s| s.to_string()).collect(),
            ..Scope::default()
        };
        env.core
            .run_view("inbox", None, &scope, 0, 50)
            .unwrap()
            .messages
            .into_iter()
            .map(|m| m.subject)
            .collect()
    };
    use ScopeLocation::{Anywhere, Both, DeviceOnly, ServerOnly};
    assert_eq!(shown(Anywhere, &[]), set(&["server", "both", "local"]));
    assert_eq!(shown(ServerOnly, &[]), set(&["server"]));
    assert_eq!(shown(DeviceOnly, &[]), set(&["local"]));
    assert_eq!(shown(Both, &[]), set(&["both"]));
    assert_eq!(shown(Anywhere, &["none"]), set(&["local"]));
    assert_eq!(env.found("account:none"), set(&["local"]));

    // To this device: the tag and the account stay.
    env.core
        .move_to_device("subject:server", &Scope::default(), false)
        .unwrap();
    env.sync().await;
    assert_eq!(shown(DeviceOnly, &[]), set(&["server", "local"]));
    assert_eq!(env.found("tag:important"), set(&["server"]));
    assert_eq!(shown(Anywhere, &[&env.account]), set(&["server", "both"]));
    assert_eq!(env.found("account:test"), set(&["server", "both"]));

    // To the server: the tags go along as keywords in the upload.
    env.tag("Viktig sak");
    env.core
        .tag_messages("viktig sak", &[env.id("local"), env.id("server")])
        .unwrap();
    env.proxy.take_sent();
    env.core
        .move_to_server(
            "location:device-only",
            &Scope::default(),
            &env.account,
            "Archive",
            false,
        )
        .unwrap();
    env.sync().await;
    let k = keywords(&mut s, "Archive").await;
    assert_eq!(k["local"], set(&["viktig_sak"]));
    assert_eq!(k["server"], set(&["$label1", "viktig_sak"]));
    let sent = env.proxy.take_sent();
    assert!(sent.iter().all(|l| !l.contains("STORE")));
    assert_eq!(env.found("account:none"), set(&[]));

    // The account goes: its mail belongs to none.
    env.core
        .move_to_device("subject:server", &Scope::default(), false)
        .unwrap();
    env.sync().await;
    env.core.delete_account(&env.account, false).unwrap();
    let n: i64 = env
        .core
        .db()
        .conn()
        .query_row("SELECT count(*) FROM message_accounts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
    assert!(env.found("account:none").contains("server"));
    s.logout().await.unwrap();
}

/// A server that takes no new keywords: tags stay on this device, the
/// account says so, and nothing is tried.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_keywords_keeps_tags_here() {
    let Some(env) = setup().await else { return };
    let mut s = env.other().await;
    s.append("INBOX", None, None, &mail("one")).await.unwrap();
    env.proxy.refuse_new_keywords(true);
    env.sync().await;
    let a = env.core.get_account(&env.account).unwrap();
    assert!(
        a.folders_without_tags.contains(&"INBOX".to_string()),
        "{:?}",
        a.folders_without_tags
    );
    env.tag("Local");
    env.proxy.take_sent();
    env.core.tag_messages("local", &[env.id("one")]).unwrap();
    env.sync().await;
    env.sync().await;
    assert!(env.proxy.take_sent().iter().all(|l| !l.contains("STORE")));
    assert_eq!(env.found("tag:local"), set(&["one"]));
    assert_eq!(keywords(&mut s, "INBOX").await["one"], set(&[]));
    // Other flags still go.
    env.core
        .bulk(&BulkRequest {
            action: BulkAction::Flag,
            query: String::new(),
            scope: Scope::default(),
            dry_run: false,
        })
        .unwrap();
    env.sync().await;
    assert_eq!(
        env.proxy
            .take_sent()
            .iter()
            .filter(|l| l.contains("STORE"))
            .count(),
        1
    );

    // The server takes them after all.
    env.proxy.refuse_new_keywords(false);
    env.sync().await;
    let a = env.core.get_account(&env.account).unwrap();
    assert!(a.folders_without_tags.is_empty());
    s.logout().await.unwrap();
}

/// A filter run that tags thousands of messages is a few commands.
#[tokio::test(flavor = "multi_thread")]
async fn a_large_filter_run_is_few_commands() {
    const COUNT: usize = 10_000;
    let Some(env) = setup().await else { return };
    let mut s = env.other().await;
    let mut fillers = Vec::new();
    for part in 0..8 {
        let mut s = env.other().await;
        fillers.push(tokio::spawn(async move {
            for i in (part..COUNT).step_by(8) {
                let folder = if i % 4 == 0 { "Archive" } else { "INBOX" };
                s.append(folder, None, None, &mail(&format!("m{i}")))
                    .await
                    .unwrap();
            }
        }));
    }
    for f in fillers {
        f.await.unwrap();
    }
    env.sync().await;
    env.tag("All");
    let r = env
        .core
        .save_rule(&RuleInput {
            id: None,
            query: "from:anna".into(),
            box_id: None,
            tags: vec!["all".into()],
            enabled: true,
        })
        .unwrap();
    let dry = env.core.run_rules(Some(&r.id), true).unwrap();
    assert_eq!(
        (dry.tags[0].added, dry.tags[0].server_copies),
        (COUNT as u64, COUNT as u64)
    );
    env.core.run_rules(Some(&r.id), false).unwrap();
    let ops = env.core.list_pending_ops(None).unwrap();
    assert!(ops.len() <= 2, "{} operations queued", ops.len());
    env.proxy.take_sent();
    env.sync().await;
    let stores = env
        .proxy
        .take_sent()
        .iter()
        .filter(|l| l.contains("UID STORE"))
        .count();
    // 7,500 in one folder and 2,500 in the other, 500 in each command.
    assert_eq!(stores, 20);
    for (folder, n) in [("INBOX", COUNT * 3 / 4), ("Archive", COUNT / 4)] {
        s.select(folder).await.unwrap();
        assert_eq!(s.uid_search("KEYWORD all").await.unwrap().len(), n);
    }
    s.logout().await.unwrap();
}

/// Mail another program moves to the Junk folder is in the Junk box, and
/// leaves it when it is moved out. What the user placed stays.
#[tokio::test(flavor = "multi_thread")]
async fn the_junk_box_follows_the_junk_folder() {
    let Some(env) = setup().await else { return };
    let mut s = env.other().await;
    for subject in ["one", "two", "three"] {
        s.append("INBOX", None, None, &mail(subject)).await.unwrap();
    }
    s.append("Junk", None, None, &mail("offer")).await.unwrap();
    env.sync().await;
    assert_eq!(env.found("box:junk"), set(&["offer"]));
    assert_eq!(env.found("in:inbox"), set(&["one", "two", "three"]));

    async fn mv(s: &mut Session, from: &str, subject: &str, to: &str) {
        s.select(from).await.unwrap();
        let uids = s
            .uid_search(format!("HEADER SUBJECT {subject}"))
            .await
            .unwrap();
        for uid in uids {
            s.uid_mv(uid.to_string(), to).await.unwrap();
        }
    }
    mv(&mut s, "INBOX", "one", "Junk").await;
    env.sync().await;
    assert_eq!(env.found("box:junk"), set(&["offer", "one"]));
    mv(&mut s, "Junk", "offer", "INBOX").await;
    env.sync().await;
    assert_eq!(env.found("box:junk"), set(&["one"]));
    assert_eq!(env.found("in:inbox"), set(&["offer", "two", "three"]));

    // Back to the Inbox by hand, and then to Junk by another program: the
    // user's word stands.
    env.core.to_inbox(&[env.id("one")]).unwrap();
    mv(&mut s, "Junk", "one", "INBOX").await;
    env.sync().await;
    mv(&mut s, "INBOX", "one", "Junk").await;
    env.sync().await;
    assert_eq!(env.found("box:junk"), set(&[]));
    assert!(env.found("in:trash").is_empty());
    s.logout().await.unwrap();
}
