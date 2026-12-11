// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Boxes: the places received mail is sorted into.
//!
//! A message is in at most one box. Filters (see [`crate::rules`]) put it
//! there, or it follows the message it replies to, or the user moves it.
//! Moving a message by hand, into a box or back to the Inbox, is
//! remembered: filters never move that message again.
//!
//! The Junk box is made by the program and cannot be deleted. It holds mail
//! in a server's junk folder, and mail imported from one.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::{Core, Error, Result};

/// The Junk box and its rule have the same ids on every device, so that
/// sync between devices sees them as the same.
pub const JUNK_BOX_ID: &str = "6c616c69-6100-4000-8000-00000000006a";
/// The `builtin` name of the Junk box and of its rule. `box:junk` finds the
/// box whatever it is called.
pub const JUNK: &str = "junk";

/// A box. (Not `Box`, which is Rust's own.)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MailBox {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    /// For display only.
    pub position: i64,
    /// Unread mail in the box shows in the Inbox too, until it is read.
    pub stay_until_read: bool,
    /// New mail that goes into the box is announced.
    pub notify: bool,
    /// `junk` for the Junk box, which cannot be deleted.
    pub builtin: Option<String>,
    /// Messages in the box, not counting the trash.
    pub total: u64,
    pub unread: u64,
}

/// A box to create (no id) or change (with id).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MailBoxInput {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub color: Option<String>,
    #[serde(default)]
    pub stay_until_read: bool,
    /// Always off for the Junk box.
    #[serde(default = "yes")]
    pub notify: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PlacementSource {
    /// A filter put it there.
    Filter,
    /// It follows the message it replies to.
    Reply,
    /// The user put it there.
    Hand,
}

impl PlacementSource {
    pub fn as_str(self) -> &'static str {
        match self {
            PlacementSource::Filter => "filter",
            PlacementSource::Reply => "reply",
            PlacementSource::Hand => "hand",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "filter" => PlacementSource::Filter,
            "reply" => PlacementSource::Reply,
            _ => PlacementSource::Hand,
        }
    }
}

/// The box a message is in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Placement {
    pub box_id: String,
    pub name: String,
    pub source: PlacementSource,
    /// The filter that put it there, while that filter exists.
    pub rule_id: Option<String>,
}

/// Where a message was before it was moved, for undo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Before {
    /// Box id, source and rule; None when it was in no box.
    place: Option<(String, PlacementSource, Option<String>)>,
    by_hand: bool,
}

fn ids_json(ids: &[i64]) -> String {
    serde_json::to_string(ids).expect("ids encode")
}

/// The id of a box given by id or by name (ignoring case). `junk` is the
/// Junk box whatever it is called.
pub(crate) fn box_id(conn: &Connection, id_or_name: &str) -> Result<String> {
    conn.query_row(
        "SELECT id FROM boxes WHERE id = ?1 OR ulower(name) = ulower(?1) OR builtin = ulower(?1)
         ORDER BY id = ?1 DESC, builtin IS NULL LIMIT 1",
        [id_or_name],
        |r| r.get(0),
    )
    .optional()?
    .ok_or_else(|| Error::not_found(format!("no box '{id_or_name}'")))
}

fn check_exist(conn: &Connection, ids: &[i64]) -> Result<()> {
    let missing: Option<i64> = conn
        .query_row(
            "SELECT value FROM json_each(?1) WHERE value NOT IN (SELECT id FROM messages) LIMIT 1",
            [ids_json(ids)],
            |r| r.get(0),
        )
        .optional()?;
    match missing {
        Some(id) => Err(Error::not_found(format!("no message {id}"))),
        None => Ok(()),
    }
}

