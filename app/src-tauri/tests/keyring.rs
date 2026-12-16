// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The desktop keyring from inside the app's async runtime (Linux).
//!
//! The app checks mail in an async task, and the check fetches the
//! account's password from the keyring. So does the watcher of an account,
//! in a task that the core starts itself. The keyring library waits for D-Bus
//! on zbus's own runtime, and that works only while zbus is built with it:
//! when another crate of the app turned on zbus's `tokio` feature (the
//! notification library did, with its `z-with-tokio` feature), the keyring
//! never answered, and "Check mail" in the app never came back. The command
//! line, which is built without the notification library, worked all the
//! while, so this test has to live in the app's crate.
//!
//! It needs a Secret Service to talk to, and must not touch the keyring of
//! whoever runs the tests. `scripts/with-test-keyring.sh` starts a private
//! D-Bus session with an empty GNOME Keyring and sets `LALIA_TEST_KEYRING`;
//! without that variable the test does nothing:
//!
//!   scripts/with-test-keyring.sh cargo test --release -p lalia-app --test keyring

#![cfg(target_os = "linux")]

use std::sync::Arc;
use std::time::Duration;

use lalia_core::accounts::{AccountInput, Security, ServerSettings};
use lalia_core::secrets::OsKeyring;
use lalia_core::watch::WatchStage;
use lalia_core::{Core, ErrorKind};

#[test]
fn mail_check_reads_the_password_inside_the_async_runtime() {
    if std::env::var_os("LALIA_TEST_KEYRING").is_none() {
        eprintln!("skipped: run it through scripts/with-test-keyring.sh");
        return;
    }
    // The fault is a keyring call that never returns, on whatever thread
    // makes it. So the calls are made on a thread of their own, and this
    // one only waits for it, for a limited time.
    let (done, wait) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        keyring_calls();
        let _ = done.send(());
    });
    match wait.recv_timeout(Duration::from_secs(120)) {
        Ok(()) => {}
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("the keyring never answered"),
        // The thread ended without reporting: pass its panic on.
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            if let Err(panic) = worker.join() {
                std::panic::resume_unwind(panic);
            }
        }
    }
}

fn keyring_calls() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let core =
        Arc::new(Core::open_with_secrets(dir.path(), Arc::new(OsKeyring)).expect("open the core"));

    // A port on this machine that nothing listens on: the check gets as far
    // as the connection, which is after the keyring, and is refused there.
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        l.local_addr().expect("address").port()
    };
    let account = core
        .save_account(&AccountInput {
            email: "tester@example.org".into(),
            imap: Some(ServerSettings {
                host: "127.0.0.1".into(),
                port,
                security: Security::None,
            }),
            password: Some("not a real password".into()),
            ..Default::default()
        })
        .expect("save the account, password to the keyring");
    assert!(account.has_password, "the keyring kept the password");

    // As in the app: a multi-threaded runtime, the command in a task of
    // its own.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let id = account.id.clone();
    let checked = rt.block_on(async {
        let core = core.clone();
        let task = tokio::spawn(async move { core.sync_account(&id).await });
        tokio::time::timeout(Duration::from_secs(60), task).await
    });
    let joined = checked.expect("the mail check answers");
    let result = joined.expect("the mail check does not panic");
    let err = result.expect_err("nothing listens on that port");
    assert_eq!(err.kind, ErrorKind::Network, "{err}");

    // The watcher of the account reads the password too, in a task of its
    // own. A change that waits to be sent makes it need the server: it
    // gets as far as the connection as well, and then waits to try again.
    core.db()
        .conn()
        .execute(
            "INSERT INTO pending_ops (account_id, kind, payload, state, created_at, updated_at)
             VALUES (?1, 'flag', ?2, 'queued', 0, 0)",
            (
                &account.id,
                r#"{"op":"flags","messages":[],"add":["\\Seen"],"remove":[]}"#,
            ),
        )
        .expect("queue a change");
    let waiting = rt.block_on(async {
        core.start_watch();
        let start = std::time::Instant::now();
        loop {
            let state = core
                .watch_states()
                .into_iter()
                .find(|s| s.stage == WatchStage::Waiting);
            if state.is_some() || start.elapsed() > Duration::from_secs(60) {
                break state;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let state = waiting.expect("the watcher gets past the keyring");
    let error = state.error.expect("why it waits");
    assert!(error.contains("connect"), "{error}");
    rt.block_on(core.stop_watch());
    assert!(core.watch_states().is_empty());

    // The password also goes away from inside the runtime.
    let removed = rt.block_on(async {
        let core = core.clone();
        let id = account.id.clone();
        tokio::spawn(async move {
            core.save_account(&AccountInput {
                id: Some(id),
                email: "tester@example.org".into(),
                password: Some(String::new()),
                ..Default::default()
            })
        })
        .await
    });
    let account = removed
        .expect("removing the password does not panic")
        .expect("remove the password");
    assert!(!account.has_password, "the keyring gave the password up");
}
