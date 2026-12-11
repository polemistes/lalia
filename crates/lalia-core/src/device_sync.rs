// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Boxes, tags, filters, views and contacts kept in step between devices,
//! through a folder on the user's own IMAP account (PLAN.md, M6).
//!
//! The folder holds one message per part ("organizing": boxes, tags, filters
//! and views; "contacts": contacts and groups). A message carries the whole
//! state of its part: every item with its content and the time it was last
//! changed, and a marker for every deleted item. A device joins that state
//! with its own, item by item: the newest change wins, and equal times are
//! settled by comparing content, so all devices arrive at the same result
//! in whatever order they sync.
//!
//! To know what changed here, the device keeps what it last agreed with
//! the folder in `device_sync_items` and compares its tables with that.
//!
//! Which box a message is in stays on each device, where the filters decide
//! it; which tags it has travels as keywords on the mail's server copies.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use futures_util::TryStreamExt;
use mail_builder::MessageBuilder;
use mail_parser::MessageParser;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::imap::{Session, cmd, uid_set};
use crate::mail::mutf7;
use crate::{Core, Error, Result};

/// The folder's name. It sits at the top level, or under INBOX where the
/// server wants folders there.
pub const FOLDER: &str = "Lalia-Settings";
/// The role the folder gets in the folder table. Mail sync skips it.
pub const FOLDER_ROLE: &str = "lalia-settings";
/// The newest format this program reads and writes. Messages with a higher
/// number are left alone.
const FORMAT: u64 = 3;

/// The format of a part. It goes up only for a part whose content changes,
/// so that a device with an older program is shut out only by content it
/// would lose. Format 3: boxes, tags and one list of filters instead of
/// categories with rules.
fn format_of(part: &str) -> u64 {
    if part == "organizing" { 3 } else { 1 }
}
const HEADER: &str = "X-Lalia-Settings";
const ATTACHMENT: &str = "lalia-settings.json";

/// The parts and the kinds of item in each, in the order they are applied
/// (a rule needs its box and tags, a contact its groups).
const PARTS: &[(&str, &[&str])] = &[
    ("organizing", &["box", "tag", "rule", "view"]),
    ("contacts", &["contact_group", "contact"]),
];

const KEY_ACCOUNT: &str = "device_sync_account";
const KEY_DEVICE: &str = "device_sync_device";
const KEY_SEEN: &str = "device_sync_seen";
const KEY_LAST: &str = "device_sync_last";
const KEY_ERROR: &str = "device_sync_error";

/// What one sync did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeviceSyncReport {
    /// Items created, changed or deleted here because of other devices.
    pub received: u64,
    /// Items created, changed or deleted here since the last sync.
    pub sent: u64,
    /// A new message was written to the folder.
    pub uploaded: bool,
    /// Boxes, tags or groups with the same name that were made one.
    pub merged: u64,
    /// Items from another device that this program could not use. They
    /// are kept in the folder untouched.
    pub not_applied: u64,
    /// Messages put in boxes by filters that arrived.
    pub rule_additions: u64,
}

/// Whether sync between devices is on, and how the last run went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeviceSyncStatus {
    /// The account whose server carries the settings; none when off.
    pub account: Option<String>,
    /// When the last successful sync ended.
    pub last_sync: Option<i64>,
    /// What went wrong the last time, if it failed.
    pub last_error: Option<String>,
}

/// One item in the shared state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    /// When this version was made, in seconds.
    stamp: i64,
    /// The content; none for a deleted item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
}

/// id → item.
type Kind = BTreeMap<String, Entry>;
/// kind → items.
type Items = BTreeMap<String, Kind>;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Snapshot {
    format: u64,
    part: String,
    /// The device that wrote it (for people reading the message).
    device: String,
    written: i64,
    items: Items,
}

/// JSON with object keys in order, so that equal values give equal text.
fn canonical(v: &Value) -> String {
    fn write(v: &Value, out: &mut String) {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                out.push('{');
                for (i, k) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String(k.clone()).to_string());
                    out.push(':');
                    write(&m[k], out);
                }
                out.push('}');
            }
            Value::Array(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(x, out);
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    write(v, &mut out);
    out
}

/// Whether `a` replaces `b`: the later change; at the same second, an item
/// over a deletion, and then the content that sorts last.
fn wins(a: &Entry, b: &Entry) -> bool {
    (a.stamp, a.data.as_ref().map(canonical)) > (b.stamp, b.data.as_ref().map(canonical))
}

/// Join `other` into `into`, item by item.
fn join(into: &mut Items, other: &Items) {
    for (kind, items) in other {
        let mine = into.entry(kind.clone()).or_default();
        for (id, e) in items {
            match mine.get(id) {
                Some(have) if !wins(e, have) => {}
                _ => {
                    mine.insert(id.clone(), e.clone());
                }
            }
        }
    }
}

fn live(kind: &Kind) -> impl Iterator<Item = (&String, &Value)> {
    kind.iter()
        .filter_map(|(id, e)| e.data.as_ref().map(|d| (id, d)))
}

/// Make live items with the same name (ignoring case) one: the smallest id
/// stays, the others become deletions. Returns loser → survivor.
fn dedupe_by_name(kind: &mut Kind) -> BTreeMap<String, String> {
    dedupe_by(kind, "name")
}

/// [`dedupe_by_name`], for another property than the name.
fn dedupe_by(kind: &mut Kind, property: &str) -> BTreeMap<String, String> {
    let mut by_name: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (id, d) in live(kind) {
        if let Some(name) = d.get(property).and_then(Value::as_str) {
            by_name
                .entry(name.trim().to_lowercase())
                .or_default()
                .push(id.clone());
        }
    }
    let mut merged = BTreeMap::new();
    for ids in by_name.into_values() {
        // BTreeMap order: the first id is the smallest.
        for loser in &ids[1..] {
            let e = kind.get_mut(loser).expect("listed above");
            e.stamp += 1;
            e.data = None;
            merged.insert(loser.clone(), ids[0].clone());
        }
    }
    merged
}

