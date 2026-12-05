// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Add messages to the store and the index.

use rusqlite::{OptionalExtension, Transaction, params, params_from_iter};

use super::parse::{Parsed, parse};
use crate::Result;
use crate::store::{PendingSync, Store, hash_bytes};

/// IMAP-style system flags.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Flags {
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub draft: bool,
}

/// A message to add. `raw` must already be in canonical form.
pub struct NewMessage<'a> {
    pub raw: &'a [u8],
    pub flags: Flags,
    pub keywords: &'a [String],
    /// Arrival time, used when the message has no valid Date header.
    pub received: Option<i64>,
    /// The stored copy is a kept copy (imports, "move to device"), not cache.
    pub kept: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Added {
    /// A new message with this row id.
    New(i64),
    /// The same bytes were already in the index.
    Existing(i64),
}

impl Added {
    pub fn id(self) -> i64 {
        match self {
            Added::New(id) | Added::Existing(id) => id,
        }
    }
}

/// Row id of the message with these canonical bytes, if indexed.
pub fn find_by_hash(tx: &rusqlite::Connection, hash: &str) -> Result<Option<i64>> {
    Ok(tx
        .prepare_cached("SELECT id FROM messages WHERE hash = ?1")?
        .query_row([hash], |r| r.get(0))
        .optional()?)
}

/// Write the message to the store (verified) and index it. A message that
/// is already indexed is not changed, except that a missing stored file is
/// written again and a kept copy stays kept. The file is added to `pending`,
/// which the caller syncs before committing `tx`.
pub fn add_message(
    tx: &Transaction,
    store: &Store,
    pending: &mut PendingSync,
    m: NewMessage,
) -> Result<Added> {
    let hash = hash_bytes(m.raw);
    if let Some(id) = find_by_hash(tx, &hash)? {
        if !store.contains(&hash) {
            store.put_deferred(m.raw, pending)?;
        }
        tx.prepare_cached("UPDATE messages SET stored = 1, kept = max(kept, ?2) WHERE id = ?1")?
            .execute(params![id, m.kept])?;
        return Ok(Added::Existing(id));
    }
    store.put_deferred(m.raw, pending)?;
    let p = parse(m.raw);
    let id = insert_parsed(tx, &hash, m.raw.len(), &p, &m)?;
    Ok(Added::New(id))
}

fn insert_parsed(
    tx: &Transaction,
    hash: &str,
    size: usize,
    p: &Parsed,
    m: &NewMessage,
) -> Result<i64> {
    let now = crate::time::now();
    let date = p.date.or(m.received).unwrap_or(now);
    tx.prepare_cached(
        "INSERT INTO messages (hash, message_id, in_reply_to, date, subject, base_subject,
             from_name, from_addr, list_id, size, body_hash, has_attachments,
             is_read, is_flagged, is_answered, is_draft, stored, kept, added_at, bad_date)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, 1, ?17, ?18, ?19)",
    )?
    .execute(params![
        hash,
        p.message_id,
        p.in_reply_to,
        date,
        p.subject,
        p.base_subject,
        p.from_name,
        p.from_addr,
        p.list_id,
        size as i64,
        p.body_hash,
        p.attachments.iter().any(|a| !a.inline),
        m.flags.seen,
        m.flags.flagged,
        m.flags.answered,
        m.flags.draft,
        m.kept,
        now,
        p.bad_date,
    ])?;
    let id = tx.last_insert_rowid();

    let mut refs: Vec<&str> = p.references.iter().map(String::as_str).collect();
    if let Some(irt) = &p.in_reply_to
        && !refs.contains(&irt.as_str())
    {
        refs.push(irt);
    }
    // A runaway References header must not make inserts slow.
    let refs: Vec<&str> = refs
        .into_iter()
        .rev()
        .take(100)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    {
        let mut st = tx.prepare_cached(
            "INSERT OR IGNORE INTO message_references (message_id, position, reference) VALUES (?1, ?2, ?3)",
        )?;
        for (i, r) in refs.iter().enumerate() {
            st.execute(params![id, i as i64, r])?;
        }
    }
    {
        let mut st = tx.prepare_cached(
            "INSERT OR IGNORE INTO message_addresses (message_id, kind, position, name, address) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (i, a) in p.addresses.iter().enumerate() {
            st.execute(params![id, a.kind.as_str(), i as i64, a.name, a.address])?;
        }
    }
    {
        let mut st = tx.prepare_cached(
            "INSERT OR IGNORE INTO message_keywords (message_id, keyword) VALUES (?1, ?2)",
        )?;
        for k in m.keywords {
            st.execute(params![id, k])?;
        }
    }
    {
        let mut st = tx.prepare_cached(
            "INSERT OR IGNORE INTO attachments (message_id, part, filename, mime_type, size, content_hash, is_inline)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for a in &p.attachments {
            st.execute(params![
                id,
                a.part,
                a.filename,
                a.mime_type,
                a.size as i64,
                a.content_hash,
                a.inline
            ])?;
        }
    }
    let addresses = p
        .addresses
        .iter()
        .map(|a| format!("{} {}", a.name, a.address))
        .collect::<Vec<_>>()
        .join(" ");
    let att_names = p
        .attachments
        .iter()
        .map(|a| a.filename.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    tx.prepare_cached(
        "INSERT INTO messages_fts (rowid, subject, addresses, body, attachments) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(params![id, p.subject, addresses, p.body_text, att_names])?;

    assign_thread(tx, id, p.message_id.as_deref(), &refs)?;
    Ok(id)
}

/// Put a new message into a thread. Threads are joined through Message-ID
/// and References in both directions: the message joins its ancestors'
/// thread, replies that arrived before it join its thread, and siblings that
/// reference the same (possibly missing) ancestor share one thread. A thread
/// id is the smallest message row id in the thread.
fn assign_thread(tx: &Transaction, id: i64, message_id: Option<&str>, refs: &[&str]) -> Result<()> {
    let mut keys: Vec<&str> = refs.to_vec();
    if let Some(mid) = message_id {
        keys.push(mid);
    }
    let mut threads: Vec<i64> = Vec::new();
    if !keys.is_empty() {
        let ph = vec!["?"; keys.len()].join(",");
        let sql = format!(
            "SELECT thread_id FROM messages WHERE message_id IN ({ph}) AND thread_id IS NOT NULL
             UNION
             SELECT m.thread_id FROM message_references r JOIN messages m ON m.id = r.message_id
             WHERE r.reference IN ({ph}) AND m.id != ? AND m.thread_id IS NOT NULL"
        );
        let mut st = tx.prepare_cached(&sql)?;
        let args = keys
            .iter()
            .map(|k| rusqlite::types::Value::from(k.to_string()))
            .chain(
                keys.iter()
                    .map(|k| rusqlite::types::Value::from(k.to_string())),
            )
            .chain(std::iter::once(rusqlite::types::Value::from(id)));
        let rows = st.query_map(params_from_iter(args), |r| r.get::<_, i64>(0))?;
        for t in rows {
            threads.push(t?);
        }
    }
    let target = threads
        .iter()
        .copied()
        .chain(std::iter::once(id))
        .min()
        .unwrap_or(id);
    tx.prepare_cached("UPDATE messages SET thread_id = ?2 WHERE id = ?1")?
        .execute(params![id, target])?;
    let mut st = tx.prepare_cached("UPDATE messages SET thread_id = ?2 WHERE thread_id = ?1")?;
    for t in threads {
        if t != target {
            st.execute(params![t, target])?;
        }
    }
    Ok(())
}
