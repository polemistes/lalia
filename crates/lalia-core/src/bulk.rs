// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Bulk actions on the messages a query selects, the trash, and undo.
//!
//! Every bulk action can be run as a dry run that counts what would change.
//! When it runs, the messages it actually changed are recorded, so that it
//! can be undone later. Trashing is not deleting: emptying the trash removes
//! messages for good, and only once they have been in the trash for the
//! retention period.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::query::{self, Expr, Field, Query};
use crate::scope::Scope;
use crate::sync::queue_flags;
use crate::tags::{self, Origin};
use crate::{Core, Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BulkAction {
    /// Move to the trash.
    Trash,
    /// Take out of the trash. The query is run on the trash.
    Restore,
    MarkRead,
    MarkUnread,
    Flag,
    Unflag,
    /// Move into a box by hand; filters leave them there.
    MoveToBox {
        /// A box, by id or name.
        #[serde(rename = "box")]
        target: String,
    },
    /// Move back to the Inbox by hand; filters leave them there.
    ToInbox,
    /// Add a tag, given by id or name.
    AddTag {
        tag: String,
    },
    /// Take off a tag by hand; filters will not put it back.
    RemoveTag {
        tag: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BulkRequest {
    pub action: BulkAction,
    /// The messages to act on, in the query language.
    pub query: String,
    /// Narrows the messages further.
    #[serde(default)]
    pub scope: Scope,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BulkResult {
    /// The recorded action, for undo. None for a dry run or when nothing
    /// changed.
    pub action_id: Option<i64>,
    pub dry_run: bool,
    /// Messages the query selects.
    pub matched: u64,
    /// Messages whose state changes (or would change).
    pub changed: u64,
    /// Total size in bytes of the messages that change.
    pub total_size: u64,
}

/// A bulk action that ran, as kept for undo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BulkRecord {
    pub id: i64,
    pub action: BulkAction,
    pub query: String,
    pub message_count: u64,
    pub total_size: u64,
    pub created_at: i64,
    pub undone_at: Option<i64>,
}

/// What emptying the trash did, or would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PurgeReport {
    pub dry_run: bool,
    /// Messages removed for good.
    pub messages: u64,
    pub bytes: u64,
    /// Trashed messages that still have a copy on a server; they are left
    /// until the server copy is dealt with.
    pub kept_on_server: u64,
    /// Trashed messages younger than the retention period.
    pub not_yet_due: u64,
}

fn ids_json(ids: &[i64]) -> String {
    serde_json::to_string(ids).expect("ids encode")
}

/// Ids among `ids` that satisfy `pred` (an SQL condition on `messages m`,
/// which may use `?2` for `arg`), with the sum of their sizes.
fn filter_ids_with(
    conn: &Connection,
    ids: &[i64],
    pred: &str,
    arg: Option<&str>,
) -> Result<(Vec<i64>, u64)> {
    let mut st = conn.prepare(&format!(
        "SELECT m.id, m.size FROM messages m WHERE m.id IN (SELECT value FROM json_each(?1)) AND ({pred}) ORDER BY m.id"
    ))?;
    let mut out = Vec::new();
    let mut size = 0u64;
    fn row(r: &rusqlite::Row) -> rusqlite::Result<(i64, i64)> {
        Ok((r.get(0)?, r.get(1)?))
    }
    let rows = match arg {
        Some(a) => st.query_map(params![ids_json(ids), a], row)?,
        None => st.query_map([ids_json(ids)], row)?,
    };
    for r in rows {
        let (id, s) = r?;
        out.push(id);
        size += s.max(0) as u64;
    }
    Ok((out, size))
}

fn filter_ids(conn: &Connection, ids: &[i64], pred: &str) -> Result<(Vec<i64>, u64)> {
    filter_ids_with(conn, ids, pred, None)
}

fn set_column(conn: &Connection, ids: &[i64], set: &str) -> Result<()> {
    conn.execute(
        &format!("UPDATE messages SET {set} WHERE id IN (SELECT value FROM json_each(?1))"),
        [ids_json(ids)],
    )?;
    Ok(())
}

impl Core {
    /// Run a bulk action, or count what it would change with `dry_run`.
    pub fn bulk(&self, req: &BulkRequest) -> Result<BulkResult> {
        let mut q = query::parse(&req.query)?;
        if q.group.is_some() || q.sort.is_some() {
            return Err(Error::invalid(
                "group: and sort: do not apply to bulk actions",
            ));
        }
        if req.action == BulkAction::Restore {
            // Restore works on the trash.
            let trash = Expr::term(Field::In, "trash");
            q.filter = Some(match q.filter.take() {
                Some(f) => Expr::And(vec![trash, f]),
                None => trash,
            });
        }
        let ids = self.matching_ids_in(
            &Query {
                filter: q.filter,
                group: None,
                sort: None,
            },
            &req.scope,
        )?;
        let mut conn = self.db().conn();
        // The action with the box's or tag's id, so that undo works after a
        // rename.
        let action = match &req.action {
            BulkAction::MoveToBox { target } => BulkAction::MoveToBox {
                target: crate::boxes::box_id(&conn, target)?,
            },
            BulkAction::AddTag { tag } => BulkAction::AddTag {
                tag: tags::load(&conn, tag)?.id,
            },
            BulkAction::RemoveTag { tag } => BulkAction::RemoveTag {
                tag: tags::load(&conn, tag)?.id,
            },
            a => a.clone(),
        };
        let arg = match &action {
            BulkAction::MoveToBox { target } => Some(target.as_str()),
            BulkAction::AddTag { tag } | BulkAction::RemoveTag { tag } => Some(tag.as_str()),
            _ => None,
        };
        let pred = match &req.action {
            BulkAction::Trash => "m.trashed_at IS NULL".to_string(),
            BulkAction::Restore => "m.trashed_at IS NOT NULL".to_string(),
            BulkAction::MarkRead => "m.is_read = 0".to_string(),
            BulkAction::MarkUnread => "m.is_read = 1".to_string(),
            BulkAction::Flag => "m.is_flagged = 0".to_string(),
            BulkAction::Unflag => "m.is_flagged = 1".to_string(),
            BulkAction::MoveToBox { .. } => {
                "NOT EXISTS (SELECT 1 FROM box_messages x WHERE x.message_id = m.id AND x.box_id = ?2)".to_string()
            }
            BulkAction::ToInbox => {
                "EXISTS (SELECT 1 FROM box_messages x WHERE x.message_id = m.id)".to_string()
            }
            BulkAction::AddTag { .. } => {
                "NOT EXISTS (SELECT 1 FROM message_tags x WHERE x.message_id = m.id AND x.tag_id = ?2)".to_string()
            }
            BulkAction::RemoveTag { .. } => {
                "EXISTS (SELECT 1 FROM message_tags x WHERE x.message_id = m.id AND x.tag_id = ?2)".to_string()
            }
        };
        let tx = conn.transaction()?;
        let (changed, size) = filter_ids_with(&tx, &ids, &pred, arg)?;
        let mut result = BulkResult {
            action_id: None,
            dry_run: req.dry_run,
            matched: ids.len() as u64,
            changed: changed.len() as u64,
            total_size: size,
        };
        if req.dry_run || changed.is_empty() {
            return Ok(result);
        }
        let now = crate::time::now();
        // What undo needs to know about each message.
        let mut before: Vec<(i64, String)> = Vec::new();
        let places = |moved: Vec<(i64, crate::boxes::Before)>| -> Vec<(i64, String)> {
            moved
                .into_iter()
                .map(|(id, b)| (id, serde_json::to_string(&b).expect("place encodes")))
                .collect()
        };
        match &action {
            BulkAction::Trash => set_column(
                &tx,
                &changed,
                &format!("trashed_at = {now}, trashed_reason = NULL"),
            )?,
            BulkAction::Restore => {
                set_column(&tx, &changed, "trashed_at = NULL, trashed_reason = NULL")?
            }
            BulkAction::MarkRead => {
                set_column(&tx, &changed, "is_read = 1")?;
                queue_flags(&tx, &changed, &["\\Seen"], &[])?;
            }
            BulkAction::MarkUnread => {
                set_column(&tx, &changed, "is_read = 0")?;
                queue_flags(&tx, &changed, &[], &["\\Seen"])?;
            }
            BulkAction::Flag => {
                set_column(&tx, &changed, "is_flagged = 1")?;
                queue_flags(&tx, &changed, &["\\Flagged"], &[])?;
            }
            BulkAction::Unflag => {
                set_column(&tx, &changed, "is_flagged = 0")?;
                queue_flags(&tx, &changed, &[], &["\\Flagged"])?;
            }
            BulkAction::MoveToBox { target } => {
                before = places(crate::boxes::move_to_box(&tx, target, &changed)?);
            }
            BulkAction::ToInbox => {
                before = places(crate::boxes::to_inbox(&tx, &changed)?);
            }
            BulkAction::AddTag { tag } => {
                // Adding a tag forgets that it was once taken off.
                before = tags::removed_from(&tx, tag, &changed)?
                    .into_iter()
                    .map(|id| (id, "removed".to_string()))
                    .collect();
                tags::add(&tx, &tags::load(&tx, tag)?, &changed, Origin::Hand)?;
            }
            BulkAction::RemoveTag { tag } => {
                tags::remove(&tx, &tags::load(&tx, tag)?, &changed, Origin::Hand)?;
            }
        }
        let id = record(&tx, &action, &req.query, &changed, size, now)?;
        for (message, text) in before {
            tx.prepare_cached(
                "UPDATE bulk_action_messages SET before = ?3 WHERE action_id = ?1 AND message_id = ?2",
            )?
            .execute(params![id, message, text])?;
        }
        tx.commit()?;
        result.action_id = Some(id);
        Ok(result)
    }

    /// Undo a bulk action: the messages it changed get their earlier state
    /// back. Messages removed for good since then are left out.
    pub fn undo_bulk(&self, action_id: i64) -> Result<BulkResult> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let rec = get_record(&tx, action_id)?;
        if rec.undone_at.is_some() {
            return Err(Error::invalid("this action has already been undone"));
        }
        let all: Vec<i64> = tx
            .prepare("SELECT message_id FROM bulk_action_messages WHERE action_id = ?1 ORDER BY message_id")?
            .query_map([action_id], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        let now = crate::time::now();
        let (changed, size) = match &rec.action {
            BulkAction::Trash => {
                let c = filter_ids(&tx, &all, "m.trashed_at IS NOT NULL")?;
                set_column(&tx, &c.0, "trashed_at = NULL, trashed_reason = NULL")?;
                c
            }
            BulkAction::Restore => {
                let c = filter_ids(&tx, &all, "m.trashed_at IS NULL")?;
                set_column(&tx, &c.0, &format!("trashed_at = {now}"))?;
                c
            }
            BulkAction::MarkRead => {
                let c = filter_ids(&tx, &all, "m.is_read = 1")?;
                set_column(&tx, &c.0, "is_read = 0")?;
                queue_flags(&tx, &c.0, &[], &["\\Seen"])?;
                c
            }
            BulkAction::MarkUnread => {
                let c = filter_ids(&tx, &all, "m.is_read = 0")?;
                set_column(&tx, &c.0, "is_read = 1")?;
                queue_flags(&tx, &c.0, &["\\Seen"], &[])?;
                c
            }
            BulkAction::Flag => {
                let c = filter_ids(&tx, &all, "m.is_flagged = 1")?;
                set_column(&tx, &c.0, "is_flagged = 0")?;
                queue_flags(&tx, &c.0, &[], &["\\Flagged"])?;
                c
            }
            BulkAction::Unflag => {
                let c = filter_ids(&tx, &all, "m.is_flagged = 0")?;
                set_column(&tx, &c.0, "is_flagged = 1")?;
                queue_flags(&tx, &c.0, &["\\Flagged"], &[])?;
                c
            }
            BulkAction::MoveToBox { .. } | BulkAction::ToInbox => {
                // Those that are still where the action put them.
                let c = match &rec.action {
                    BulkAction::MoveToBox { target } => filter_ids_with(
                        &tx,
                        &all,
                        "EXISTS (SELECT 1 FROM box_messages x WHERE x.message_id = m.id AND x.box_id = ?2)",
                        Some(target),
                    )?,
                    _ => filter_ids(
                        &tx,
                        &all,
                        "NOT EXISTS (SELECT 1 FROM box_messages x WHERE x.message_id = m.id)",
                    )?,
                };
                for (id, text) in before_of(&tx, action_id)? {
                    if let Ok(b) = serde_json::from_str(&text)
                        && c.0.binary_search(&id).is_ok()
                    {
                        crate::boxes::put_back(&tx, id, &b)?;
                    }
                }
                c
            }
            BulkAction::AddTag { tag } => match tags::load_key(&tx, tag)? {
                Some(key) => {
                    let gone = tags::remove(&tx, &key, &all, Origin::Undo)?;
                    let removed: Vec<i64> = before_of(&tx, action_id)?
                        .into_iter()
                        .map(|b| b.0)
                        .collect();
                    tags::mark_removed(&tx, tag, &removed)?;
                    filter_ids(&tx, &gone, "1")?
                }
                // The tag was deleted, and went from the mail with that.
                None => (Vec::new(), 0),
            },
            BulkAction::RemoveTag { tag } => match tags::load_key(&tx, tag)? {
                Some(key) => {
                    let back = tags::add(&tx, &key, &all, Origin::Undo)?;
                    filter_ids(&tx, &back, "1")?
                }
                None => (Vec::new(), 0),
            },
        };
        tx.execute(
            "UPDATE bulk_actions SET undone_at = ?2 WHERE id = ?1",
            params![action_id, now],
        )?;
        tx.commit()?;
        Ok(BulkResult {
            action_id: Some(action_id),
            dry_run: false,
            matched: all.len() as u64,
            changed: changed.len() as u64,
            total_size: size,
        })
    }

    /// Recent bulk actions, newest first.
    pub fn list_bulk_actions(&self, limit: u64) -> Result<Vec<BulkRecord>> {
        let conn = self.db().conn();
        let ids: Vec<i64> = conn
            .prepare("SELECT id FROM bulk_actions ORDER BY id DESC LIMIT ?1")?
            .query_map([limit as i64], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        ids.into_iter().map(|id| get_record(&conn, id)).collect()
    }

    /// Remove for good the messages that have been in the trash longer than
    /// `older_than_days` (default: the retention setting). A dry run counts.
    pub fn empty_trash(&self, older_than_days: Option<u32>, dry_run: bool) -> Result<PurgeReport> {
        let days = match older_than_days {
            Some(d) => d,
            None => self.settings()?.trash_retention_days,
        };
        let cutoff = crate::time::now() - i64::from(days) * 86_400;
        let mut conn = self.db().conn();
        let count = |sql: &str| -> Result<i64> { Ok(conn.query_row(sql, [cutoff], |r| r.get(0))?) };
        let kept_on_server = count(
            "SELECT count(*) FROM messages m WHERE m.trashed_at IS NOT NULL AND m.trashed_at <= ?1
             AND EXISTS (SELECT 1 FROM locations l WHERE l.message_id = m.id)",
        )? as u64;
        let not_yet_due = count("SELECT count(*) FROM messages m WHERE m.trashed_at > ?1")? as u64;
        let due: Vec<(i64, Option<String>, i64)> = conn
            .prepare(
                "SELECT m.id, m.hash, m.size FROM messages m WHERE m.trashed_at IS NOT NULL AND m.trashed_at <= ?1
                 AND NOT EXISTS (SELECT 1 FROM locations l WHERE l.message_id = m.id)",
            )?
            .query_map([cutoff], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<_, _>>()?;
        let report = PurgeReport {
            dry_run,
            messages: due.len() as u64,
            bytes: due.iter().map(|d| d.2.max(0) as u64).sum(),
            kept_on_server,
            not_yet_due,
        };
        if dry_run || due.is_empty() {
            return Ok(report);
        }
        let ids: Vec<i64> = due.iter().map(|d| d.0).collect();
        let thumbs: Vec<String> = conn
            .prepare(
                "SELECT DISTINCT thumbnail FROM attachments
                 WHERE message_id IN (SELECT value FROM json_each(?1)) AND thumbnail IS NOT NULL AND thumbnail != ''",
            )?
            .query_map([ids_json(&ids)], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM messages_fts WHERE rowid IN (SELECT value FROM json_each(?1))",
            [ids_json(&ids)],
        )?;
        tx.execute(
            "DELETE FROM messages WHERE id IN (SELECT value FROM json_each(?1))",
            [ids_json(&ids)],
        )?;
        tx.commit()?;
        drop(conn);
        // The database no longer refers to the files; remove them. A file
        // left behind by a crash here is harmless.
        for (_, hash, _) in &due {
            if let Some(h) = hash {
                let _ = self.store().remove(h);
            }
        }
        self.remove_unused_thumbnails(&thumbs)?;
        Ok(report)
    }
}

/// What was recorded about the messages of an action, for undo.
fn before_of(conn: &Connection, action: i64) -> Result<Vec<(i64, String)>> {
    let mut st = conn.prepare(
        "SELECT message_id, before FROM bulk_action_messages WHERE action_id = ?1 AND before IS NOT NULL",
    )?;
    let rows = st.query_map([action], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// The query as it is kept in the list of past actions. The ids of selected
/// messages can be very many; undo does not need them.
fn shortened(query: &str) -> String {
    match query.char_indices().nth(500) {
        Some((at, _)) => format!("{}…", &query[..at]),
        None => query.to_owned(),
    }
}

fn record(
    conn: &Connection,
    action: &BulkAction,
    query: &str,
    ids: &[i64],
    size: u64,
    now: i64,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO bulk_actions (action, query, message_count, total_size, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            serde_json::to_string(action).expect("action encodes"),
            shortened(query),
            ids.len() as i64,
            size as i64,
            now
        ],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO bulk_action_messages (action_id, message_id) SELECT ?1, value FROM json_each(?2)",
        params![id, ids_json(ids)],
    )?;
    Ok(id)
}

/// Record a bulk action done by another module (such as removing
/// duplicates), so that it can be undone like one done through
/// [`Core::bulk`].
pub(crate) fn record_action(
    conn: &Connection,
    action: &BulkAction,
    description: &str,
    ids: &[i64],
    size: u64,
) -> Result<i64> {
    record(conn, action, description, ids, size, crate::time::now())
}

fn get_record(conn: &Connection, id: i64) -> Result<BulkRecord> {
    conn.query_row(
        "SELECT id, action, query, message_count, total_size, created_at, undone_at FROM bulk_actions WHERE id = ?1",
        [id],
        |r| {
            let action: String = r.get(1)?;
            Ok((
                BulkRecord {
                    id: r.get(0)?,
                    action: BulkAction::Trash,
                    query: r.get(2)?,
                    message_count: r.get::<_, i64>(3)? as u64,
                    total_size: r.get::<_, i64>(4)? as u64,
                    created_at: r.get(5)?,
                    undone_at: r.get(6)?,
                },
                action,
            ))
        },
    )
    .optional()?
    .ok_or_else(|| Error::not_found(format!("no bulk action {id}")))
    .and_then(|(mut rec, action)| {
        rec.action = serde_json::from_str(&action)
            .map_err(|_| Error::new(crate::ErrorKind::Integrity, "unreadable bulk action record"))?;
        Ok(rec)
    })
}