fn strings(d: &Value, key: &str) -> Vec<String> {
    d.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

fn alive(items: &Items, kind: &str) -> BTreeSet<String> {
    items
        .get(kind)
        .map(|k| live(k).map(|(id, _)| id.clone()).collect())
        .unwrap_or_default()
}

/// The names in `ids` after merges, without those that are gone, in order.
fn follow(
    ids: &[String],
    merges: &BTreeMap<String, String>,
    alive: &BTreeSet<String>,
) -> Vec<String> {
    let set: BTreeSet<String> = ids
        .iter()
        .map(|g| merges.get(g).unwrap_or(g).clone())
        .filter(|g| alive.contains(g))
        .collect();
    set.into_iter().collect()
}

/// Settle what joining can leave inconsistent, the same way on every
/// device: one box, tag or group per name and one tag per keyword, no rule
/// that names a box or tag that is gone, none without any, and no
/// membership of a group that is gone. Returns how many items were merged.
fn normalize(items: &mut Items) -> u64 {
    let mut merged = 0;
    let box_merges = items.get_mut("box").map(dedupe_by_name).unwrap_or_default();
    merged += box_merges.len() as u64;
    let mut tag_merges = BTreeMap::new();
    if let Some(tags) = items.get_mut("tag") {
        tag_merges = dedupe_by(tags, "keyword");
        for (from, to) in dedupe_by_name(tags) {
            // A survivor of the first round can lose the second.
            for target in tag_merges.values_mut().filter(|t| **t == from) {
                *target = to.clone();
            }
            tag_merges.insert(from, to);
        }
        merged += tag_merges.len() as u64;
    }
    let (boxes, tags) = (alive(items, "box"), alive(items, "tag"));
    if let Some(rules) = items.get_mut("rule") {
        for e in rules.values_mut() {
            let Some(d) = e.data.as_mut() else { continue };
            let box_before = d.get("box").and_then(Value::as_str).map(String::from);
            let box_after = box_before
                .as_ref()
                .map(|b| box_merges.get(b).unwrap_or(b).clone())
                .filter(|b| boxes.contains(b));
            let tags_before = strings(d, "tags");
            let tags_after = follow(&tags_before, &tag_merges, &tags);
            if box_after.is_none() && tags_after.is_empty() {
                e.data = None;
                e.stamp += 1;
            } else if box_after != box_before || tags_after != tags_before {
                d["box"] = json!(box_after);
                d["tags"] = json!(tags_after);
                e.stamp += 1;
            }
        }
    }
    let group_merges = items
        .get_mut("contact_group")
        .map(dedupe_by_name)
        .unwrap_or_default();
    merged += group_merges.len() as u64;
    let groups = alive(items, "contact_group");
    if let Some(contacts) = items.get_mut("contact") {
        for e in contacts.values_mut() {
            let Some(d) = e.data.as_mut() else { continue };
            let before = strings(d, "groups");
            let after = follow(&before, &group_merges, &groups);
            if after != before {
                d["groups"] = json!(after);
                e.stamp += 1;
            }
        }
    }
    merged
}

/// An item as it is in the tables now.
struct Local {
    data: Value,
    /// For choosing the time of a change made here.
    updated_at: i64,
    /// Made by the program (a built-in view, the Junk box and its filter,
    /// a tag for one of Thunderbird's labels) and never changed: it must not
    /// win over what another device has done with the same item.
    untouched: bool,
}

fn read_kind(conn: &Connection, kind: &str) -> Result<BTreeMap<String, Local>> {
    let mut out = BTreeMap::new();
    let mut put = |id: String, data: Value, updated_at: i64| {
        out.insert(
            id,
            Local {
                data,
                updated_at,
                untouched: false,
            },
        );
    };
    match kind {
        "box" => {
            let mut st = conn.prepare(
                "SELECT id, name, color, position, stay_until_read, notify, builtin, created_at, updated_at FROM boxes",
            )?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let (created, updated): (i64, i64) = (r.get(7)?, r.get(8)?);
                out.insert(
                    r.get(0)?,
                    Local {
                        data: json!({
                            "name": r.get::<_, String>(1)?,
                            "color": r.get::<_, Option<String>>(2)?,
                            "position": r.get::<_, i64>(3)?,
                            "stay_until_read": r.get::<_, bool>(4)?,
                            "notify": r.get::<_, bool>(5)?,
                        }),
                        updated_at: updated,
                        untouched: r.get::<_, Option<String>>(6)?.is_some() && created == updated,
                    },
                );
            }
        }
        "tag" => {
            let mut st = conn.prepare(
                "SELECT id, name, color, position, keyword, created_at, updated_at FROM tags",
            )?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let id: String = r.get(0)?;
                let (created, updated): (i64, i64) = (r.get(5)?, r.get(6)?);
                let untouched = crate::tags::is_label(&id) && created == updated;
                out.insert(
                    id,
                    Local {
                        data: json!({
                            "name": r.get::<_, String>(1)?,
                            "color": r.get::<_, Option<String>>(2)?,
                            "position": r.get::<_, i64>(3)?,
                            "keyword": r.get::<_, String>(4)?,
                        }),
                        updated_at: updated,
                        untouched,
                    },
                );
            }
        }
        "rule" => {
            let mut tags: HashMap<String, Vec<String>> = HashMap::new();
            let mut st =
                conn.prepare("SELECT rule_id, tag_id FROM rule_tags ORDER BY rule_id, tag_id")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                tags.entry(r.get(0)?).or_default().push(r.get(1)?);
            }
            let mut st = conn.prepare(
                "SELECT id, query, box_id, enabled, position, builtin, created_at, updated_at FROM rules",
            )?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let id: String = r.get(0)?;
                let (created, updated): (i64, i64) = (r.get(6)?, r.get(7)?);
                let data = json!({
                    "query": r.get::<_, String>(1)?,
                    "box": r.get::<_, Option<String>>(2)?,
                    "tags": tags.remove(&id).unwrap_or_default(),
                    "enabled": r.get::<_, bool>(3)?,
                    "position": r.get::<_, i64>(4)?,
                });
                out.insert(
                    id,
                    Local {
                        data,
                        updated_at: updated,
                        untouched: r.get::<_, Option<String>>(5)?.is_some() && created == updated,
                    },
                );
            }
        }
        "view" => {
            let mut st = conn.prepare(
                "SELECT id, name, target, query, grouping, sort, layout, builtin, position,
                        created_at, updated_at FROM views",
            )?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let id: String = r.get(0)?;
                let layout: String = r.get(6)?;
                let builtin: Option<String> = r.get(7)?;
                let (created, updated): (i64, i64) = (r.get(9)?, r.get(10)?);
                let data = json!({
                    "name": r.get::<_, String>(1)?,
                    "target": r.get::<_, String>(2)?,
                    "query": r.get::<_, String>(3)?,
                    "grouping": r.get::<_, Option<String>>(4)?,
                    "sort": r.get::<_, Option<String>>(5)?,
                    "layout": serde_json::from_str::<Value>(&layout).unwrap_or_else(|_| json!({})),
                    "position": r.get::<_, i64>(8)?,
                });
                out.insert(
                    match &builtin {
                        Some(b) => format!("builtin:{b}"),
                        None => id,
                    },
                    Local {
                        data,
                        updated_at: updated,
                        untouched: builtin.is_some() && created == updated,
                    },
                );
            }
        }
        "contact_group" => {
            let mut st = conn.prepare("SELECT id, name, updated_at FROM contact_groups")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                put(
                    r.get(0)?,
                    json!({ "name": r.get::<_, String>(1)? }),
                    r.get(2)?,
                );
            }
        }
        "contact" => {
            let mut addresses: HashMap<String, Vec<Value>> = HashMap::new();
            let mut st = conn.prepare(
                "SELECT contact_id, address, label FROM contact_addresses ORDER BY contact_id, position, address",
            )?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                addresses.entry(r.get(0)?).or_default().push(json!({
                    "address": r.get::<_, String>(1)?,
                    "label": r.get::<_, String>(2)?,
                }));
            }
            let mut groups: HashMap<String, Vec<String>> = HashMap::new();
            let mut st = conn.prepare(
                "SELECT contact_id, group_id FROM contact_group_members ORDER BY contact_id, group_id",
            )?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                groups.entry(r.get(0)?).or_default().push(r.get(1)?);
            }
            let mut st = conn
                .prepare("SELECT id, display_name, notes, vcard_extra, updated_at FROM contacts")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let id: String = r.get(0)?;
                let extra: String = r.get(3)?;
                let data = json!({
                    "name": r.get::<_, String>(1)?,
                    "notes": r.get::<_, String>(2)?,
                    "extra": serde_json::from_str::<Value>(&extra).unwrap_or_else(|_| json!([])),
                    "addresses": addresses.remove(&id).unwrap_or_default(),
                    "groups": groups.remove(&id).unwrap_or_default(),
                });
                put(id, data, r.get(4)?);
            }
        }
        other => unreachable!("unknown kind {other}"),
    }
    Ok(out)
}

