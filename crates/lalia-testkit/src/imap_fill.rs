// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Put a fixture into an IMAP account with APPEND, keeping folders, flags,
//! keywords and arrival dates. Used against the test Dovecot only.

use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow};
use tokio::net::TcpStream;

use crate::fixtures::encode::imap_date;
use crate::fixtures::maildir::encode_mutf7;
use crate::fixtures::{Fixture, Message};

pub type Session = async_imap::Session<TcpStream>;

/// Log in over plain TCP (test server only).
pub async fn login(host: &str, port: u16, user: &str, password: &str) -> Result<Session> {
    let tcp = TcpStream::connect((host, port)).await.context("connect")?;
    let mut client = async_imap::Client::new(tcp);
    client
        .read_response()
        .await
        .context("read greeting")?
        .ok_or_else(|| anyhow!("no greeting"))?;
    client
        .login(user, password)
        .await
        .map_err(|(e, _)| anyhow!("login failed: {e}"))
}

/// IMAP mailbox name for a fixture folder (separator `/`).
pub fn mailbox_name(folder: &str) -> String {
    folder
        .split('/')
        .map(encode_mutf7)
        .collect::<Vec<_>>()
        .join("/")
}

fn flag_list(m: &Message) -> String {
    let mut f: Vec<&str> = Vec::new();
    if m.flags.seen {
        f.push("\\Seen");
    }
    if m.flags.flagged {
        f.push("\\Flagged");
    }
    if m.flags.answered {
        f.push("\\Answered");
    }
    if m.flags.draft {
        f.push("\\Draft");
    }
    f.extend(m.keywords.iter().map(String::as_str));
    format!("({})", f.join(" "))
}

#[derive(Debug, Default)]
pub struct FillReport {
    /// Messages per folder.
    pub folders: BTreeMap<String, usize>,
    pub appended: usize,
}

/// Append every message of the fixture. Folders are created as needed.
pub async fn fill(session: &mut Session, fx: &Fixture) -> Result<FillReport> {
    let mut report = FillReport::default();
    for folder in &fx.manifest.folders {
        if folder != "INBOX" {
            // Fails harmlessly if the folder exists already (auto-created
            // special-use folders).
            let _ = session.create(mailbox_name(folder)).await;
        }
    }
    for m in &fx.messages {
        let date = format!("\"{}\"", imap_date(m.received));
        session
            .append(
                mailbox_name(&m.folder),
                Some(&flag_list(m)),
                Some(&date),
                &m.raw,
            )
            .await
            .with_context(|| format!("append to {}", m.folder))?;
        *report.folders.entry(m.folder.clone()).or_default() += 1;
        report.appended += 1;
    }
    Ok(report)
}

/// Number of messages in a mailbox, by STATUS.
pub async fn message_count(session: &mut Session, folder: &str) -> Result<u32> {
    let mb = session
        .status(mailbox_name(folder), "(MESSAGES)")
        .await
        .with_context(|| format!("status {folder}"))?;
    Ok(mb.exists)
}
