// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! M1 IMAP sync and locations, against the test Dovecot: two-way sync, move
//! to device and back, offline queue replay, interrupted-transfer recovery,
//! TLS with a pinned certificate.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use futures_util::TryStreamExt;
use lalia_core::accounts::{AccountInput, Security, ServerSettings};
use lalia_core::boxes::MailBoxInput;
use lalia_core::bulk::{BulkAction, BulkRequest};
use lalia_core::mail::canonicalize;
use lalia_core::query::parse;
use lalia_core::rules::RuleInput;
use lalia_core::scope::Scope;
use lalia_core::secrets::{MemorySecrets, SecretStore};
use lalia_core::store::hash_bytes;
use lalia_core::sync::{Faults, OpState};
use lalia_core::{Core, ErrorKind};
use lalia_testkit::dovecot::{Dovecot, TestCert, User};
use lalia_testkit::fixtures::{Config, Fixture, generate};
use lalia_testkit::imap_fill::{Session, fill, login};
use lalia_testkit::proxy::{FlakyProxy, ProxyMode};

const PASSWORD: &str = "sync-test-password";

struct Env {
    dv: Dovecot,
    user: User,
    core: Arc<Core>,
    secrets: Arc<MemorySecrets>,
    account: String,
    _dir: tempfile::TempDir,
}

fn fixture(count: usize, seed: u64) -> Fixture {
    generate(&Config {
        count,
        seed,
        large_every: 0,
    })
}

fn input(port: u16, security: Security) -> AccountInput {
    AccountInput {
        name: "Test".into(),
        email: "tester@example.org".into(),
        imap: Some(ServerSettings {
            host: "127.0.0.1".into(),
            port,
            security,
        }),
        username: "tester".into(),
        password: Some(PASSWORD.into()),
        ..Default::default()
    }
}

/// Dovecot filled with `fx`, and a Lalia data directory with an account
/// pointing at `port` (the server itself, or a proxy in front of it).
async fn setup(fx: &Fixture, tls: Option<&TestCert>) -> Option<Env> {
    let user = User::new("tester", PASSWORD);
    let dv = Dovecot::start_or_skip_with(std::slice::from_ref(&user), tls)?;
    let mut s = login(&dv.host, dv.port, &user.name, &user.password)
        .await
        .unwrap();
    fill(&mut s, fx).await.unwrap();
    s.logout().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let core = Arc::new(Core::open_with_secrets(dir.path().join("data"), secrets.clone()).unwrap());
    let account = core
        .save_account(&input(dv.port, Security::None))
        .unwrap()
        .id;
    Some(Env {
        dv,
        user,
        core,
        secrets,
        account,
        _dir: dir,
    })
}

impl Env {
    async fn session(&self) -> Session {
        login(
            &self.dv.host,
            self.dv.port,
            &self.user.name,
            &self.user.password,
        )
        .await
        .unwrap()
    }

    /// Point the account at another port (a proxy).
    fn use_port(&self, port: u16) {
        let mut i = input(port, Security::None);
        i.id = Some(self.account.clone());
        i.password = None;
        self.core.save_account(&i).unwrap();
    }

    fn ids(&self, q: &str) -> Vec<i64> {
        self.core.matching_ids(&parse(q).unwrap()).unwrap()
    }

    fn count(&self, sql: &str) -> i64 {
        self.core
            .db()
            .conn()
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }
}

/// Every message on the server: folder → canonical hashes with flags.
async fn server_state(s: &mut Session) -> BTreeMap<String, Vec<(String, String)>> {
    let names: Vec<async_imap::types::Name> = s
        .list(Some(""), Some("*"))
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    let mut out = BTreeMap::new();
    for n in names {
        use async_imap::types::NameAttribute as A;
        if n.attributes().iter().any(|a| {
            matches!(a, A::NoSelect)
                || matches!(a, A::Extension(e) if e.eq_ignore_ascii_case("\\NonExistent"))
        }) {
            continue;
        }
        let name = n.name().to_string();
        let mb = s.select(&name).await.unwrap();
        let mut v = Vec::new();
        if mb.exists > 0 {
            let fetched: Vec<async_imap::types::Fetch> = s
                .uid_fetch("1:*", "(FLAGS BODY.PEEK[])")
                .await
                .unwrap()
                .try_collect()
                .await
                .unwrap();
            for f in &fetched {
                let mut flags: Vec<String> = f
                    .flags()
                    .filter_map(|x| match x {
                        async_imap::types::Flag::Seen => Some("\\Seen".to_string()),
                        async_imap::types::Flag::Flagged => Some("\\Flagged".to_string()),
                        _ => None,
                    })
                    .collect();
                flags.sort();
                v.push((
                    hash_bytes(&canonicalize(f.body().unwrap())),
                    flags.join(" "),
                ));
            }
        }
        v.sort();
        out.insert(lalia_core::mail::mutf7::decode(&name).unwrap_or(name), v);
    }
    out
}

