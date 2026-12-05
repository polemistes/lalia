// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The fixture generator against a real IMAP server: the test Dovecot.

use std::collections::BTreeMap;

use futures::TryStreamExt;
use lalia_testkit::dovecot::{Dovecot, User};
use lalia_testkit::fixtures::maildir::{MaildirOptions, write_maildir};
use lalia_testkit::fixtures::{Config, generate};
use lalia_testkit::imap_fill::{fill, login, mailbox_name, message_count};

fn expected_counts(fx: &lalia_testkit::fixtures::Fixture) -> BTreeMap<String, usize> {
    let mut m = BTreeMap::new();
    for e in &fx.manifest.entries {
        *m.entry(e.folder.clone()).or_default() += 1;
    }
    m
}

/// M0 check: the 10,000-mail fixture fills the test IMAP server.
#[tokio::test(flavor = "multi_thread")]
async fn fills_imap_with_10000_messages() {
    let user = User::new("tester", "test-password");
    let Some(dv) = Dovecot::start_or_skip(std::slice::from_ref(&user)) else {
        return;
    };
    let fx = generate(&Config {
        count: 10_000,
        seed: 1,
        large_every: 2000,
    });
    let mut s = login(&dv.host, dv.port, &user.name, &user.password)
        .await
        .unwrap();
    let report = fill(&mut s, &fx).await.unwrap();
    assert_eq!(report.appended, 10_000);
    let want = expected_counts(&fx);
    let mut total = 0;
    for (folder, n) in &want {
        let got = message_count(&mut s, folder).await.unwrap();
        assert_eq!(got as usize, *n, "folder {folder}");
        total += got as usize;
    }
    assert_eq!(total, 10_000);

    // Flags and keywords arrive: count \Seen and $label1 in INBOX.
    s.select("INBOX").await.unwrap();
    let fetched: Vec<_> = s
        .uid_fetch("1:*", "FLAGS")
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    let inbox: Vec<_> = fx.messages.iter().filter(|m| m.folder == "INBOX").collect();
    assert_eq!(fetched.len(), inbox.len());
    let seen_want = inbox.iter().filter(|m| m.flags.seen).count();
    let seen_got = fetched
        .iter()
        .filter(|f| {
            f.flags()
                .any(|x| matches!(x, async_imap::types::Flag::Seen))
        })
        .count();
    assert_eq!(seen_got, seen_want);
    let kw_want = inbox
        .iter()
        .filter(|m| m.keywords.iter().any(|k| k == "$label1"))
        .count();
    let kw_got = fetched
        .iter()
        .filter(|f| {
            f.flags()
                .any(|x| matches!(x, async_imap::types::Flag::Custom(ref c) if c == "$label1"))
        })
        .count();
    assert_eq!(kw_got, kw_want);
    s.logout().await.unwrap();
}

/// The Maildir writer produces what Dovecot reads: folders (with modified
/// UTF-7 names), flags and keywords.
#[tokio::test(flavor = "multi_thread")]
async fn dovecot_reads_written_maildir() {
    let user = User::new("mdtest", "pw");
    let Some(dv) = Dovecot::start_or_skip(std::slice::from_ref(&user)) else {
        return;
    };
    let fx = generate(&Config {
        count: 600,
        seed: 3,
        large_every: 0,
    });
    write_maildir(&dv.maildir("mdtest"), &fx, MaildirOptions::default()).unwrap();
    let mut s = login(&dv.host, dv.port, &user.name, &user.password)
        .await
        .unwrap();
    for (folder, n) in expected_counts(&fx) {
        let got = message_count(&mut s, &folder).await.unwrap();
        assert_eq!(
            got as usize,
            n,
            "folder {folder} ({})",
            mailbox_name(&folder)
        );
    }
    s.select("INBOX").await.unwrap();
    let fetched: Vec<_> = s
        .uid_fetch("1:*", "FLAGS")
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    let inbox: Vec<_> = fx.messages.iter().filter(|m| m.folder == "INBOX").collect();
    let flagged_want = inbox.iter().filter(|m| m.flags.flagged).count();
    let flagged_got = fetched
        .iter()
        .filter(|f| {
            f.flags()
                .any(|x| matches!(x, async_imap::types::Flag::Flagged))
        })
        .count();
    assert_eq!(flagged_got, flagged_want);
    let kw_want: usize = inbox.iter().map(|m| m.keywords.len()).sum();
    let kw_got: usize = fetched
        .iter()
        .map(|f| {
            f.flags()
                .filter(
                    |x| matches!(x, async_imap::types::Flag::Custom(c) if !c.starts_with("$Has")),
                )
                .count()
        })
        .sum();
    assert_eq!(kw_got, kw_want);
}