/// The present place of messages in the order of their ids, for undo.
fn places(conn: &Connection, ids: &[i64]) -> Result<Vec<(i64, Before)>> {
    let mut st = conn.prepare(
        "SELECT m.id, bm.box_id, bm.source, bm.rule_id,
                EXISTS (SELECT 1 FROM placed_by_hand h WHERE h.message_id = m.id)
         FROM messages m LEFT JOIN box_messages bm ON bm.message_id = m.id
         WHERE m.id IN (SELECT value FROM json_each(?1)) ORDER BY m.id",
    )?;
    let rows = st.query_map([ids_json(ids)], |r| {
        let box_id: Option<String> = r.get(1)?;
        let source: Option<String> = r.get(2)?;
        Ok((
            r.get(0)?,
            Before {
                place: match (box_id, source) {
                    (Some(b), Some(s)) => Some((b, PlacementSource::parse(&s), r.get(3)?)),
                    _ => None,
                },
                by_hand: r.get(4)?,
            },
        ))
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Move messages into a box by hand. Returns those that were not in it,
/// with where they were.
pub(crate) fn move_to_box(
    conn: &Connection,
    target: &str,
    ids: &[i64],
) -> Result<Vec<(i64, Before)>> {
    check_exist(conn, ids)?;
    let moved = places(conn, ids)?
        .into_iter()
        .filter(|(_, b)| b.place.as_ref().is_none_or(|p| p.0 != target))
        .collect();
    let json = ids_json(ids);
    conn.execute(
        "INSERT INTO box_messages (message_id, box_id, source) SELECT value, ?1, 'hand' FROM json_each(?2) WHERE true
         ON CONFLICT (message_id) DO UPDATE SET box_id = excluded.box_id, source = 'hand', rule_id = NULL",
        params![target, json],
    )?;
    mark_by_hand(conn, &json)?;
    Ok(moved)
}

/// Move messages back to the Inbox by hand. Returns those that were in a
/// box, with where they were.
pub(crate) fn to_inbox(conn: &Connection, ids: &[i64]) -> Result<Vec<(i64, Before)>> {
    check_exist(conn, ids)?;
    let moved = places(conn, ids)?
        .into_iter()
        .filter(|(_, b)| b.place.is_some())
        .collect();
    let json = ids_json(ids);
    conn.execute(
        "DELETE FROM box_messages WHERE message_id IN (SELECT value FROM json_each(?1))",
        [&json],
    )?;
    mark_by_hand(conn, &json)?;
    Ok(moved)
}

fn mark_by_hand(conn: &Connection, ids: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO placed_by_hand (message_id) SELECT value FROM json_each(?1)",
        [ids],
    )?;
    Ok(())
}

/// Put a message back where it was. A box or rule that has been deleted
/// since is left out.
pub(crate) fn put_back(conn: &Connection, message: i64, before: &Before) -> Result<()> {
    conn.prepare_cached("DELETE FROM box_messages WHERE message_id = ?1")?
        .execute([message])?;
    if let Some((target, source, rule)) = &before.place {
        conn.prepare_cached(
            "INSERT INTO box_messages (message_id, box_id, source, rule_id)
             SELECT ?1, id, ?3, (SELECT id FROM rules WHERE id = ?4) FROM boxes WHERE id = ?2",
        )?
        .execute(params![message, target, source.as_str(), rule])?;
    }
    if !before.by_hand {
        conn.prepare_cached("DELETE FROM placed_by_hand WHERE message_id = ?1")?
            .execute([message])?;
    }
    Ok(())
}

/// Give one message the place of another, for a duplicate that goes to the
/// trash: the message that stays takes over its box, unless it has one or
/// was placed by hand itself.
pub(crate) fn copy_place(conn: &Connection, from: i64, to: i64) -> Result<()> {
    let by_hand: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM placed_by_hand WHERE message_id = ?1)",
        [to],
        |r| r.get(0),
    )?;
    if by_hand {
        return Ok(());
    }
    conn.execute(
        "INSERT OR IGNORE INTO box_messages (message_id, box_id, source, rule_id)
         SELECT ?2, box_id, source, rule_id FROM box_messages WHERE message_id = ?1",
        params![from, to],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO placed_by_hand (message_id)
         SELECT ?2 FROM placed_by_hand WHERE message_id = ?1
           AND (SELECT box_id FROM box_messages WHERE message_id = ?1) IS (SELECT box_id FROM box_messages WHERE message_id = ?2)",
        params![from, to],
    )?;
    Ok(())
}