/// What this device last agreed with the folder: id → (item, applied).
fn read_base(conn: &Connection, kind: &str) -> Result<BTreeMap<String, (Entry, bool)>> {
    let mut st =
        conn.prepare("SELECT id, stamp, data, applied FROM device_sync_items WHERE kind = ?1")?;
    let mut rows = st.query([kind])?;
    let mut out = BTreeMap::new();
    while let Some(r) = rows.next()? {
        let data: Option<String> = r.get(2)?;
        out.insert(
            r.get(0)?,
            (
                Entry {
                    stamp: r.get(1)?,
                    data: data.and_then(|d| serde_json::from_str(&d).ok()),
                },
                r.get(3)?,
            ),
        );
    }
    Ok(out)
}

/// The state of this device for some kinds: the tables, with times taken
/// from the last agreed state where nothing changed. Also counts what
/// changed here since then.
fn local_state(conn: &Connection, kinds: &[&str], now: i64) -> Result<(Items, u64)> {
    let mut items = Items::new();
    let mut changed = 0;
    for kind in kinds {
        let current = read_kind(conn, kind)?;
        let base = read_base(conn, kind)?;
        let mut out = Kind::new();
        for (id, l) in &current {
            let e = match base.get(id) {
                // Content this program could not use stays as it came.
                Some((b, false)) => b.clone(),
                Some((b, true)) if b.data.as_ref() == Some(&l.data) => b.clone(),
                Some((b, true)) => {
                    changed += 1;
                    // The time of the change, and at least a second after
                    // the version it replaces. A change in the same second
                    // as that version gets the next second, not the time of
                    // this sync, which may be later than a change made
                    // meanwhile on another device. Only a time that cannot
                    // be right (before that version, or in the future)
                    // gives way to now.
                    let stamp = if l.updated_at >= b.stamp && l.updated_at <= now {
                        l.updated_at.max(b.stamp + 1)
                    } else {
                        now.max(b.stamp + 1)
                    };
                    Entry {
                        stamp,
                        data: Some(l.data.clone()),
                    }
                }
                None => {
                    if !l.untouched {
                        changed += 1;
                    }
                    Entry {
                        stamp: if l.untouched {
                            0
                        } else {
                            l.updated_at.min(now)
                        },
                        data: Some(l.data.clone()),
                    }
                }
            };
            out.insert(id.clone(), e);
        }
        for (id, (b, applied)) in &base {
            if current.contains_key(id) {
                continue;
            }
            if b.data.is_none() || !applied {
                out.insert(id.clone(), b.clone());
            } else {
                changed += 1;
                out.insert(
                    id.clone(),
                    Entry {
                        stamp: now.max(b.stamp + 1),
                        data: None,
                    },
                );
            }
        }
        items.insert((*kind).to_string(), out);
    }
    Ok((items, changed))
}

fn text<'a>(d: &'a Value, key: &str) -> Option<&'a str> {
    d.get(key).and_then(Value::as_str)
}

