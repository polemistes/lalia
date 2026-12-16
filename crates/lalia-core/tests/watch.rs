// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The watcher, against the test Dovecot: new mail at once through IDLE,
//! and changes made here sent at once. No test here asks for a sync after
//! the first one: what arrives, arrives because the watcher brought it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use lalia_core::Core;
use lalia_core::accounts::{AccountInput, Security, ServerSettings};
use lalia_core::query::parse;
use lalia_core::reader::FlagChange;
use lalia_core::scope::Scope;
use lalia_core::secrets::MemorySecrets;
use lalia_core::sync::SyncReport;
use lalia_core::watch::{WatchStage, WatchTimings};
use lalia_testkit::dovecot::{Dovecot, User};
use lalia_testkit::fixtures::{Config, generate};
use lalia_testkit::imap_fill::{Session, fill, login};
use lalia_testkit::proxy::{FlakyProxy, ProxyMode};

const PASSWORD: &str = "watch-test-password";
/// Unread messages in the Inbox from the start, with the subject "Waiting".
const UNREAD: u32 = 4;
/// Long enough for a slow machine; what is waited for takes far less.
const SOON: Duration = Duration::from_secs(20);

struct Env {
    dv: Dovecot,
    user: User,
    core: Arc<Core>,
    account: String,
    _dir: tempfile::TempDir,
}

fn input(port: u16) -> AccountInput {
    AccountInput {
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
    }
}

/// Short waits, so that the tests are quick.
fn quick() -> WatchTimings {
    WatchTimings {
        settle: Duration::from_millis(30),
        retry: Duration::from_millis(200),
        retry_max: Duration::from_secs(1),
        answer: Duration::from_secs(10),
        ..Default::default()
    }
}

/// Dovecot with some mail, and a data directory with an account for it.
async fn setup(count: usize) -> Option<Env> {
    let user = User::new("tester", PASSWORD);
    let dv = Dovecot::start_or_skip(std::slice::from_ref(&user))?;
    let mut s = login(&dv.host, dv.port, &user.name, &user.password)
        .await
        .unwrap();
    let fx = generate(&Config {
        count,
        seed: 77,
        large_every: 0,
    });
    fill(&mut s, &fx).await.unwrap();
    // Unread mail in the Inbox, for the tests to mark and move.
    for n in 0..UNREAD {
        s.append("INBOX", None, None, message("Waiting", n))
            .await
            .unwrap();
    }
    s.logout().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(
        Core::open_with_secrets(dir.path().join("data"), Arc::new(MemorySecrets::default()))
            .unwrap(),
    );
    let account = core.save_account(&input(dv.port)).unwrap().id;
    Some(Env {
        dv,
        user,
        core,
        account,
        _dir: dir,
    })
}

fn message(what: &str, n: u32) -> Vec<u8> {
    format!(
        "From: Sender {n} <sender{n}@example.net>\r\nTo: tester@example.org\r\n\
         Subject: {what} {n}\r\nMessage-ID: <{what}-{n}@example.net>\r\n\
         Date: Wed, 16 Dec 2026 10:00:00 +0000\r\n\r\nNumber {n}.\r\n"
    )
    .into_bytes()
}

/// A message that comes while the watcher watches.
fn fresh(n: u32) -> Vec<u8> {
    message("Fresh", n)
}

impl Env {
    /// Another program at the same account.
    async fn other(&self) -> Session {
        let mut s = login(
            &self.dv.host,
            self.dv.port,
            &self.user.name,
            &self.user.password,
        )
        .await
        .unwrap();
        s.select("INBOX").await.unwrap();
        s
    }

    /// Point the account at another port (a proxy), or change how it is
    /// checked.
    fn save(&self, port: u16, check_automatically: bool) {
        let mut i = input(port);
        i.id = Some(self.account.clone());
        i.password = None;
        i.check_automatically = check_automatically;
        self.core.save_account(&i).unwrap();
    }

    /// The unread messages that were in the Inbox from the start.
    fn waiting(&self) -> Vec<i64> {
        let ids = self.ids("subject:Waiting folder:INBOX -is:read");
        assert_eq!(ids.len(), UNREAD as usize);
        ids
    }

