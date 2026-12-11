// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! `lalia dev organize`: make a data directory with generated mail look
//! like one in use, with three accounts, boxes, filters and tags, for
//! timing and for tests of the UI. The accounts have no servers: nothing
//! can be checked or sent through them.

use std::sync::Arc;

use anyhow::{Result, bail};
use lalia_core::Core;
use lalia_core::accounts::AccountInput;
use lalia_core::boxes::MailBoxInput;
use lalia_core::rules::RuleInput;
use lalia_core::tags::TagInput;

/// Accounts by name. The first has the address the generated mail was
/// written from.
const ACCOUNTS: [(&str, &str); 3] = [
    ("Home", "tester@example.org"),
    ("Work", "tester@work.example"),
    ("Old", "tester@old.example"),
];

pub fn organize(core: &Arc<Core>) -> Result<()> {
    if !core.list_accounts()?.is_empty() {
        bail!("this data directory has accounts: the command is for generated mail only");
    }
    let mut ids = Vec::new();
    for (name, email) in ACCOUNTS {
        let a = core.save_account(&AccountInput {
            name: name.into(),
            email: email.into(),
            check_automatically: false,
            ..Default::default()
        })?;
        ids.push(a.id);
    }
    {
        // Of ten messages, five are Home's, three Work's, one Old's, and
        // one belongs to none. Some are on the server only, some in both
        // places, and the rest only here.
        let mut conn = core.db().conn();
        let tx = conn.transaction()?;
        for (i, id) in ids.iter().enumerate() {
            tx.execute(
                "INSERT INTO folders (account_id, path, role) VALUES (?1, 'INBOX', 'inbox')",
                [id],
            )?;
            let folder = tx.last_insert_rowid();
            let mine = [
                "m.id % 10 < 5",
                "m.id % 10 BETWEEN 5 AND 7",
                "m.id % 10 = 8",
            ][i];
            tx.execute(
                &format!(
                    "INSERT INTO locations (message_id, folder_id, uid)
                     SELECT m.id, ?1, m.id FROM messages m WHERE {mine} AND m.id % 3 != 0"
                ),
                [folder],
            )?;
            tx.execute(
                &format!(
                    "INSERT OR IGNORE INTO message_accounts (message_id, account_id)
                     SELECT m.id, ?1 FROM messages m WHERE {mine}"
                ),
                [id],
            )?;
        }
        tx.execute(
            "UPDATE messages SET kept = 0 WHERE id % 3 = 1 AND id IN (SELECT message_id FROM locations)",
            [],
        )?;
        tx.commit()?;
    }
    for (name, color, stay_until_read) in [
        ("Lists", "#4a7fb5", false),
        ("Friends", "#5a9a4a", true),
        ("Receipts", "#b5803a", false),
    ] {
        core.save_box(&MailBoxInput {
            id: None,
            name: name.into(),
            color: Some(color.into()),
            stay_until_read,
            notify: true,
        })?;
    }
    for (name, color) in [("To answer", "#c0392b"), ("Travel", "#2e86ab")] {
        core.save_tag(&TagInput {
            id: None,
            name: name.into(),
            color: Some(color.into()),
        })?;
    }
    for (query, target, tags) in [
        ("has:list", Some("lists"), vec![]),
        ("from:anna OR from:ola", Some("friends"), vec!["to answer"]),
        ("larger:200K", Some("receipts"), vec!["travel"]),
        ("subject:meeting", None, vec!["to answer", "travel"]),
    ] {
        core.save_rule(&RuleInput {
            id: None,
            query: query.into(),
            box_id: target.map(Into::into),
            tags: tags.into_iter().map(Into::into).collect(),
            enabled: true,
        })?;
    }
    core.run_rules(None, false)?;
    core.harvest_addresses()?;
    // The pretend server copies have nothing to hear.
    core.db().conn().execute("DELETE FROM pending_ops", [])?;
    Ok(())
}
