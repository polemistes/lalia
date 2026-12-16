// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Put a fixture into an IMAP account with APPEND, keeping folders, flags,
//! keywords and arrival dates, and be another program at the account that
//! sets flags. Used against the test Dovecot only.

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

/// The messages of a folder with `subject` in their subject: set and clear
/// flags on them, as another program at the account would, and return the
/// UID and the flags of each after that. The subject must not hold quotes,
/// and a flag is `\Seen` and the like, or a keyword.
pub async fn flags(
    session: &mut Session,
    folder: &str,
    subject: &str,
    add: &[String],
    remove: &[String],
) -> Result<Vec<(u32, Vec<String>)>> {
    use async_imap::types::{Fetch, Flag};
    use futures_util::TryStreamExt;

    let plain = !subject.is_empty() && !subject.contains(['"', '\\', '\r', '\n']);
    let flag = |s: &String| {
        let name = s.strip_prefix('\\').unwrap_or(s);
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "$_-".contains(c))
    };
    if !plain || !add.iter().chain(remove).all(flag) {
        return Err(anyhow!(
            "a subject without quotes, and flags such as \\Seen or a keyword"
        ));
    }
    session
        .select(mailbox_name(folder))
        .await
        .with_context(|| format!("select {folder}"))?;
    let mut uids: Vec<u32> = session
        .uid_search(format!("SUBJECT \"{subject}\""))
        .await
        .context("search")?
        .into_iter()
        .collect();
    uids.sort_unstable();
    if uids.is_empty() {
        return Ok(Vec::new());
    }
    let set = uids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    for (sign, flags) in [("+", add), ("-", remove)] {
        if !flags.is_empty() {
            let _: Vec<Fetch> = session
                .uid_store(&set, format!("{sign}FLAGS.SILENT ({})", flags.join(" ")))
                .await
                .context("store")?
                .try_collect()
                .await?;
        }
    }
    let fetched: Vec<Fetch> = session
        .uid_fetch(&set, "(UID FLAGS)")
        .await
        .context("fetch")?
        .try_collect()
        .await?;
    let mut out: Vec<(u32, Vec<String>)> = fetched
        .iter()
        .filter_map(|f| {
            let mut flags: Vec<String> = f
                .flags()
                .filter_map(|x| match x {
                    Flag::Seen => Some("\\Seen".to_string()),
                    Flag::Answered => Some("\\Answered".to_string()),
                    Flag::Flagged => Some("\\Flagged".to_string()),
                    Flag::Deleted => Some("\\Deleted".to_string()),
                    Flag::Draft => Some("\\Draft".to_string()),
                    Flag::Custom(k) => Some(k.to_string()),
                    _ => None,
                })
                .collect();
            flags.sort();
            Some((f.uid?, flags))
        })
        .collect();
    out.sort();
    Ok(out)
}
