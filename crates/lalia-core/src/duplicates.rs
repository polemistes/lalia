// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Duplicate detection at three levels:
//!
//! - **Identical**: the same bytes. These are stored once; the message
//!   records every place it was found (import folders, with a count per
//!   folder, and server folders). More than one copy is a duplicate.
//! - **Message-ID**: separate messages with the same Message-ID, such as
//!   one copy with an extra `Received` header.
//! - **Content**: separate messages with the same sender, date and body
//!   text, but different (or no) Message-IDs, such as a mail sent twice.
//!   When the Date header is missing or cannot be read, the header text
//!   must be the same instead.
//!
//! Messages linked by either of the last two form a group; one of them is
//! kept and the others can be moved to the trash in one undoable action.
//! The trash is left out of detection.

use std::collections::HashMap;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::bulk::{BulkAction, BulkResult};
use crate::query::{self, Query};
use crate::{Core, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum DuplicateLevel {
    Identical,
    MessageId,
    Content,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PlaceKind {
    /// A folder of an import source.
    Import,
    /// A folder on a server.
    Server,
}

/// Where a message was found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Place {
    pub kind: PlaceKind,
    /// Folder name; for a server, prefixed with the account name.
    pub name: String,
    /// Identical copies in that folder.
    pub copies: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DuplicateMessage {
    pub id: i64,
    pub date: i64,
    pub from_addr: String,
    pub subject: String,
    pub size: i64,
    pub places: Vec<Place>,
}

impl DuplicateMessage {
    /// Identical copies over all places.
    pub fn copies(&self) -> u64 {
        self.places.iter().map(|p| p.copies).sum::<u64>().max(1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DuplicateOther {
    /// How this message matches the kept one.
    pub level: DuplicateLevel,
    pub message: DuplicateMessage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DuplicateGroup {
    /// The message to keep: one kept on this device if any, then one on a
    /// server, then the one added first.
    pub keep: DuplicateMessage,
    /// Separate messages that duplicate it. Empty when the group is only
    /// identical copies of `keep`.
    pub others: Vec<DuplicateOther>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DuplicateReport {
    /// Extra identical copies (stored once already).
    pub identical: u64,
    /// Separate messages with the Message-ID of a kept one.
    pub message_id: u64,
    /// Separate messages with the sender, date and body of a kept one.
    pub content: u64,
    /// Bytes taken by the separate duplicate messages.
    pub extra_size: u64,
    /// Groups in the requested page.
    pub groups: Vec<DuplicateGroup>,
    /// Groups in all.
    pub total_groups: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DuplicateOptions {
    /// Only groups with at least one message matching this query.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub query: Option<String>,
    #[serde(default)]
    pub offset: u64,
    #[serde(default = "default_limit")]
    pub limit: u64,
}

fn default_limit() -> u64 {
    100
}

impl Default for DuplicateOptions {
    fn default() -> Self {
        Self {
            query: None,
            offset: 0,
            limit: default_limit(),
        }
    }
}

struct Row {
    id: i64,
    message_id: Option<String>,
    kept: bool,
    on_server: bool,
}

struct Find {
    parent: HashMap<i64, i64>,
}

impl Find {
    fn root(&mut self, x: i64) -> i64 {
        let p = *self.parent.entry(x).or_insert(x);
        if p == x {
            return x;
        }
        let r = self.root(p);
        self.parent.insert(x, r);
        r
    }

    fn union(&mut self, a: i64, b: i64) {
        let (ra, rb) = (self.root(a), self.root(b));
        if ra != rb {
            self.parent.insert(ra.max(rb), ra.min(rb));
        }
    }
}

fn places(conn: &Connection, id: i64) -> Result<Vec<Place>> {
    let mut out = Vec::new();
    let mut st = conn.prepare_cached(
        "SELECT folder, sum(copies) FROM message_imports WHERE message_id = ?1 GROUP BY folder ORDER BY folder",
    )?;
    for r in st.query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
        let (name, copies) = r?;
        out.push(Place {
            kind: PlaceKind::Import,
            name,
            copies: copies.max(1) as u64,
        });
    }
    let mut st = conn.prepare_cached(
        "SELECT a.name, f.path FROM locations l JOIN folders f ON f.id = l.folder_id JOIN accounts a ON a.id = f.account_id
         WHERE l.message_id = ?1 ORDER BY a.name, f.path",
    )?;
    for r in st.query_map([id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (acc, path) = r?;
        let name = format!("{acc}/{path}");
        match out
            .iter_mut()
            .find(|p| p.kind == PlaceKind::Server && p.name == name)
        {
            Some(p) => p.copies += 1,
            None => out.push(Place {
                kind: PlaceKind::Server,
                name,
                copies: 1,
            }),
        }
    }
    Ok(out)
}

fn message(conn: &Connection, id: i64) -> Result<DuplicateMessage> {
    let (date, from_addr, subject, size) = conn.query_row(
        "SELECT date, from_addr, subject, size FROM messages WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    Ok(DuplicateMessage {
        id,
        date,
        from_addr,
        subject,
        size,
        places: places(conn, id)?,
    })
}

/// Groups as (keep, [(level, other)]), sorted by the kept message's id.
type RawGroup = (i64, Vec<(DuplicateLevel, i64)>);

fn raw_groups(conn: &Connection) -> Result<Vec<RawGroup>> {
    let mut find = Find {
        parent: HashMap::new(),
    };
    let mut st = conn.prepare(
        "SELECT a.id, b.id FROM messages a JOIN messages b ON b.message_id = a.message_id AND b.id > a.id
          WHERE a.trashed_at IS NULL AND b.trashed_at IS NULL
         UNION
         SELECT a.id, b.id FROM messages a
           JOIN messages b ON b.body_hash = a.body_hash AND b.from_addr = a.from_addr AND b.id > a.id
            AND ((a.bad_date IS NULL AND b.bad_date IS NULL AND b.date = a.date) OR b.bad_date = a.bad_date)
          WHERE a.trashed_at IS NULL AND b.trashed_at IS NULL",
    )?;
    for r in st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))? {
        let (a, b) = r?;
        find.union(a, b);
    }
    let ids: Vec<i64> = find.parent.keys().copied().collect();
    let mut members: HashMap<i64, Vec<i64>> = HashMap::new();
    for id in ids {
        let r = find.root(id);
        members.entry(r).or_default().push(id);
    }
    let mut st = conn.prepare_cached(
        "SELECT id, message_id, kept, EXISTS (SELECT 1 FROM locations l WHERE l.message_id = m.id) FROM messages m WHERE id = ?1",
    )?;
    let mut out = Vec::new();
    for (_, ids) in members {
        let mut rows: Vec<Row> = ids
            .iter()
            .map(|&id| {
                st.query_row([id], |r| {
                    Ok(Row {
                        id: r.get(0)?,
                        message_id: r.get(1)?,
                        kept: r.get(2)?,
                        on_server: r.get(3)?,
                    })
                })
            })
            .collect::<std::result::Result<_, _>>()?;
        rows.sort_by_key(|r| (!r.kept, !r.on_server, r.id));
        let keep = &rows[0];
        let others = rows[1..]
            .iter()
            .map(|r| {
                let level = if keep.message_id.is_some() && r.message_id == keep.message_id {
                    DuplicateLevel::MessageId
                } else {
                    DuplicateLevel::Content
                };
                (level, r.id)
            })
            .collect();
        out.push((keep.id, others));
    }
    // Messages with identical copies and no separate duplicates.
    let mut st = conn.prepare(
        "SELECT m.id FROM messages m WHERE m.trashed_at IS NULL AND
           (SELECT coalesce(sum(copies), 0) FROM message_imports i WHERE i.message_id = m.id)
         + (SELECT count(*) FROM locations l WHERE l.message_id = m.id) > 1",
    )?;
    let in_groups: std::collections::HashSet<i64> = out.iter().map(|g| g.0).collect();
    for r in st.query_map([], |r| r.get::<_, i64>(0))? {
        let id = r?;
        if !in_groups.contains(&id) {
            out.push((id, Vec::new()));
        }
    }
    out.sort_by_key(|g| g.0);
    Ok(out)
}

impl Core {
    /// Find duplicates. See the module documentation for the levels.
    pub fn find_duplicates(&self, opts: &DuplicateOptions) -> Result<DuplicateReport> {
        let scope: Option<std::collections::HashSet<i64>> = match &opts.query {
            Some(q) if !q.trim().is_empty() => {
                let q = query::parse(q)?;
                Some(
                    self.matching_ids(&Query {
                        filter: q.filter,
                        group: None,
                        sort: None,
                    })?
                    .into_iter()
                    .collect(),
                )
            }
            _ => None,
        };
        let conn = self.db().conn();
        let mut groups = raw_groups(&conn)?;
        if let Some(s) = &scope {
            groups.retain(|(k, o)| s.contains(k) || o.iter().any(|(_, id)| s.contains(id)));
        }
        let mut report = DuplicateReport {
            total_groups: groups.len() as u64,
            ..DuplicateReport::default()
        };
        for (i, (keep, others)) in groups.iter().enumerate() {
            let in_page =
                i as u64 >= opts.offset && (i as u64) < opts.offset.saturating_add(opts.limit);
            let keep_msg = message(&conn, *keep)?;
            report.identical += keep_msg.copies() - 1;
            let mut group = DuplicateGroup {
                keep: keep_msg,
                others: Vec::new(),
            };
            for (level, id) in others {
                let m = message(&conn, *id)?;
                report.identical += m.copies() - 1;
                report.extra_size += m.size.max(0) as u64;
                match level {
                    DuplicateLevel::MessageId => report.message_id += 1,
                    DuplicateLevel::Content => report.content += 1,
                    DuplicateLevel::Identical => {}
                }
                group.others.push(DuplicateOther {
                    level: *level,
                    message: m,
                });
            }
            if in_page {
                report.groups.push(group);
            }
        }
        Ok(report)
    }

    /// Move the separate duplicates to the trash, keeping one message of
    /// each group. The kept message takes over the others' read, flagged
    /// and answered state, their box and their tags. Undo with
    /// [`Core::undo_bulk`]; a dry run counts.
    pub fn trash_duplicates(&self, query_text: Option<&str>, dry_run: bool) -> Result<BulkResult> {
        let report = self.find_duplicates(&DuplicateOptions {
            query: query_text.map(str::to_owned),
            offset: 0,
            limit: u64::MAX,
        })?;
        let pairs: Vec<(i64, i64)> = report
            .groups
            .iter()
            .flat_map(|g| g.others.iter().map(move |o| (g.keep.id, o.message.id)))
            .collect();
        let ids: Vec<i64> = pairs.iter().map(|p| p.1).collect();
        let size: u64 = report
            .groups
            .iter()
            .flat_map(|g| g.others.iter())
            .map(|o| o.message.size.max(0) as u64)
            .sum();
        let mut result = BulkResult {
            action_id: None,
            dry_run,
            matched: report.total_groups,
            changed: ids.len() as u64,
            total_size: size,
        };
        if dry_run || ids.is_empty() {
            return Ok(result);
        }
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let now = crate::time::now();
        for (keep, other) in &pairs {
            tx.execute(
                "UPDATE messages SET
                   is_read = max(is_read, (SELECT is_read FROM messages WHERE id = ?2)),
                   is_flagged = max(is_flagged, (SELECT is_flagged FROM messages WHERE id = ?2)),
                   is_answered = max(is_answered, (SELECT is_answered FROM messages WHERE id = ?2))
                 WHERE id = ?1",
                params![keep, other],
            )?;
            crate::boxes::copy_place(&tx, *other, *keep)?;
            for mark in crate::tags::marks(&tx, &[*other])?
                .remove(other)
                .unwrap_or_default()
            {
                // As a filter would: a tag taken off the message that stays
                // is not put back.
                if let Some(tag) = crate::tags::load_key(&tx, &mark.id)? {
                    crate::tags::add(&tx, &tag, &[*keep], crate::tags::Origin::Rule)?;
                }
            }
            tx.execute(
                "UPDATE messages SET trashed_at = ?2 WHERE id = ?1",
                params![other, now],
            )?;
        }
        let id = crate::bulk::record_action(&tx, &BulkAction::Trash, "duplicates", &ids, size)?;
        tx.commit()?;
        result.action_id = Some(id);
        Ok(result)
    }
}