/// Write one item to the tables. `Ok(false)` when this program cannot use
/// the content (a newer program may have written something this one does
/// not know); database errors are errors.
fn upsert(conn: &Connection, kind: &str, id: &str, d: &Value, stamp: i64) -> Result<bool> {
    let position = d.get("position").and_then(Value::as_i64).unwrap_or(0);
    match kind {
        "box" => {
            let Some(name) = text(d, "name").map(str::trim) else {
                return Ok(false);
            };
            if name.is_empty() || name.eq_ignore_ascii_case("none") {
                return Ok(false);
            }
            let is_junk = id == crate::boxes::JUNK_BOX_ID;
            let flag = |key: &str, or: bool| d.get(key).and_then(Value::as_bool).unwrap_or(or);
            conn.execute(
                "INSERT INTO boxes (id, name, color, position, stay_until_read, notify, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
                 ON CONFLICT (id) DO UPDATE SET name = excluded.name, color = excluded.color,
                     position = excluded.position, stay_until_read = excluded.stay_until_read,
                     notify = excluded.notify, updated_at = excluded.updated_at",
                params![
                    id,
                    name,
                    text(d, "color"),
                    if is_junk { -1 } else { position.max(0) },
                    flag("stay_until_read", false),
                    flag("notify", true) && !is_junk,
                    stamp
                ],
            )?;
        }
        "tag" => {
            let (Some(name), Some(keyword)) = (text(d, "name").map(str::trim), text(d, "keyword"))
            else {
                return Ok(false);
            };
            if name.is_empty()
                || name.eq_ignore_ascii_case("none")
                || !crate::tags::is_valid_keyword(keyword)
            {
                return Ok(false);
            }
            let same: Option<bool> = conn
                .query_row(
                    "SELECT keyword = ?2 COLLATE NOCASE FROM tags WHERE id = ?1",
                    [id, keyword],
                    |r| r.get(0),
                )
                .optional()?;
            match same {
                // A tag's keyword never changes; another one is not ours to
                // interpret.
                Some(false) => return Ok(false),
                Some(true) => {
                    conn.execute(
                        "UPDATE tags SET name = ?2, color = ?3, position = ?4, keyword = ?5, updated_at = ?6 WHERE id = ?1",
                        params![id, name, text(d, "color"), position.max(0), keyword, stamp],
                    )?;
                }
                None => {
                    conn.execute(
                        "INSERT INTO tags (id, name, color, position, keyword, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                        params![id, name, text(d, "color"), position.max(0), keyword, stamp],
                    )?;
                    // Mail here may have the keyword already.
                    crate::tags::tag_mail_with_keyword(conn, id, keyword)?;
                }
            }
        }
        "rule" => {
            let (Some(query), Some(enabled)) =
                (text(d, "query"), d.get("enabled").and_then(Value::as_bool))
            else {
                return Ok(false);
            };
            if id == crate::rules::JUNK_RULE_ID {
                conn.execute(
                    "UPDATE rules SET enabled = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, enabled, stamp],
                )?;
                return Ok(true);
            }
            let target = text(d, "box");
            let tags = strings(d, "tags");
            let known: bool = conn.query_row(
                "SELECT (?1 IS NULL OR EXISTS (SELECT 1 FROM boxes WHERE id = ?1))
                    AND NOT EXISTS (SELECT 1 FROM json_each(?2) WHERE value NOT IN (SELECT id FROM tags))",
                params![target, json!(tags).to_string()],
                |r| r.get(0),
            )?;
            if !known
                || (target.is_none() && tags.is_empty())
                || crate::rules::check_rule_query(query).is_err()
            {
                return Ok(false);
            }
            conn.execute(
                "INSERT INTO rules (id, query, box_id, enabled, position, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
                 ON CONFLICT (id) DO UPDATE SET query = excluded.query, box_id = excluded.box_id,
                     enabled = excluded.enabled, position = excluded.position,
                     updated_at = excluded.updated_at",
                params![id, query, target, enabled, position.max(0), stamp],
            )?;
            conn.execute("DELETE FROM rule_tags WHERE rule_id = ?1", [id])?;
            for t in tags {
                conn.execute(
                    "INSERT OR IGNORE INTO rule_tags (rule_id, tag_id) VALUES (?1, ?2)",
                    params![id, t],
                )?;
            }
        }
        "view" => {
            let (Some(name), Some(target), Some(query), Some(layout)) = (
                text(d, "name"),
                text(d, "target"),
                text(d, "query"),
                d.get("layout").filter(|l| l.is_object()),
            ) else {
                return Ok(false);
            };
            if name.trim().is_empty()
                || !matches!(target, "messages" | "attachments")
                || crate::query::parse(query).is_err()
            {
                return Ok(false);
            }
            let (grouping, sort) = (text(d, "grouping"), text(d, "sort"));
            if let Some(builtin) = id.strip_prefix("builtin:") {
                // A built-in view this program does not have is not made.
                let n = conn.execute(
                    "UPDATE views SET name = ?2, target = ?3, query = ?4, grouping = ?5, sort = ?6,
                         layout = ?7, position = ?8, updated_at = ?9 WHERE builtin = ?1",
                    params![
                        builtin,
                        name,
                        target,
                        query,
                        grouping,
                        sort,
                        layout.to_string(),
                        position,
                        stamp
                    ],
                )?;
                return Ok(n > 0);
            }
            conn.execute(
                "INSERT INTO views (id, name, target, query, grouping, sort, layout, position, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
                 ON CONFLICT (id) DO UPDATE SET name = excluded.name, target = excluded.target,
                     query = excluded.query, grouping = excluded.grouping, sort = excluded.sort,
                     layout = excluded.layout, position = excluded.position, updated_at = excluded.updated_at
                 WHERE views.builtin IS NULL",
                params![id, name, target, query, grouping, sort, layout.to_string(), position, stamp],
            )?;
        }
        "contact_group" => {
            let Some(name) = text(d, "name").map(str::trim).filter(|n| !n.is_empty()) else {
                return Ok(false);
            };
            conn.execute(
                "INSERT INTO contact_groups (id, name, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)
                 ON CONFLICT (id) DO UPDATE SET name = excluded.name, updated_at = excluded.updated_at",
                params![id, name, stamp],
            )?;
        }
        "contact" => {
            let (Some(name), Some(notes), Some(extra), Some(addresses), Some(groups)) = (
                text(d, "name"),
                text(d, "notes"),
                d.get("extra").filter(|e| e.is_array()),
                d.get("addresses").and_then(Value::as_array),
                d.get("groups").and_then(Value::as_array),
            ) else {
                return Ok(false);
            };
            let mut list: Vec<(String, String)> = Vec::new();
            for a in addresses {
                let Some(Ok(address)) = text(a, "address").map(crate::contacts::normalize_address)
                else {
                    return Ok(false);
                };
                if !list.iter().any(|x| x.0 == address) {
                    list.push((address, text(a, "label").unwrap_or("").to_string()));
                }
            }
            if name.trim().is_empty() && list.is_empty() {
                return Ok(false);
            }
            conn.execute(
                "INSERT INTO contacts (id, display_name, notes, vcard_extra, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT (id) DO UPDATE SET display_name = excluded.display_name, notes = excluded.notes,
                     vcard_extra = excluded.vcard_extra, updated_at = excluded.updated_at",
                params![id, name.trim(), notes, extra.to_string(), stamp],
            )?;
            conn.execute("DELETE FROM contact_addresses WHERE contact_id = ?1", [id])?;
            for (i, (address, label)) in list.iter().enumerate() {
                conn.execute(
                    "INSERT INTO contact_addresses (contact_id, address, label, position) VALUES (?1, ?2, ?3, ?4)",
                    params![id, address, label, i as i64],
                )?;
            }
            conn.execute(
                "DELETE FROM contact_group_members WHERE contact_id = ?1",
                [id],
            )?;
            for g in groups.iter().filter_map(Value::as_str) {
                conn.execute(
                    "INSERT OR IGNORE INTO contact_group_members (group_id, contact_id)
                     SELECT id, ?2 FROM contact_groups WHERE id = ?1",
                    params![g, id],
                )?;
            }
        }
        other => unreachable!("unknown kind {other}"),
    }
    Ok(true)
}

fn delete(conn: &Connection, kind: &str, id: &str) -> Result<()> {
    let sql = match kind {
        // What the program makes itself is never deleted.
        "box" => "DELETE FROM boxes WHERE id = ?1 AND builtin IS NULL",
        "rule" => "DELETE FROM rules WHERE id = ?1 AND builtin IS NULL",
        "tag" => "DELETE FROM tags WHERE id = ?1",
        "view" => "DELETE FROM views WHERE id = ?1 AND builtin IS NULL",
        "contact_group" => "DELETE FROM contact_groups WHERE id = ?1",
        "contact" => "DELETE FROM contacts WHERE id = ?1",
        other => unreachable!("unknown kind {other}"),
    };
    conn.execute(sql, [id])?;
    Ok(())
}