    fn ids(&self, q: &str) -> Vec<i64> {
        self.core.matching_ids(&parse(q).unwrap()).unwrap()
    }

    fn uid(&self, message: i64, folder: &str) -> Option<u32> {
        self.core
            .db()
            .conn()
            .query_row(
                "SELECT l.uid FROM locations l JOIN folders f ON f.id = l.folder_id
                 WHERE l.message_id = ?1 AND f.path = ?2",
                (message, folder),
                |r| r.get(0),
            )
            .ok()
    }

    fn stage(&self) -> Option<WatchStage> {
        self.core
            .watch_states()
            .into_iter()
            .find(|s| s.account_id == self.account)
            .map(|s| s.stage)
    }

    async fn until_stage(&self, stage: WatchStage) {
        until(&format!("the watcher is {stage:?}"), || {
            self.stage() == Some(stage)
        })
        .await;
    }

    fn queued(&self) -> usize {
        self.core.list_pending_ops(None).unwrap().len()
    }

    /// The number to ask for news from.
    async fn now(&self) -> u64 {
        self.core.watch_news(None, Duration::ZERO).await.seq
    }

    /// The watcher's reports after `after`, until one of them is what is
    /// waited for.
    async fn news_until(
        &self,
        after: u64,
        what: &str,
        wanted: impl Fn(&SyncReport) -> bool,
    ) -> Vec<SyncReport> {
        let start = Instant::now();
        let mut all = Vec::new();
        let mut after = after;
        while start.elapsed() < SOON {
            let news = self
                .core
                .watch_news(Some(after), SOON - start.elapsed())
                .await;
            after = news.seq;
            all.extend(news.reports);
            if all.iter().any(&wanted) {
                return all;
            }
        }
        panic!("no report in time: {what}; got {all:?}");
    }

    /// The watcher's reports after `after` during a short while.
    async fn news_for(&self, after: u64, time: Duration) -> Vec<SyncReport> {
        tokio::time::sleep(time).await;
        self.core
            .watch_news(Some(after), Duration::ZERO)
            .await
            .reports
    }
}