fn hashes_in(state: &BTreeMap<String, Vec<(String, String)>>, folder: &str) -> Vec<String> {
    state
        .get(folder)
        .map(|v| v.iter().map(|x| x.0.clone()).collect())
        .unwrap_or_default()
}

/// The local index agrees with the server: every server copy is a
/// location of the message with its hash, and nothing else is.
fn assert_matches_server(env: &Env, state: &BTreeMap<String, Vec<(String, String)>>) {
    let conn = env.core.db().conn();
    let mut local: Vec<(String, String)> = conn
        .prepare(
            "SELECT f.path, m.hash FROM locations l JOIN folders f ON f.id = l.folder_id
             JOIN messages m ON m.id = l.message_id",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    local.sort();
    let mut remote: Vec<(String, String)> = state
        .iter()
        .flat_map(|(f, v)| v.iter().map(move |(h, _)| (f.clone(), h.clone())))
        .collect();
    remote.sort();
    assert_eq!(local, remote);
}

#[tokio::test(flavor = "multi_thread")]
async fn first_sync_then_nothing_new() {
    let fx = fixture(300, 21);
    let Some(env) = setup(&fx, None).await else {
        return;
    };
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert!(r.folder_errors.is_empty(), "{:?}", r.folder_errors);
    assert_eq!((r.new_messages + r.linked) as usize, fx.messages.len());
    let distinct: HashSet<String> = fx
        .messages
        .iter()
        .map(|m| hash_bytes(&canonicalize(&m.raw)))
        .collect();
    assert_eq!(r.new_messages as usize, distinct.len());
    let mut s = env.session().await;
    let state = server_state(&mut s).await;
    assert_matches_server(&env, &state);

    // Folder names come back decoded, with special-use roles.
    let folders = env.core.list_folders(&env.account).unwrap();
    for f in &fx.manifest.folders {
        assert!(folders.iter().any(|x| &x.path == f), "folder {f}");
    }
    assert_eq!(
        folders
            .iter()
            .find(|f| f.path == "INBOX")
            .unwrap()
            .role
            .as_deref(),
        Some("inbox")
    );
    assert!(folders.iter().any(|f| f.role.as_deref() == Some("trash")));

    // Cached, not kept: the server copy is the real one.
    assert_eq!(env.count("SELECT count(*) FROM messages WHERE kept = 1"), 0);
    assert_eq!(env.ids("location:server-only").len(), distinct.len());
    assert!(!env.ids("folder:INBOX").is_empty());

    // Seen flags arrive: a message is read if its server copy is.
    let unread_on_server: HashSet<&String> = state
        .values()
        .flatten()
        .filter(|(_, f)| !f.contains("\\Seen"))
        .map(|(h, _)| h)
        .collect();
    let unread_local: i64 = env.count("SELECT count(*) FROM messages WHERE is_read = 0");
    assert!(unread_local > 0);
    assert!(unread_local as usize <= unread_on_server.len());

    let r2 = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(
        (
            r2.new_messages,
            r2.linked,
            r2.removed_locations,
            r2.flag_updates,
            r2.trashed
        ),
        (0, 0, 0, 0, 0)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn two_way_flags_and_changes_by_other_clients() {
    let fx = fixture(200, 22);
    let Some(env) = setup(&fx, None).await else {
        return;
    };
    env.core.sync_account(&env.account).await.unwrap();

    // Local change goes to the server.
    let unread = env.ids("folder:INBOX -is:read");
    assert!(unread.len() >= 3);
    let pick: Vec<i64> = unread[..3].to_vec();
    let q = pick
        .iter()
        .map(|i| format!("id:{i}"))
        .collect::<Vec<_>>()
        .join(" OR ");
    env.core
        .bulk(&BulkRequest {
            action: BulkAction::MarkRead,
            query: q.clone(),
            scope: Scope::default(),
            dry_run: false,
        })
        .unwrap();
    assert_eq!(env.core.list_pending_ops(None).unwrap().len(), 1);
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(r.ops_done, 1);
    assert!(env.core.list_pending_ops(None).unwrap().is_empty());
    let mut s = env.session().await;
    let state = server_state(&mut s).await;
    let hashes: Vec<String> = pick
        .iter()
        .map(|id| {
            env.core
                .db()
                .conn()
                .query_row("SELECT hash FROM messages WHERE id = ?1", [id], |r| {
                    r.get(0)
                })
                .unwrap()
        })
        .collect();
    for h in &hashes {
        let copy = state["INBOX"].iter().find(|(x, _)| x == h).unwrap();
        assert!(copy.1.contains("\\Seen"), "flag reached the server");
    }
    // The local state was not overwritten by the sync.
    assert_eq!(env.ids(&format!("({q}) is:read")).len(), 3);

    // Another client clears \Seen on one and flags it: the server wins.
    s.select("INBOX").await.unwrap();
    let uid_of = |h: &str| -> i64 {
        env.core
            .db()
            .conn()
            .query_row(
                "SELECT l.uid FROM locations l JOIN folders f ON f.id = l.folder_id
                 JOIN messages m ON m.id = l.message_id WHERE f.path = 'INBOX' AND m.hash = ?1",
                [h],
                |r| r.get(0),
            )
            .unwrap()
    };
    let uid = uid_of(&hashes[0]);
    let _: Vec<_> = s
        .uid_store(uid.to_string(), "-FLAGS (\\Seen)")
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    let _: Vec<_> = s
        .uid_store(uid.to_string(), "+FLAGS (\\Flagged)")
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert!(r.flag_updates >= 1);
    assert_eq!(env.ids(&format!("id:{} is:read", pick[0])).len(), 0);
    assert_eq!(env.ids(&format!("id:{} is:flagged", pick[0])).len(), 1);

    // Another client moves one message to Archive: it follows, no trash.
    let uid = uid_of(&hashes[1]);
    s.uid_mv(uid.to_string(), "Archive").await.unwrap();
    // Another client deletes one: it goes to Lalia's trash.
    let uid = uid_of(&hashes[2]);
    let _: Vec<_> = s
        .uid_store(uid.to_string(), "+FLAGS (\\Deleted)")
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    let _: Vec<_> = s
        .uid_expunge(uid.to_string())
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(r.removed_locations, 2);
    assert_eq!(r.linked, 1, "the moved message is linked again");
    let in_archive = env.ids(&format!("id:{} folder:Archive", pick[1]));
    assert_eq!(in_archive.len(), 1);
    let trashed: Option<String> = env
        .core
        .db()
        .conn()
        .query_row(
            "SELECT trashed_reason FROM messages WHERE id = ?1 AND trashed_at IS NOT NULL",
            [pick[2]],
            |r| r.get(0),
        )
        .unwrap();
    // Unless an identical copy is in another folder, it is in the trash.
    let elsewhere = env.count(&format!(
        "SELECT count(*) FROM locations WHERE message_id = {}",
        pick[2]
    ));
    if elsewhere == 0 {
        assert_eq!(trashed.as_deref(), Some("server"));
        assert_eq!(env.ids(&format!("in:trash id:{}", pick[2])).len(), 1);
    }
    let state = server_state(&mut s).await;
    assert_matches_server(&env, &state);
}

#[tokio::test(flavor = "multi_thread")]
async fn move_to_device_and_back() {
    let fx = fixture(150, 23);
    let Some(env) = setup(&fx, None).await else {
        return;
    };
    env.core.sync_account(&env.account).await.unwrap();
    let total = env.count("SELECT count(*) FROM messages");
    let folder = fx
        .manifest
        .folders
        .iter()
        .find(|f| {
            f.as_str() != "INBOX" && fx.messages.iter().filter(|m| &m.folder == *f).count() >= 3
        })
        .unwrap()
        .clone();
    let q = format!("folder:\"{folder}\"");
    let ids = env.ids(&q);
    assert!(!ids.is_empty());

    // Dry run: counts only.
    let dry = env
        .core
        .move_to_device(&q, &Scope::default(), true)
        .unwrap();
    assert!(dry.dry_run);
    assert_eq!(dry.messages as usize, ids.len());
    assert!(dry.bytes > 0);
    assert!(env.core.list_pending_ops(None).unwrap().is_empty());
    assert_eq!(env.count("SELECT count(*) FROM messages WHERE kept = 1"), 0);

    let done = env
        .core
        .move_to_device(&q, &Scope::default(), false)
        .unwrap();
    assert_eq!(done.messages, dry.messages);
    assert_eq!(done.server_copies, dry.server_copies);
    assert_eq!(
        env.count("SELECT count(*) FROM messages WHERE kept = 1") as usize,
        ids.len()
    );
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(r.ops_done, 1);
    assert_eq!(r.trashed, 0);
    let mut s = env.session().await;
    let state = server_state(&mut s).await;
    let moved_hashes: HashSet<String> = ids
        .iter()
        .map(|id| {
            env.core
                .db()
                .conn()
                .query_row("SELECT hash FROM messages WHERE id = ?1", [id], |r| {
                    r.get(0)
                })
                .unwrap()
        })
        .collect();
    for (f, v) in &state {
        for (h, _) in v {
            assert!(!moved_hashes.contains(h), "still on the server in {f}");
        }
    }
    assert_matches_server(&env, &state);
    assert_eq!(env.ids("location:device-only").len(), ids.len());
    // Every kept copy verifies.
    for h in &moved_hashes {
        env.core.store().verify(h).unwrap();
    }

    // And back, to INBOX.
    let back_q = "location:device-only";
    let dry = env
        .core
        .move_to_server(back_q, &Scope::default(), &env.account, "INBOX", true)
        .unwrap();
    assert_eq!(dry.server_copies as usize, ids.len());
    env.core
        .move_to_server(back_q, &Scope::default(), &env.account, "INBOX", false)
        .unwrap();
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(r.ops_done as usize, ids.len());
    assert_eq!(r.new_messages, 0, "uploaded copies are linked, not new");
    let state = server_state(&mut s).await;
    let inbox: HashSet<String> = hashes_in(&state, "INBOX").into_iter().collect();
    for h in &moved_hashes {
        assert!(inbox.contains(h), "uploaded to INBOX");
    }
    assert_matches_server(&env, &state);
    assert_eq!(env.count("SELECT count(*) FROM messages WHERE kept = 1"), 0);
    assert_eq!(env.count("SELECT count(*) FROM messages"), total);
    assert!(env.ids("location:device-only").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_changes_are_replayed() {
    let fx = fixture(120, 24);
    let Some(env) = setup(&fx, None).await else {
        return;
    };
    let proxy = FlakyProxy::start(env.dv.port).await.unwrap();
    env.use_port(proxy.port);
    env.core.sync_account(&env.account).await.unwrap();
    let mut s = env.session().await;
    let before = server_state(&mut s).await;

    proxy.set_mode(ProxyMode::Refuse);
    let unread = env.ids("-is:read");
    let one = unread[0];
    env.core
        .bulk(&BulkRequest {
            action: BulkAction::MarkRead,
            query: format!("id:{one}"),
            scope: Scope::default(),
            dry_run: false,
        })
        .unwrap();
    let other = env.ids(&format!("location:server -id:{one}"))[0];
    env.core
        .move_to_device(&format!("id:{other}"), &Scope::default(), false)
        .unwrap();
    for _ in 0..2 {
        let e = env.core.sync_account(&env.account).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Network);
    }
    let ops = env.core.list_pending_ops(Some(&env.account)).unwrap();
    assert_eq!(ops.len(), 2);
    assert!(ops.iter().all(|o| o.state == OpState::Queued));
    // Nothing reached the server.
    assert_eq!(server_state(&mut s).await, before);

    // Ops survive a restart of the program.
    let data = env.core.data_dir().to_path_buf();
    let secrets: Arc<dyn SecretStore> = env.secrets.clone();
    let core2 = Core::open_with_secrets(&data, secrets).unwrap();
    assert_eq!(core2.list_pending_ops(None).unwrap().len(), 2);
    drop(core2);

    proxy.set_mode(ProxyMode::Pass);
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(r.ops_done, 2);
    assert!(env.core.list_pending_ops(None).unwrap().is_empty());
    let after = server_state(&mut s).await;
    assert_ne!(after, before);
    assert_matches_server(&env, &after);
    let hash = |id: i64| -> String {
        env.core
            .db()
            .conn()
            .query_row("SELECT hash FROM messages WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
    };
    let (h1, h2) = (hash(one), hash(other));
    assert!(
        after
            .values()
            .flatten()
            .filter(|(h, _)| *h == h1)
            .all(|(_, f)| f.contains("\\Seen"))
    );
    assert!(!after.values().flatten().any(|(h, _)| *h == h2));
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_download_continues() {
    let fx = fixture(400, 25);
    let total_bytes: usize = fx.messages.iter().map(|m| m.raw.len()).sum();
    let Some(env) = setup(&fx, None).await else {
        return;
    };
    let proxy = FlakyProxy::start(env.dv.port).await.unwrap();
    env.use_port(proxy.port);
    proxy.set_mode(ProxyMode::CutAfter(total_bytes as u64 / 3));

    let mut attempts = 0;
    let mut after_first = None;
    loop {
        attempts += 1;
        assert!(attempts <= 20, "sync never finished");
        match env.core.sync_account(&env.account).await {
            Ok(_) => break,
            Err(e) => {
                assert_eq!(e.kind, ErrorKind::Network, "{e}");
                if after_first.is_none() {
                    after_first = Some(env.count("SELECT count(*) FROM locations"));
                }
            }
        }
    }
    assert!(attempts >= 2, "the proxy cut the transfer");
    assert!(proxy.cuts() >= 1);
    let first = after_first.unwrap();
    assert!(
        first > 0 && (first as usize) < fx.messages.len(),
        "progress was kept: {first}"
    );

    // The result equals an uninterrupted sync.
    let mut s = env.session().await;
    let state = server_state(&mut s).await;
    assert_matches_server(&env, &state);
    let distinct: HashSet<String> = fx
        .messages
        .iter()
        .map(|m| hash_bytes(&canonicalize(&m.raw)))
        .collect();
    assert_eq!(
        env.count("SELECT count(*) FROM messages") as usize,
        distinct.len()
    );
    for h in &distinct {
        env.core.store().verify(h).unwrap();
    }
    assert_eq!(
        env.count("SELECT count(*) FROM messages_fts") as usize,
        distinct.len()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_upload_is_not_sent_twice() {
    let fx = fixture(60, 26);
    let Some(env) = setup(&fx, None).await else {
        return;
    };
    env.core.sync_account(&env.account).await.unwrap();
    let id = env.ids("folder:INBOX")[0];
    env.core
        .move_to_device(&format!("id:{id}"), &Scope::default(), false)
        .unwrap();
    env.core.sync_account(&env.account).await.unwrap();
    let hash: String = env
        .core
        .db()
        .conn()
        .query_row("SELECT hash FROM messages WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .unwrap();

    env.core
        .move_to_server(
            &format!("id:{id}"),
            &Scope::default(),
            &env.account,
            "Archive",
            false,
        )
        .unwrap();
    env.core.set_faults(Faults {
        fail_after_append: true,
    });
    let e = env.core.sync_account(&env.account).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Network);
    let ops = env.core.list_pending_ops(None).unwrap();
    assert_eq!(ops.len(), 1);
    // The local copy is still kept until the server copy is confirmed.
    assert_eq!(
        env.count(&format!("SELECT kept FROM messages WHERE id = {id}")),
        1
    );

    env.core.set_faults(Faults::default());
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(r.ops_done, 1);
    let mut s = env.session().await;
    let state = server_state(&mut s).await;
    let copies = hashes_in(&state, "Archive")
        .iter()
        .filter(|h| **h == hash)
        .count();
    assert_eq!(copies, 1, "uploaded exactly once");
    assert_matches_server(&env, &state);
    assert_eq!(
        env.count(&format!("SELECT kept FROM messages WHERE id = {id}")),
        0
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn deletion_needs_a_verified_local_copy() {
    let fx = fixture(40, 27);
    let Some(env) = setup(&fx, None).await else {
        return;
    };
    env.core.sync_account(&env.account).await.unwrap();
    let id = env.ids("folder:INBOX")[0];
    let report = env
        .core
        .delete_from_server(&format!("id:{id}"), &Scope::default(), false)
        .unwrap();
    assert_eq!(report.messages, 1);
    // The local copy went to the trash and can be restored.
    assert_eq!(env.ids(&format!("in:trash id:{id}")).len(), 1);
    // Corrupt the stored copy before the deletion runs.
    let hash: String = env
        .core
        .db()
        .conn()
        .query_row("SELECT hash FROM messages WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .unwrap();
    let path = env.core.store().path_for(&hash).unwrap();
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(&path, perms).unwrap();
    std::fs::write(&path, b"damaged").unwrap();
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(r.ops_failed, 1);
    let ops = env.core.list_pending_ops(None).unwrap();
    assert_eq!(ops[0].state, OpState::Failed);
    let mut s = env.session().await;
    let state = server_state(&mut s).await;
    assert!(
        hashes_in(&state, "INBOX").contains(&hash),
        "server copy kept"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn tls_with_pinned_certificate_and_starttls() {
    let cert = TestCert::generate().unwrap();
    let fx = fixture(10, 28);
    let Some(env) = setup(&fx, Some(&cert)).await else {
        return;
    };
    let tls_port = env.dv.tls_port.unwrap();
    let fp = lalia_core::imap::tls::fingerprint(&cert.der);
    let save = |port: u16, security: Security, pin: Option<String>| {
        let mut i = input(port, security);
        i.id = Some(env.account.clone());
        i.tls_pin = pin;
        env.core.save_account(&i).unwrap();
    };

    // Self-signed and not pinned: refused, with the fingerprint to pin.
    save(tls_port, Security::Tls, None);
    let e = env.core.test_account(&env.account).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Tls, "{e}");
    assert!(e.message.contains(&fp), "{e}");

    // Pinned: accepted, on TLS and on STARTTLS.
    save(tls_port, Security::Tls, Some(fp.clone()));
    assert!(env.core.test_account(&env.account).await.unwrap() > 0);
    save(env.dv.port, Security::Starttls, Some(fp.to_uppercase()));
    assert!(env.core.test_account(&env.account).await.unwrap() > 0);
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(r.new_messages as usize, fx.messages.len());

    // A wrong pin is refused.
    save(tls_port, Security::Tls, Some("00".repeat(32)));
    let e = env.core.test_account(&env.account).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Tls);
}

#[tokio::test(flavor = "multi_thread")]
async fn accounts_keep_passwords_out_of_the_database() {
    let fx = fixture(30, 29);
    let Some(env) = setup(&fx, None).await else {
        return;
    };
    let a = env.core.get_account(&env.account).unwrap();
    assert!(a.has_password);
    env.core.sync_account(&env.account).await.unwrap();
    // Not in the database file or its WAL.
    for f in ["lalia.db", "lalia.db-wal"] {
        let p = env.core.data_dir().join(f);
        if let Ok(bytes) = std::fs::read(&p) {
            assert!(
                !bytes
                    .windows(PASSWORD.len())
                    .any(|w| w == PASSWORD.as_bytes()),
                "password found in {f}"
            );
        }
    }
    // A wrong password is an auth error.
    env.secrets
        .set(&lalia_core::secrets::password_key(&env.account), "wrong")
        .unwrap();
    let e = env.core.test_account(&env.account).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Auth);

    // Unencrypted is refused for other hosts.
    let mut i = input(143, Security::None);
    i.imap.as_mut().unwrap().host = "mail.example.org".into();
    assert!(env.core.save_account(&i).is_err());

    // Removing the account: cached mail goes to the trash, nothing else.
    let total = env.count("SELECT count(*) FROM messages");
    let dry = env.core.delete_account(&env.account, true).unwrap();
    assert_eq!(dry.to_trash as i64, total);
    assert_eq!(env.count("SELECT count(*) FROM accounts"), 1);
    env.core.delete_account(&env.account, false).unwrap();
    assert_eq!(env.count("SELECT count(*) FROM accounts"), 0);
    assert_eq!(env.ids("in:trash").len() as i64, total);
    assert!(
        env.secrets
            .get(&lalia_core::secrets::password_key(&env.account))
            .unwrap()
            .is_none()
    );
    // The server was not touched.
    let mut s = env.session().await;
    let n: usize = server_state(&mut s).await.values().map(Vec::len).sum();
    assert_eq!(n, fx.messages.len());
}

/// A small message for the tests of new mail.
fn mail(from: &str, subject: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: tester@example.org\r\nSubject: {subject}\r\n\
         Date: Sat, 05 Dec 2026 10:00:00 +0000\r\n\
         Message-ID: <{}@new.example>\r\n\r\nHello.\r\n",
        subject.replace(' ', "-")
    )
    .into_bytes()
}

#[tokio::test(flavor = "multi_thread")]
async fn new_mail_is_announced_once_and_only_when_wanted() {
    let fx = fixture(60, 30);
    let Some(env) = setup(&fx, None).await else {
        return;
    };
    // The first sync brings in old mail: nothing to announce.
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert!(r.new_messages > 0);
    assert_eq!(r.new_mail, Default::default());

    // A box that keeps quiet about a newsletter, and one that does not.
    let mut news = MailBoxInput {
        id: None,
        name: "News".into(),
        color: None,
        stay_until_read: false,
        notify: false,
    };
    news.id = Some(env.core.save_box(&news).unwrap().id);
    env.core
        .save_box(&MailBoxInput {
            id: None,
            name: "Friends".into(),
            notify: true,
            ..news.clone()
        })
        .unwrap();
    for (query, target) in [
        ("from:news@shop.example", "News"),
        ("from:anna", "Friends"),
        ("from:prize@spam.example", "Junk"),
    ] {
        env.core
            .save_rule(&RuleInput {
                id: None,
                query: query.into(),
                box_id: Some(target.into()),
                tags: vec![],
                enabled: true,
            })
            .unwrap();
    }

    let mut s = env.session().await;
    let anna = mail("Anna Berg <anna@friends.example>", "Lunch on Friday");
    for (folder, flags, raw) in [
        ("INBOX", None, anna.clone()),
        ("INBOX", None, mail("bo@friends.example", "No name here")),
        // Not announced: read elsewhere, the user's own, in a quiet box,
        // put in Junk by a filter, and mail in the folders for sent mail,
        // trash and junk.
        ("INBOX", Some("(\\Seen)"), mail("c@friends.example", "Seen")),
        ("INBOX", None, mail("Tester <tester@example.org>", "My own")),
        ("INBOX", None, mail("News <news@shop.example>", "Offers")),
        ("INBOX", None, mail("prize@spam.example", "You won")),
        ("Sent", None, mail("d@friends.example", "In sent")),
        ("Trash", None, mail("e@friends.example", "In trash")),
        ("Junk", None, mail("f@friends.example", "In junk")),
    ] {
        s.append(folder, flags, None, &raw).await.unwrap();
    }
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(r.new_messages, 9);
    assert_eq!(r.new_mail.count, 2, "{:?}", r.new_mail);
    let mut told: Vec<(&str, &str)> = r
        .new_mail
        .messages
        .iter()
        .map(|m| (m.from.as_str(), m.subject.as_str()))
        .collect();
    told.sort_unstable();
    assert_eq!(
        told,
        [
            ("Anna Berg", "Lunch on Friday"),
            ("bo@friends.example", "No name here")
        ]
    );
    assert_eq!(env.ids("box:news").len(), 1);
    assert_eq!(env.ids("box:friends").len(), 1);
    assert_eq!(env.ids("box:junk -role:junk").len(), 1);
    assert_eq!(env.ids("box:junk role:junk").len(), 1);
    // Told once: the next sync has nothing new.
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(r.new_mail, Default::default());

    // With the box's announcement on, its mail is announced.
    news.notify = true;
    env.core.save_box(&news).unwrap();
    s.append(
        "INBOX",
        None,
        None,
        &mail("news@shop.example", "More offers"),
    )
    .await
    .unwrap();
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(r.new_mail.count, 1);
    assert_eq!(r.new_mail.messages[0].subject, "More offers");

    // Many at once: all counted, the newest few described.
    for i in 0..7 {
        s.append(
            "INBOX",
            None,
            None,
            &mail("g@friends.example", &format!("Many {i}")),
        )
        .await
        .unwrap();
    }
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(r.new_mail.count, 7);
    assert_eq!(r.new_mail.messages.len(), lalia_core::sync::NEW_MAIL_SHOWN);

    // An account that does not want new mail announced.
    let mut i = input(env.dv.port, Security::None);
    i.id = Some(env.account.clone());
    i.password = None;
    i.notify_new_mail = false;
    assert!(!env.core.save_account(&i).unwrap().notify_new_mail);
    s.append(
        "INBOX",
        None,
        None,
        &mail("h@friends.example", "Quiet account"),
    )
    .await
    .unwrap();
    let r = env.core.sync_account(&env.account).await.unwrap();
    assert_eq!(r.new_messages, 1);
    assert_eq!(r.new_mail, Default::default());
    s.logout().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn automatic_checks_come_when_due() {
    let fx = fixture(20, 31);
    let Some(env) = setup(&fx, None).await else {
        return;
    };
    let now = lalia_core::time::now();
    // The defaults: checked automatically, every ten minutes, announced.
    let a = env.core.get_account(&env.account).unwrap();
    assert!(a.check_automatically && a.notify_new_mail);
    assert_eq!((a.check_interval_minutes, a.last_check), (10, None));
    // Never checked: due.
    assert_eq!(
        env.core.accounts_due(now, false).unwrap(),
        std::slice::from_ref(&env.account)
    );

    let out = env.core.sync_due(false).await.unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0, env.account);
    assert!(out[0].1.as_ref().unwrap().new_messages > 0);
    let checked = env
        .core
        .get_account(&env.account)
        .unwrap()
        .last_check
        .unwrap();
    assert!(checked >= now);
    // Just checked: not due, so nothing is synced, except at start-up.
    assert!(env.core.sync_due(false).await.unwrap().is_empty());
    assert!(
        env.core
            .accounts_due(checked + 599, false)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        env.core.accounts_due(checked + 600, false).unwrap().len(),
        1
    );
    assert_eq!(env.core.accounts_due(checked, true).unwrap().len(), 1);
    assert_eq!(env.core.sync_due(true).await.unwrap().len(), 1);

    // Another interval; a check by hand counts as a check too.
    let save = |change: &dyn Fn(&mut AccountInput)| {
        let mut i = input(env.dv.port, Security::None);
        i.id = Some(env.account.clone());
        i.password = None;
        change(&mut i);
        env.core.save_account(&i)
    };
    save(&|i| i.check_interval_minutes = 1).unwrap();
    env.core.sync_account(&env.account).await.unwrap();
    let checked = env
        .core
        .get_account(&env.account)
        .unwrap()
        .last_check
        .unwrap();
    assert!(
        env.core
            .accounts_due(checked + 59, false)
            .unwrap()
            .is_empty()
    );
    assert_eq!(env.core.accounts_due(checked + 60, false).unwrap().len(), 1);
    for bad in [0, 1441] {
        assert!(save(&|i| i.check_interval_minutes = bad).is_err());
    }

    // Not checked automatically: never due, not even at start-up. A check
    // by hand still works.
    save(&|i| i.check_automatically = false).unwrap();
    assert!(
        env.core
            .accounts_due(checked + 86_400, false)
            .unwrap()
            .is_empty()
    );
    assert!(env.core.accounts_due(checked, true).unwrap().is_empty());
    env.core.sync_account(&env.account).await.unwrap();

    // A server that cannot be reached counts as checked: it is asked
    // again at the next turn, not at once.
    save(&|i| i.check_automatically = true).unwrap();
    let dead = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    env.use_port(dead);
    let before = lalia_core::time::now();
    let out = env.core.sync_due(true).await.unwrap();
    assert_eq!(out[0].1.as_ref().unwrap_err().kind, ErrorKind::Network);
    let checked = env
        .core
        .get_account(&env.account)
        .unwrap()
        .last_check
        .unwrap();
    assert!(checked >= before);
    assert!(env.core.sync_due(false).await.unwrap().is_empty());

    // An account without a server is never due.
    env.core
        .save_account(&AccountInput {
            email: "local@example.org".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        env.core
            .accounts_due(checked + 86_400, false)
            .unwrap()
            .len(),
        1
    );
}