#[derive(Default)]
struct Applied {
    changed: u64,
    not_applied: u64,
    /// Boxes or rules changed: the rules must run on the mail here.
    rules_changed: bool,
}

/// The live item that stands in for one that is deleted: with the same
/// keyword, or else the same name. Two devices that each made a box or tag
/// of one name end up with one of them, and the mail moves along.
fn stand_in<'a>(want: &'a Kind, gone: &Value) -> Option<&'a String> {
    ["keyword", "name"].iter().find_map(|key| {
        let value = gone.get(*key)?.as_str()?.trim().to_lowercase();
        live(want)
            .find(|(_, d)| text(d, key).is_some_and(|t| t.trim().to_lowercase() == value))
            .map(|(id, _)| id)
    })
}

/// Mail of a tag that is about to be deleted, to be given to its stand-in.
struct Moving {
    from: crate::tags::TagKey,
    to: String,
    tagged: Vec<i64>,
    removed: Vec<i64>,
}

/// Deal with the mail of a tag before the tag is deleted. With a stand-in,
/// remember the mail; without, the keyword goes from the mail, here and on
/// its servers.
fn leave_tag(conn: &Connection, id: &str, to: Option<&String>) -> Result<Option<Moving>> {
    let Some(from) = crate::tags::load_key(conn, id)? else {
        return Ok(None);
    };
    let ids = |table: &str| -> Result<Vec<i64>> {
        Ok(conn
            .prepare(&format!("SELECT message_id FROM {table} WHERE tag_id = ?1"))?
            .query_map([id], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?)
    };
    let tagged = ids("message_tags")?;
    match to {
        Some(to) => Ok(Some(Moving {
            to: to.clone(),
            tagged,
            removed: ids("tag_removals")?,
            from,
        })),
        None => {
            crate::tags::remove(conn, &from, &tagged, crate::tags::Origin::Undo)?;
            Ok(None)
        }
    }
}

/// Give the mail of a deleted tag to its stand-in.
fn arrive_tag(conn: &Connection, m: &Moving) -> Result<()> {
    let Some(to) = crate::tags::load_key(conn, &m.to)? else {
        return Ok(());
    };
    crate::tags::replace(conn, &m.from, &to, &m.tagged)?;
    crate::tags::mark_removed(conn, &to.id, &m.removed)
}

/// Make the tables equal to the joined state and remember that state.
fn apply(conn: &Connection, kinds: &[&str], merged: &Items) -> Result<Applied> {
    let mut out = Applied::default();
    let empty = Kind::new();
    for kind in kinds {
        let want = merged.get(*kind).unwrap_or(&empty);
        let current = read_kind(conn, kind)?;
        let mut unusable: BTreeSet<&String> = BTreeSet::new();
        let mut moving: Vec<Moving> = Vec::new();
        // Boxes are deleted after the new ones are made, so that mail can
        // move from one to the other; tags before, because two cannot have
        // the same keyword.
        let mut late: Vec<(&String, &String)> = Vec::new();
        for (id, e) in want {
            let Some(l) = current.get(id).filter(|_| e.data.is_none()) else {
                continue;
            };
            let to = stand_in(want, &l.data);
            match (*kind, to) {
                ("box", Some(to)) => late.push((id, to)),
                ("tag", to) => {
                    moving.extend(leave_tag(conn, id, to)?);
                    delete(conn, kind, id)?;
                }
                _ => delete(conn, kind, id)?,
            }
            out.changed += 1;
            out.rules_changed |= matches!(*kind, "box" | "rule");
        }
        let changes: Vec<(&String, &Value, i64)> = want
            .iter()
            .filter_map(|(id, e)| e.data.as_ref().map(|d| (id, d, e.stamp)))
            .filter(|(id, d, _)| current.get(*id).map(|l| &l.data) != Some(*d))
            .collect();
        if *kind == "contact_group" {
            // Group names are unique in the table: free the names that
            // are about to change hands before giving them out.
            for (id, _, _) in &changes {
                conn.execute(
                    "UPDATE contact_groups SET name = '\u{1}' || id WHERE id = ?1",
                    [id],
                )?;
            }
        }
        for (id, d, stamp) in changes {
            if upsert(conn, kind, id, d, stamp)? {
                out.changed += 1;
                out.rules_changed |= matches!(*kind, "box" | "rule");
            } else {
                out.not_applied += 1;
                unusable.insert(id);
            }
        }
        for (from, to) in late {
            conn.execute(
                "UPDATE box_messages SET box_id = ?2 WHERE box_id = ?1 AND EXISTS (SELECT 1 FROM boxes WHERE id = ?2)",
                [from, to],
            )?;
            delete(conn, kind, from)?;
        }
        for m in &moving {
            arrive_tag(conn, m)?;
        }
        if *kind == "contact_group" {
            // A group whose new content could not be used keeps its name.
            for id in &unusable {
                if let Some(l) = current.get(*id) {
                    conn.execute(
                        "UPDATE contact_groups SET name = ?2 WHERE id = ?1",
                        params![id, text(&l.data, "name")],
                    )?;
                }
            }
        }
        conn.execute("DELETE FROM device_sync_items WHERE kind = ?1", [kind])?;
        let mut st = conn.prepare_cached(
            "INSERT INTO device_sync_items (kind, id, stamp, data, applied) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (id, e) in want {
            st.execute(params![
                kind,
                id,
                e.stamp,
                e.data.as_ref().map(Value::to_string),
                !unusable.contains(id)
            ])?;
        }
    }
    Ok(out)
}

fn setting(conn: &Connection, key: &str) -> Result<Option<Value>> {
    let v: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(v.and_then(|v| serde_json::from_str(&v).ok()))
}

fn set_setting(conn: &Connection, key: &str, value: Option<&Value>) -> Result<()> {
    match value {
        Some(v) => conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, v.to_string()],
        )?,
        None => conn.execute("DELETE FROM settings WHERE key = ?1", [key])?,
    };
    Ok(())
}

/// Whether a folder is the settings folder: `Lalia-Settings` at the top
/// level or directly under INBOX.
pub(crate) fn is_settings_folder(path: &str, delimiter: Option<&str>) -> bool {
    if path == FOLDER {
        return true;
    }
    let Some(d) = delimiter.filter(|d| !d.is_empty()) else {
        return false;
    };
    path.strip_suffix(FOLDER)
        .and_then(|p| p.strip_suffix(d))
        .is_some_and(|p| p.eq_ignore_ascii_case("INBOX"))
}