/// Wait until something is so.
async fn until(what: &str, so: impl Fn() -> bool) {
    let start = Instant::now();
    while !so() {
        assert!(start.elapsed() < SOON, "not in time: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The flags of a message on the server, as another program sees them.
async fn flags_on_server(s: &mut Session, uid: u32) -> String {
    s.noop().await.unwrap();
    let fetched: Vec<async_imap::types::Fetch> = s
        .uid_fetch(uid.to_string(), "FLAGS")
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    fetched
        .iter()
        .flat_map(|f| f.flags().map(|x| format!("{x:?}")).collect::<Vec<_>>())
        .collect::<Vec<_>>()
        .join(" ")
}

async fn until_flag(s: &mut Session, uid: u32, flag: &str, there: bool) {
    let start = Instant::now();
    loop {
        let flags = flags_on_server(s, uid).await;
        if flags.contains(flag) == there {
            return;
        }
        assert!(
            start.elapsed() < SOON,
            "{flag} on the server should be {there}; it has: {flags}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn store(s: &mut Session, uid: u32, what: &str) {
    let _: Vec<_> = s
        .uid_store(uid.to_string(), what)
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn new_mail_is_here_when_it_arrives() {
    let Some(env) = setup(30).await else {
        return;
    };
    env.core.sync_account(&env.account).await.unwrap();
    env.core.start_watch_with(quick());
    // Starting twice is starting once.
    env.core.start_watch_with(quick());
    env.until_stage(WatchStage::Watching).await;
    let after = env.now().await;

    let mut other = env.other().await;
    let sent = Instant::now();
    other.append("INBOX", None, None, fresh(1)).await.unwrap();
    let news = env
        .news_until(after, "the new message", |r| r.new_messages == 1)
        .await;
    assert!(
        sent.elapsed() < Duration::from_secs(10),
        "took {:?}",
        sent.elapsed()
    );
    // Announced as a check would announce it.
    let report = news.iter().find(|r| r.new_messages == 1).unwrap();
    assert_eq!(report.account_id, env.account);
    assert_eq!(report.new_mail.count, 1);
    assert_eq!(report.new_mail.messages[0].subject, "Fresh 1");
    assert_eq!(report.new_mail.messages[0].from, "Sender 1");
    // The Inbox alone was looked at: the other folders are as they were.
    assert_eq!(report.folders, 0);
    assert_eq!(env.ids("subject:\"Fresh 1\" in:inbox is:unread").len(), 1);

    // And again: the watcher went back to watching. Several at once too.
    env.until_stage(WatchStage::Watching).await;
    let after = env.now().await;
    for n in 2..=4 {
        other.append("INBOX", None, None, fresh(n)).await.unwrap();
    }
    until("three more messages", || {
        env.ids("subject:Fresh").len() == 4
    })
    .await;
    let news = env.news_for(after, Duration::from_millis(300)).await;
    assert_eq!(news.iter().map(|r| r.new_messages).sum::<u64>(), 3);
    assert_eq!(news.iter().map(|r| r.new_mail.count).sum::<u64>(), 3);
    assert_eq!(env.queued(), 0);

    // A check afterwards finds nothing left to do.
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!((r.new_messages, r.linked, r.removed_locations), (0, 0, 0));
    env.core.stop_watch().await;
    assert!(env.core.watch_states().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_mark_reaches_the_server_at_once() {
    let Some(env) = setup(60).await else {
        return;
    };
    env.core.sync_account(&env.account).await.unwrap();
    env.core.start_watch_with(quick());
    env.until_stage(WatchStage::Watching).await;
    let after = env.now().await;
    let unread = env.waiting();
    let (first, second) = (unread[0], unread[1]);
    let mut other = env.other().await;
    let uid = env.uid(first, "INBOX").unwrap();
    assert!(!flags_on_server(&mut other, uid).await.contains("Seen"));

    // What the reader does when a message is opened.
    let marked = Instant::now();
    env.core
        .set_flags(&FlagChange {
            ids: vec![first],
            read: Some(true),
            flagged: None,
        })
        .unwrap();
    until_flag(&mut other, uid, "Seen", true).await;
    assert!(
        marked.elapsed() < Duration::from_secs(10),
        "took {:?}",
        marked.elapsed()
    );
    until("the queue is empty", || env.queued() == 0).await;
    // The report says that it was sent, and nothing else: no flag update
    // that would have the lists loaded again under the reader.
    let news = env.news_for(after, Duration::from_millis(500)).await;
    assert_eq!(news.len(), 1, "{news:?}");
    assert_eq!(news[0].ops_done, 1);
    assert_eq!(
        (
            news[0].flag_updates,
            news[0].new_messages,
            news[0].removed_locations
        ),
        (0, 0, 0)
    );

    // Flagged, and unread again, go the same way.
    env.until_stage(WatchStage::Watching).await;
    env.core
        .set_flags(&FlagChange {
            ids: vec![first],
            read: Some(false),
            flagged: Some(true),
        })
        .unwrap();
    until_flag(&mut other, uid, "Flagged", true).await;
    until_flag(&mut other, uid, "Seen", false).await;

    // Several marks made together are sent together.
    env.until_stage(WatchStage::Watching).await;
    let uid2 = env.uid(second, "INBOX").unwrap();
    for id in [first, second] {
        env.core
            .set_flags(&FlagChange {
                ids: vec![id],
                read: Some(true),
                flagged: None,
            })
            .unwrap();
    }
    until_flag(&mut other, uid, "Seen", true).await;
    until_flag(&mut other, uid2, "Seen", true).await;
    until("the queue is empty", || env.queued() == 0).await;

    // A check now sees its own marks on the server: nothing changed here.
    env.core.stop_watch().await;
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(r.flag_updates, 0);
    assert_eq!(env.ids(&format!("id:{first} is:read is:flagged")).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_another_program_does_shows_here() {
    let Some(env) = setup(60).await else {
        return;
    };
    env.core.sync_account(&env.account).await.unwrap();
    env.core.start_watch_with(quick());
    env.until_stage(WatchStage::Watching).await;
    let unread = env.waiting();
    let (read, moved, deleted) = (unread[0], unread[1], unread[2]);
    let mut other = env.other().await;

    // Read on the phone: read here.
    let after = env.now().await;
    store(
        &mut other,
        env.uid(read, "INBOX").unwrap(),
        "+FLAGS (\\Seen)",
    )
    .await;
    let news = env
        .news_until(after, "the read mark", |r| r.flag_updates > 0)
        .await;
    assert_eq!(news.iter().map(|r| r.flag_updates).sum::<u64>(), 1);
    assert_eq!(env.ids(&format!("id:{read} is:read")).len(), 1);

    // Moved to another folder there: found in that folder, never in the
    // trash on the way.
    env.until_stage(WatchStage::Watching).await;
    let after = env.now().await;
    other
        .uid_mv(env.uid(moved, "INBOX").unwrap().to_string(), "Archive")
        .await
        .unwrap();
    let news = env
        .news_until(after, "the move", |r| r.removed_locations > 0)
        .await;
    let report = news.iter().find(|r| r.removed_locations > 0).unwrap();
    assert_eq!((report.removed_locations, report.linked), (1, 1));
    assert_eq!((report.trashed, report.new_messages), (0, 0));
    assert!(report.folders > 1, "every folder was looked at");
    assert!(env.uid(moved, "INBOX").is_none());
    assert!(env.uid(moved, "Archive").is_some());
    assert_eq!(env.ids(&format!("id:{moved} in:trash")).len(), 0);

    // Deleted there: in the trash here, since it was only on the server.
    env.until_stage(WatchStage::Watching).await;
    let after = env.now().await;
    let uid = env.uid(deleted, "INBOX").unwrap();
    store(&mut other, uid, "+FLAGS (\\Deleted)").await;
    let _: Vec<_> = other
        .uid_expunge(uid.to_string())
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    let news = env
        .news_until(after, "the deletion", |r| r.trashed > 0)
        .await;
    assert_eq!(news.iter().map(|r| r.trashed).sum::<u64>(), 1);
    assert_eq!(env.ids(&format!("id:{deleted} in:trash")).len(), 1);
    env.core.stop_watch().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_connection_is_opened_again() {
    let Some(env) = setup(20).await else {
        return;
    };
    let proxy = FlakyProxy::start(env.dv.port).await.unwrap();
    env.save(proxy.port, true);
    env.core.sync_account(&env.account).await.unwrap();
    until("the check's connection is closed", || proxy.open() == 0).await;
    env.core.start_watch_with(quick());
    env.until_stage(WatchStage::Watching).await;
    assert_eq!(proxy.open(), 1, "one connection, held in IDLE");
    let connections = proxy.connections();
    let mut other = env.other().await;

    // The network goes, and mail comes before it is back.
    proxy.set_mode(ProxyMode::Refuse);
    proxy.cut_open();
    env.until_stage(WatchStage::Waiting).await;
    let state = env.core.watch_states().remove(0);
    assert!(state.error.is_some());
    let after = env.now().await;
    other.append("INBOX", None, None, fresh(1)).await.unwrap();
    // A read mark made meanwhile waits in the queue.
    let unread = env.waiting();
    let uid = env.uid(unread[0], "INBOX").unwrap();
    env.core
        .set_flags(&FlagChange {
            ids: vec![unread[0]],
            read: Some(true),
            flagged: None,
        })
        .unwrap();
    // And another program reads a message meanwhile, which only shows in
    // its flags.
    let read_there = unread[1];
    store(
        &mut other,
        env.uid(read_there, "INBOX").unwrap(),
        "+FLAGS (\\Seen)",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(env.queued(), 1);
    assert_eq!(env.ids("subject:\"Fresh 1\"").len(), 0);
    assert_eq!(env.ids(&format!("id:{read_there} is:read")).len(), 0);
    assert!(proxy.connections() > connections, "it tried again");

    // Back: both go through, without anybody asking.
    proxy.set_mode(ProxyMode::Pass);
    let news = env
        .news_until(after, "the mail that came meanwhile", |r| {
            r.new_messages == 1
        })
        .await;
    assert_eq!(news.iter().map(|r| r.new_mail.count).sum::<u64>(), 1);
    until_flag(&mut other, uid, "Seen", true).await;
    until("the queue is empty", || env.queued() == 0).await;
    env.until_stage(WatchStage::Watching).await;
    assert_eq!(env.ids(&format!("id:{read_there} is:read")).len(), 1);
    let news = env.news_for(after, Duration::ZERO).await;
    assert_eq!(news.iter().map(|r| r.flag_updates).sum::<u64>(), 1);

    // A connection cut while all is quiet is found too, when the next
    // message comes or before.
    let cuts = proxy.cuts();
    proxy.cut_open();
    until("the connection is cut", || proxy.cuts() > cuts).await;
    until("a new connection", || {
        proxy.open() == 1 && env.stage() == Some(WatchStage::Watching)
    })
    .await;
    let after = env.now().await;
    other.append("INBOX", None, None, fresh(2)).await.unwrap();
    env.news_until(after, "mail after the second cut", |r| r.new_messages == 1)
        .await;
    env.core.stop_watch().await;
    until("every connection is closed", || proxy.open() == 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_not_checked_automatically_only_sends_its_marks() {
    let Some(env) = setup(40).await else {
        return;
    };
    let proxy = FlakyProxy::start(env.dv.port).await.unwrap();
    env.save(proxy.port, false);
    env.core.sync_account(&env.account).await.unwrap();
    env.core.start_watch_with(quick());
    env.until_stage(WatchStage::Resting).await;
    until("no connection is held", || proxy.open() == 0).await;
    proxy.take_sent();

    // New mail is not fetched: nobody asked.
    let after = env.now().await;
    let mut other = env.other().await;
    other.append("INBOX", None, None, fresh(1)).await.unwrap();
    assert!(
        env.news_for(after, Duration::from_millis(700))
            .await
            .is_empty()
    );
    assert_eq!(proxy.open(), 0);
    assert!(proxy.take_sent().is_empty(), "the server was left alone");

    // A read mark is sent all the same, on a connection opened for it.
    let unread = env.waiting();
    let uid = env.uid(unread[0], "INBOX").unwrap();
    env.core
        .set_flags(&FlagChange {
            ids: vec![unread[0]],
            read: Some(true),
            flagged: None,
        })
        .unwrap();
    until_flag(&mut other, uid, "Seen", true).await;
    until("the queue is empty", || env.queued() == 0).await;
    env.until_stage(WatchStage::Resting).await;
    until("the connection is closed again", || proxy.open() == 0).await;
    let sent = proxy.take_sent();
    assert!(sent.iter().any(|l| l.contains("STORE")), "{sent:?}");
    assert!(!sent.iter().any(|l| l.contains("IDLE")), "{sent:?}");
    assert_eq!(env.ids("subject:\"Fresh 1\"").len(), 0);

    // A move waits for the next check of such an account.
    let report = env
        .core
        .move_on_server(
            &format!("id:{}", unread[1]),
            &Scope::default(),
            &env.account,
            "Archive",
            false,
        )
        .unwrap();
    assert_eq!(report.server_copies, 1);
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(env.queued(), 1);
    assert_eq!(proxy.open(), 0);

    // Checked automatically from now on: the move is carried out with a
    // check of the whole account, which also brings the new mail, and the
    // Inbox is watched.
    let after = env.now().await;
    env.save(proxy.port, true);
    let news = env
        .news_until(after, "the check after the move", |r| r.ops_done == 1)
        .await;
    let report = news.iter().find(|r| r.ops_done == 1).unwrap();
    assert_eq!(report.new_messages, 1);
    assert!(report.folders > 1);
    assert!(env.uid(unread[1], "Archive").is_some());
    assert!(env.uid(unread[1], "INBOX").is_none());
    assert_eq!(env.ids(&format!("id:{} in:trash", unread[1])).len(), 0);
    env.until_stage(WatchStage::Watching).await;
    assert_eq!(proxy.open(), 1);
    let checked: Option<i64> = env
        .core
        .db()
        .conn()
        .query_row("SELECT last_check FROM accounts", [], |r| r.get(0))
        .unwrap();
    assert!(checked.is_some());

    // A move made now is carried out at once.
    let after = env.now().await;
    env.core
        .move_on_server(
            &format!("id:{}", unread[2]),
            &Scope::default(),
            &env.account,
            "Archive",
            false,
        )
        .unwrap();
    env.news_until(after, "the second move", |r| r.ops_done == 1)
        .await;
    assert!(env.uid(unread[2], "Archive").is_some());
    env.core.stop_watch().await;
    until("every connection is closed", || proxy.open() == 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_idle_is_not_watched_but_gets_the_marks() {
    let Some(env) = setup(20).await else {
        return;
    };
    let proxy = FlakyProxy::start(env.dv.port).await.unwrap();
    proxy.hide_idle(true);
    env.save(proxy.port, true);
    env.core.sync_account(&env.account).await.unwrap();
    env.core.start_watch_with(quick());
    // It connects once to see what the server can do, and then rests.
    until("the watcher has asked the server", || {
        proxy.connections() >= 2
    })
    .await;
    env.until_stage(WatchStage::Resting).await;
    until("no connection is held", || proxy.open() == 0).await;
    let connections = proxy.connections();
    assert!(!proxy.take_sent().iter().any(|l| l.contains("IDLE")));

    let unread = env.waiting();
    let uid = env.uid(unread[0], "INBOX").unwrap();
    env.core
        .set_flags(&FlagChange {
            ids: vec![unread[0]],
            read: Some(true),
            flagged: None,
        })
        .unwrap();
    let mut other = env.other().await;
    until_flag(&mut other, uid, "Seen", true).await;
    until("the queue is empty", || env.queued() == 0).await;
    env.until_stage(WatchStage::Resting).await;
    until("the connection is closed again", || proxy.open() == 0).await;
    // It does not ask again what the server can do, over and over.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(proxy.connections(), connections + 1);
    assert!(!proxy.take_sent().iter().any(|l| l.contains("IDLE")));
    env.core.stop_watch().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn accounts_come_and_go() {
    let user = User::new("tester", PASSWORD);
    let Some(dv) = Dovecot::start_or_skip(std::slice::from_ref(&user)) else {
        return;
    };
    let proxy = FlakyProxy::start(dv.port).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(
        Core::open_with_secrets(dir.path().join("data"), Arc::new(MemorySecrets::default()))
            .unwrap(),
    );
    // No accounts: nothing to watch.
    core.start_watch_with(WatchTimings {
        retry_max: Duration::from_secs(60),
        ..quick()
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(core.watch_states().is_empty());

    // A new account is not watched before its first check: its folders
    // are not known.
    let account = core.save_account(&input(proxy.port)).unwrap().id;
    let stage = |core: &Core| core.watch_states().first().map(|s| s.stage);
    until("the new account has a watcher", || {
        stage(&core) == Some(WatchStage::Resting)
    })
    .await;
    assert_eq!(proxy.connections(), 0);
    core.sync_account(&account).await.unwrap();
    until("the account is watched", || {
        stage(&core) == Some(WatchStage::Watching)
    })
    .await;
    assert_eq!(proxy.open(), 1);

    // Mail for it arrives.
    let after = core.watch_news(None, Duration::ZERO).await.seq;
    let mut other = login(&dv.host, dv.port, &user.name, &user.password)
        .await
        .unwrap();
    other.append("INBOX", None, None, fresh(1)).await.unwrap();
    let news = core.watch_news(Some(after), SOON).await;
    assert_eq!(news.reports[0].new_messages, 1);

    // A wrong password: the watcher waits, and does not knock on the
    // server's door again and again.
    let mut wrong = input(proxy.port);
    wrong.id = Some(account.clone());
    wrong.password = Some("not-the-password".into());
    core.save_account(&wrong).unwrap();
    until("the watcher waits", || {
        stage(&core) == Some(WatchStage::Waiting)
    })
    .await;
    let tries = proxy.connections();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(proxy.connections(), tries);
    // Put right: watched again at once.
    let mut right = input(proxy.port);
    right.id = Some(account.clone());
    core.save_account(&right).unwrap();
    until("the account is watched again", || {
        stage(&core) == Some(WatchStage::Watching)
    })
    .await;

    // Removed: its watcher goes, and its connection with it.
    core.delete_account(&account, false).unwrap();
    until("the watcher is gone", || core.watch_states().is_empty()).await;
    until("its connection is closed", || proxy.open() == 0).await;
    core.stop_watch().await;
}