/// Of new mail with the given ids, what went into the Junk box or a box
/// whose new mail is not announced.
pub(crate) fn silenced(conn: &Connection, ids: &[i64]) -> Result<std::collections::HashSet<i64>> {
    let mut st = conn.prepare(
        "SELECT bm.message_id FROM box_messages bm JOIN boxes b ON b.id = bm.box_id
         WHERE (b.notify = 0 OR b.builtin = 'junk') AND bm.message_id IN (SELECT value FROM json_each(?1))",
    )?;
    let rows = st.query_map([ids_json(ids)], |r| r.get(0))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

impl Core {
    /// Make the Junk box and its filter if they are missing. Run once, on
    /// mail that is already there, when they are made.
    pub(crate) fn ensure_junk_box(&self) -> Result<()> {
        let mut conn = self.db().conn();
        let exists: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM boxes WHERE builtin = 'junk')",
            [],
            |r| r.get(0),
        )?;
        if exists {
            return Ok(());
        }
        let tx = conn.transaction()?;
        let now = crate::time::now();
        let name = crate::names::free_name(&tx, "boxes", "Junk")?;
        tx.execute(
            "INSERT INTO boxes (id, name, position, notify, builtin, created_at, updated_at)
             VALUES (?1, ?2, -1, 0, 'junk', ?3, ?3)",
            params![JUNK_BOX_ID, name, now],
        )?;
        tx.execute(
            "INSERT INTO rules (id, query, box_id, position, builtin, created_at, updated_at)
             VALUES (?1, 'role:junk', ?2, -1, 'junk', ?3, ?3)",
            params![crate::rules::JUNK_RULE_ID, JUNK_BOX_ID, now],
        )?;
        crate::rules::apply(&tx, None, Some(crate::rules::JUNK_RULE_ID))?;
        tx.commit()?;
        Ok(())
    }

    /// The boxes: Junk first, then the others in their order.
    pub fn list_boxes(&self) -> Result<Vec<MailBox>> {
        let conn = self.db().conn();
        let mut st = conn.prepare(
            "SELECT b.id, b.name, b.color, b.position, b.stay_until_read, b.notify, b.builtin,
                    count(m.id), coalesce(sum(m.is_read = 0), 0)
             FROM boxes b
             LEFT JOIN box_messages bm ON bm.box_id = b.id
             LEFT JOIN messages m ON m.id = bm.message_id AND m.trashed_at IS NULL
             GROUP BY b.id ORDER BY b.builtin IS NULL, b.position, b.name",
        )?;
        let rows = st.query_map([], |r| {
            Ok(MailBox {
                id: r.get(0)?,
                name: r.get(1)?,
                color: r.get(2)?,
                position: r.get(3)?,
                stay_until_read: r.get(4)?,
                notify: r.get(5)?,
                builtin: r.get(6)?,
                total: r.get::<_, i64>(7)? as u64,
                unread: r.get::<_, i64>(8)? as u64,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// A box by id, or by name (ignoring case).
    pub fn get_box(&self, id_or_name: &str) -> Result<MailBox> {
        let id = box_id(&self.db().conn(), id_or_name)?;
        self.list_boxes()?
            .into_iter()
            .find(|b| b.id == id)
            .ok_or_else(|| Error::not_found(format!("no box '{id_or_name}'")))
    }

    /// Create or change a box. Names are unique, ignoring case, because
    /// queries refer to boxes by name.
    pub fn save_box(&self, input: &MailBoxInput) -> Result<MailBox> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err(Error::invalid("a box needs a name"));
        }
        let is_junk = input.id.as_deref() == Some(JUNK_BOX_ID);
        if name.to_lowercase() == "none" || (name.to_lowercase() == JUNK && !is_junk) {
            return Err(Error::invalid(format!(
                "'{name}' is reserved: box:none finds mail in no box, and box:junk the Junk box"
            )));
        }
        let now = crate::time::now();
        let id = {
            let conn = self.db().conn();
            crate::names::check_free(&conn, "boxes", "box", name, input.id.as_deref())?;
            let notify = input.notify && !is_junk;
            match &input.id {
                Some(id) => {
                    let n = conn.execute(
                        "UPDATE boxes SET name = ?2, color = ?3, stay_until_read = ?4, notify = ?5, updated_at = ?6 WHERE id = ?1",
                        params![id, name, input.color, input.stay_until_read, notify, now],
                    )?;
                    if n == 0 {
                        return Err(Error::not_found("no such box"));
                    }
                    id.clone()
                }
                None => {
                    let id = uuid::Uuid::new_v4().to_string();
                    conn.execute(
                        "INSERT INTO boxes (id, name, color, stay_until_read, notify, position, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, (SELECT max(coalesce(max(position), 0), 0) + 1 FROM boxes), ?6, ?6)",
                        params![id, name, input.color, input.stay_until_read, notify, now],
                    )?;
                    id
                }
            }
        };
        self.get_box(&id)
    }

    /// Delete a box. Its mail goes back to the Inbox. Filters that only put
    /// mail in this box go with it; those that also add tags stay, and only
    /// add the tags.
    pub fn delete_box(&self, id_or_name: &str) -> Result<()> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let id = box_id(&tx, id_or_name)?;
        if id == JUNK_BOX_ID {
            return Err(Error::invalid("the Junk box cannot be deleted"));
        }
        tx.execute("DELETE FROM boxes WHERE id = ?1", [&id])?;
        crate::rules::delete_empty(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Set the order of boxes: ids listed first come first. The Junk box
    /// stays at the top.
    pub fn order_boxes(&self, ids: &[String]) -> Result<()> {
        crate::names::set_order(&mut self.db().conn(), "boxes", ids)
    }

    /// Move messages into a box by hand. Filters leave them there from then
    /// on. Returns how many were not in it before.
    pub fn move_to_box(&self, id_or_name: &str, message_ids: &[i64]) -> Result<u64> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let id = box_id(&tx, id_or_name)?;
        let n = move_to_box(&tx, &id, message_ids)?.len() as u64;
        tx.commit()?;
        Ok(n)
    }

    /// Move messages back to the Inbox by hand. Filters leave them there
    /// from then on. Returns how many were in a box.
    pub fn to_inbox(&self, message_ids: &[i64]) -> Result<u64> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let n = to_inbox(&tx, message_ids)?.len() as u64;
        tx.commit()?;
        Ok(n)
    }

    /// The box a message is in, if any.
    pub fn message_box(&self, message_id: i64) -> Result<Option<Placement>> {
        Ok(self
            .db()
            .conn()
            .query_row(
                "SELECT b.id, b.name, bm.source, bm.rule_id FROM box_messages bm JOIN boxes b ON b.id = bm.box_id
                 WHERE bm.message_id = ?1",
                [message_id],
                |r| {
                    Ok(Placement {
                        box_id: r.get(0)?,
                        name: r.get(1)?,
                        source: PlacementSource::parse(&r.get::<_, String>(2)?),
                        rule_id: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }
}