fn build_message(snapshot: &Snapshot) -> Result<Vec<u8>> {
    let json = serde_json::to_vec(snapshot).expect("a snapshot encodes");
    MessageBuilder::new()
        .from(("Lalia", "lalia@lalia.invalid"))
        .subject(format!("Lalia settings: {} (do not delete)", snapshot.part))
        .message_id(format!("{}@lalia.invalid", uuid::Uuid::new_v4().simple()))
        .date(snapshot.written)
        .header(
            HEADER,
            mail_builder::headers::raw::Raw::new(format!(
                "{}; part={}",
                snapshot.format, snapshot.part
            )),
        )
        .text_body(
            "Lalia keeps your boxes, tags, filters, views and contacts the same on all your \
             devices with the messages in this folder. Please leave them alone: Lalia \
             replaces them itself.\r\n",
        )
        .attachment("application/json", ATTACHMENT, json)
        .write_to_vec()
        .map_err(|e| Error::io("build the settings message", e))
}

enum Parsed {
    /// Not one of ours, or damaged.
    Unknown,
    /// Written by a newer program.
    Newer,
    Snapshot(Snapshot),
}

fn parse_message(raw: &[u8]) -> Parsed {
    let Some(m) = MessageParser::default().parse(raw) else {
        return Parsed::Unknown;
    };
    if crate::mail::parse::raw_header(raw, HEADER).is_none() {
        return Parsed::Unknown;
    }
    let Some(v) = m
        .attachments()
        .find(|a| a.attachment_name() == Some(ATTACHMENT))
        .and_then(|a| serde_json::from_slice::<Value>(&a.decoded()).ok())
    else {
        return Parsed::Unknown;
    };
    match v.get("format").and_then(Value::as_u64) {
        Some(f) if f > FORMAT => Parsed::Newer,
        Some(_) => serde_json::from_value(v).map_or(Parsed::Unknown, Parsed::Snapshot),
        None => Parsed::Unknown,
    }
}

/// Find the settings folder, or make it.
async fn settings_folder(session: &mut Session) -> Result<String> {
    let names: Vec<async_imap::types::Name> = cmd("LIST", async {
        session.list(Some(""), Some("*")).await?.try_collect().await
    })
    .await?;
    let mut inbox_delimiter = None;
    for n in &names {
        let path = mutf7::decode(n.name()).unwrap_or_else(|| n.name().to_string());
        if is_settings_folder(&path, n.delimiter()) {
            return Ok(path);
        }
        if path.eq_ignore_ascii_case("INBOX") {
            inbox_delimiter = n.delimiter().map(String::from);
        }
    }
    if cmd("CREATE", session.create(FOLDER)).await.is_ok() {
        return Ok(FOLDER.to_string());
    }
    // Some servers keep every folder under INBOX.
    let path = format!("INBOX{}{FOLDER}", inbox_delimiter.as_deref().unwrap_or("."));
    cmd("CREATE", session.create(mutf7::encode(&path))).await?;
    Ok(path)
}

async fn all_uids(session: &mut Session) -> Result<Vec<u32>> {
    let mut uids: Vec<u32> = cmd("SEARCH", session.uid_search("ALL"))
        .await?
        .into_iter()
        .collect();
    uids.sort_unstable();
    Ok(uids)
}

impl Core {
    /// Whether sync between devices is on, and how the last run went.
    pub fn device_sync_status(&self) -> Result<DeviceSyncStatus> {
        let conn = self.db().conn();
        Ok(DeviceSyncStatus {
            account: setting(&conn, KEY_ACCOUNT)?.and_then(|v| v.as_str().map(String::from)),
            last_sync: setting(&conn, KEY_LAST)?.and_then(|v| v.as_i64()),
            last_error: setting(&conn, KEY_ERROR)?.and_then(|v| v.as_str().map(String::from)),
        })
    }

    /// Turn sync between devices on, through this account's server, or off
    /// (`None`). Turning it off leaves the folder on the server alone.
    pub fn set_device_sync_account(&self, account: Option<&str>) -> Result<DeviceSyncStatus> {
        let id = match account {
            Some(a) => {
                let account = self.get_account(a)?;
                if account.imap.is_none() {
                    return Err(Error::invalid(format!(
                        "account {} has no IMAP server",
                        account.name
                    )));
                }
                Some(account.id)
            }
            None => None,
        };
        {
            let conn = self.db().conn();
            let before = setting(&conn, KEY_ACCOUNT)?;
            let after = id.map(Value::String);
            if before != after {
                set_setting(&conn, KEY_ACCOUNT, after.as_ref())?;
                // Another server: nothing seen there yet.
                set_setting(&conn, KEY_SEEN, None)?;
                set_setting(&conn, KEY_ERROR, None)?;
            }
        }
        self.device_sync_status()
    }

    /// Sync boxes, tags, filters, views and contacts with the settings folder
    /// now, on a connection of its own. Waits for a mail sync that is
    /// running.
    pub async fn device_sync(&self) -> Result<DeviceSyncReport> {
        let _turn = self.sync_turn.lock().await;
        let Some(id) = self.device_sync_status()?.account else {
            return Err(Error::invalid("sync between devices is not turned on"));
        };
        let account = self.get_account(&id)?;
        match self.open_session(&account).await {
            Ok(mut session) => {
                let r = self.device_sync_on(&mut session).await;
                let _ = cmd("LOGOUT", session.logout()).await;
                r
            }
            Err(e) => {
                let r = Err(e);
                self.device_sync_done(&r)?;
                r
            }
        }
    }

    /// Sync with the settings folder on an open session, and note how it
    /// went.
    pub(crate) async fn device_sync_on(&self, session: &mut Session) -> Result<DeviceSyncReport> {
        let r = self.device_sync_run(session).await;
        self.device_sync_done(&r)?;
        r
    }

    fn device_sync_done(&self, r: &Result<DeviceSyncReport>) -> Result<()> {
        let conn = self.db().conn();
        match r {
            Ok(_) => {
                set_setting(&conn, KEY_LAST, Some(&json!(crate::time::now())))?;
                set_setting(&conn, KEY_ERROR, None)
            }
            Err(e) => set_setting(&conn, KEY_ERROR, Some(&json!(e.to_string()))),
        }
    }

    fn device_id(&self) -> Result<String> {
        let conn = self.db().conn();
        if let Some(id) = setting(&conn, KEY_DEVICE)?.and_then(|v| v.as_str().map(String::from)) {
            return Ok(id);
        }
        let id = uuid::Uuid::new_v4().to_string();
        set_setting(&conn, KEY_DEVICE, Some(&json!(id)))?;
        Ok(id)
    }

    async fn device_sync_run(&self, session: &mut Session) -> Result<DeviceSyncReport> {
        let folder = settings_folder(session).await?;
        let mailbox = cmd("SELECT", session.select(mutf7::encode(&folder))).await?;
        let uids = all_uids(session).await?;
        let seen = json!({ "uidvalidity": mailbox.uid_validity, "uids": uids });
        let all_kinds: Vec<&str> = PARTS.iter().flat_map(|p| p.1.iter().copied()).collect();

        // Nothing new on the server and nothing changed here: done.
        {
            let conn = self.db().conn();
            if setting(&conn, KEY_SEEN)?.as_ref() == Some(&seen)
                && local_state(&conn, &all_kinds, crate::time::now())?.1 == 0
            {
                return Ok(DeviceSyncReport::default());
            }
        }

        // Read what the folder holds.
        let mut remote: Vec<(u32, Snapshot)> = Vec::new();
        // Messages in an older format say nothing this program uses. They
        // are replaced at the next write.
        let mut outdated: Vec<(u32, String)> = Vec::new();
        if !uids.is_empty() {
            let set = uid_set(&uids);
            let fetched: Vec<async_imap::types::Fetch> = cmd("FETCH", async {
                session
                    .uid_fetch(&set, "(UID BODY.PEEK[])")
                    .await?
                    .try_collect()
                    .await
            })
            .await?;
            for f in &fetched {
                let (Some(uid), Some(body)) = (f.uid, f.body()) else {
                    continue;
                };
                match parse_message(body) {
                    Parsed::Snapshot(s) if s.format < format_of(&s.part) => {
                        outdated.push((uid, s.part));
                    }
                    Parsed::Snapshot(s) => remote.push((uid, s)),
                    Parsed::Unknown => {}
                    Parsed::Newer => {
                        return Err(Error::invalid(
                            "the settings on the server were written by a newer Lalia; update Lalia on this device",
                        ));
                    }
                }
            }
        }

        // Join, apply and remember, in one transaction.
        let device = self.device_id()?;
        let now = crate::time::now();
        let mut report = DeviceSyncReport::default();
        let mut uploads: Vec<(Snapshot, Vec<u32>)> = Vec::new();
        let mut rules_changed = false;
        {
            let mut conn = self.db().conn();
            let tx = conn.transaction()?;
            for (part, kinds) in PARTS {
                let (mut merged, changed_here) = local_state(&tx, kinds, now)?;
                report.sent += changed_here;
                let theirs: Vec<&(u32, Snapshot)> =
                    remote.iter().filter(|(_, s)| s.part == *part).collect();
                for (_, s) in &theirs {
                    // Only the kinds this part is made of.
                    let known: Items = s
                        .items
                        .iter()
                        .filter(|(k, _)| kinds.contains(&k.as_str()))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    join(&mut merged, &known);
                }
                report.merged += normalize(&mut merged);
                let applied = apply(&tx, kinds, &merged)?;
                report.received += applied.changed;
                report.not_applied += applied.not_applied;
                rules_changed |= applied.rules_changed;
                let old: Vec<u32> = outdated
                    .iter()
                    .filter(|(_, p)| p == part)
                    .map(|(uid, _)| *uid)
                    .collect();
                let same = theirs.len() == 1 && theirs[0].1.items == merged && old.is_empty();
                if !same {
                    uploads.push((
                        Snapshot {
                            format: format_of(part),
                            part: (*part).to_string(),
                            device: device.clone(),
                            written: now,
                            items: merged,
                        },
                        theirs.iter().map(|(uid, _)| *uid).chain(old).collect(),
                    ));
                }
            }
            if !uploads.is_empty() {
                // Until the new messages are on the server, the next sync
                // must look again.
                set_setting(&tx, KEY_SEEN, None)?;
            }
            if rules_changed {
                report.rule_additions = crate::rules::apply_boxes(&tx)?.boxes.values().sum();
            }
            tx.commit()?;
        }

        // Write what changed, then remove what it replaces.
        if !uploads.is_empty() {
            let mut old: Vec<u32> = Vec::new();
            for (snapshot, replaces) in &uploads {
                let raw = build_message(snapshot)?;
                cmd(
                    "APPEND",
                    session.append(mutf7::encode(&folder), Some("(\\Seen)"), None, &raw),
                )
                .await?;
                old.extend(replaces);
            }
            if !old.is_empty() {
                let set = uid_set(&old);
                cmd("STORE", async {
                    let _: Vec<async_imap::types::Fetch> = session
                        .uid_store(&set, "+FLAGS.SILENT (\\Deleted)")
                        .await?
                        .try_collect()
                        .await?;
                    Ok(())
                })
                .await?;
                cmd("EXPUNGE", async {
                    let _: Vec<u32> = session.expunge().await?.try_collect().await?;
                    Ok(())
                })
                .await?;
            }
            report.uploaded = true;
        }
        let uids = all_uids(session).await?;
        let seen = json!({ "uidvalidity": mailbox.uid_validity, "uids": uids });
        set_setting(&self.db().conn(), KEY_SEEN, Some(&seen))?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(stamp: i64, data: Option<Value>) -> Entry {
        Entry { stamp, data }
    }

    fn items(kind: &str, list: &[(&str, Entry)]) -> Items {
        let mut i = Items::new();
        i.insert(
            kind.to_string(),
            list.iter()
                .map(|(id, e)| ((*id).to_string(), e.clone()))
                .collect(),
        );
        i
    }

    #[test]
    fn canonical_text_ignores_key_order() {
        let a: Value = serde_json::from_str(r#"{"b":[1,{"y":null,"x":"é"}],"a":true}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"a":true,"b":[1,{"x":"é","y":null}]}"#).unwrap();
        assert_eq!(canonical(&a), canonical(&b));
        assert_eq!(canonical(&a), r#"{"a":true,"b":[1,{"x":"é","y":null}]}"#);
    }

    #[test]
    fn the_newest_change_wins_in_any_order() {
        let a = items(
            "box",
            &[
                ("1", entry(10, Some(json!({"name": "old"})))),
                ("2", entry(10, Some(json!({"name": "kept"})))),
                ("3", entry(30, None)),
                ("4", entry(5, Some(json!({"name": "b"})))),
            ],
        );
        let b = items(
            "box",
            &[
                ("1", entry(20, Some(json!({"name": "new"})))),
                ("2", entry(10, None)),
                ("3", entry(20, Some(json!({"name": "gone"})))),
                ("4", entry(5, Some(json!({"name": "a"})))),
                ("5", entry(1, Some(json!({"name": "only here"})))),
            ],
        );
        let mut ab = a.clone();
        join(&mut ab, &b);
        let mut ba = b.clone();
        join(&mut ba, &a);
        assert_eq!(ab, ba);
        let c = &ab["box"];
        assert_eq!(c["1"].data, Some(json!({"name": "new"})));
        // The same second: the item stays, the deletion loses.
        assert_eq!(c["2"].data, Some(json!({"name": "kept"})));
        assert_eq!(c["3"].data, None);
        // The same second, different content: the one that sorts last.
        assert_eq!(c["4"].data, Some(json!({"name": "b"})));
        assert!(c.contains_key("5"));
        // Joining again changes nothing.
        let mut again = ab.clone();
        join(&mut again, &a);
        join(&mut again, &b);
        assert_eq!(again, ab);
    }

    #[test]
    fn same_names_become_one() {
        let named = |stamp: i64, name: &str| entry(stamp, Some(json!({ "name": name })));
        let tag =
            |name: &str, keyword: &str| entry(5, Some(json!({ "name": name, "keyword": keyword })));
        let rule = |b: Option<&str>, tags: &[&str]| {
            entry(
                3,
                Some(json!({ "box": b, "tags": tags, "query": "from:x" })),
            )
        };
        let mut i = items(
            "box",
            &[
                ("b", named(10, "Family")),
                ("a", named(20, "family")),
                ("c", named(5, "Work")),
                ("d", entry(7, None)),
            ],
        );
        i.extend(items(
            "tag",
            &[
                // u and v share a keyword. (w only has the name of v, which goes.)
                ("w", tag("Later", "later_2")),
                ("v", tag("Later", "later")),
                ("u", tag("Soon", "LATER")),
                ("x", tag("Read", "read")),
                ("y", entry(7, None)),
            ],
        ));
        i.extend(items(
            "rule",
            &[
                ("r1", rule(Some("b"), &[])),
                ("r2", rule(Some("c"), &["x"])),
                ("r3", rule(Some("d"), &[])),
                ("r4", rule(Some("d"), &["v", "x"])),
                ("r5", rule(None, &["y"])),
            ],
        ));
        let n = normalize(&mut i);
        assert_eq!(n, 2);
        assert_eq!(i["box"]["b"], entry(11, None));
        assert!(i["box"]["a"].data.is_some());
        assert_eq!(alive(&i, "tag"), ["u", "w", "x"].map(String::from).into());
        // The rule of the merged box moved, the rule of the deleted box is
        // deleted unless it has tags.
        let content = |r: &str| {
            i["rule"][r]
                .data
                .clone()
                .map(|d| (d["box"].clone(), d["tags"].clone()))
        };
        assert_eq!(content("r1"), Some((json!("a"), json!([]))));
        assert_eq!(i["rule"]["r1"].stamp, 4);
        assert_eq!(i["rule"]["r2"].stamp, 3);
        assert_eq!(i["rule"]["r3"], entry(4, None));
        assert_eq!(content("r4"), Some((Value::Null, json!(["u", "x"]))));
        assert_eq!(i["rule"]["r5"], entry(4, None));
        // Settled: a second pass changes nothing.
        let before = i.clone();
        assert_eq!(normalize(&mut i), 0);
        assert_eq!(i, before);
    }

    #[test]
    fn group_merges_reach_the_contacts() {
        let mut i = items(
            "contact_group",
            &[
                ("g2", entry(1, Some(json!({"name": "Choir"})))),
                ("g1", entry(1, Some(json!({"name": "choir"})))),
                ("g3", entry(9, None)),
            ],
        );
        i.extend(items(
            "contact",
            &[
                (
                    "c1",
                    entry(2, Some(json!({"name": "A", "groups": ["g2", "g3"]}))),
                ),
                ("c2", entry(2, Some(json!({"name": "B", "groups": ["g1"]})))),
            ],
        ));
        normalize(&mut i);
        assert_eq!(
            i["contact"]["c1"],
            entry(3, Some(json!({"name": "A", "groups": ["g1"]})))
        );
        assert_eq!(i["contact"]["c2"].stamp, 2);
    }

    #[test]
    fn a_change_gets_the_time_it_was_made() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let conn = db.conn();
        let row = |name: &str, updated: i64| {
            conn.execute(
                "INSERT OR REPLACE INTO contact_groups (id, name, created_at, updated_at) VALUES ('g', ?1, 0, ?2)",
                params![name, updated],
            )
            .unwrap();
        };
        let base = |stamp: i64| {
            conn.execute(
                "INSERT OR REPLACE INTO device_sync_items (kind, id, stamp, data) VALUES ('contact_group', 'g', ?1, '{\"name\":\"Old\"}')",
                [stamp],
            )
            .unwrap();
        };
        let stamp = |now: i64| {
            let (items, changed) = local_state(&conn, &["contact_group"], now).unwrap();
            assert_eq!(changed, 1);
            items["contact_group"]["g"].stamp
        };
        base(100);
        // Changed later than the agreed version: that time.
        row("New", 150);
        assert_eq!(stamp(1000), 150);
        // In the same second: the next one, not the time of the sync.
        row("New", 100);
        assert_eq!(stamp(1000), 101);
        // A time that cannot be right gives way to now.
        row("New", 90);
        assert_eq!(stamp(1000), 1000);
        row("New", 5000);
        assert_eq!(stamp(1000), 1000);
        // Unchanged: the agreed version, not counted.
        row("Old", 300);
        let (items, changed) = local_state(&conn, &["contact_group"], 1000).unwrap();
        assert_eq!((changed, items["contact_group"]["g"].stamp), (0, 100));
    }

    #[test]
    fn folder_names() {
        assert!(is_settings_folder("Lalia-Settings", Some("/")));
        assert!(is_settings_folder("Lalia-Settings", None));
        assert!(is_settings_folder("INBOX.Lalia-Settings", Some(".")));
        assert!(is_settings_folder("inbox/Lalia-Settings", Some("/")));
        assert!(!is_settings_folder("Work/Lalia-Settings", Some("/")));
        assert!(!is_settings_folder("Lalia-Settings-old", Some("/")));
        assert!(!is_settings_folder("Lalia", Some("/")));
    }

    #[test]
    fn a_message_round_trip() {
        let s = Snapshot {
            format: FORMAT,
            part: "organizing".into(),
            device: "d".into(),
            written: 1_800_000_000,
            items: items(
                "box",
                &[
                    (
                        "1",
                        entry(10, Some(json!({"name": "Blåbær ✓", "position": 3}))),
                    ),
                    ("2", entry(11, None)),
                ],
            ),
        };
        let raw = build_message(&s).unwrap();
        let Parsed::Snapshot(back) = parse_message(&raw) else {
            panic!("not read back");
        };
        assert_eq!(back.items, s.items);
        assert_eq!(back.part, "organizing");
        // Other mail and newer formats are told apart.
        assert!(matches!(
            parse_message(b"Subject: hello\r\n\r\nhi\r\n"),
            Parsed::Unknown
        ));
        let newer = build_message(&Snapshot {
            format: FORMAT + 1,
            ..s
        })
        .unwrap();
        assert!(matches!(parse_message(&newer), Parsed::Newer));
    }
}
