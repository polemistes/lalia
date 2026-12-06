// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Categories, rules, views and contacts kept in step between devices,
//! through a folder on the user's own IMAP account (PLAN.md, M6).
//!
//! The folder holds one message per part ("organizing": categories, rules
//! and views; "contacts": contacts and groups). A message carries the whole
//! state of its part: every item with its content and the time it was last
//! changed, and a marker for every deleted item. A device joins that state
//! with its own, item by item: the newest change wins, and equal times are
//! settled by comparing content, so all devices arrive at the same result
//! in whatever order they sync.
//!
//! To know what changed here, the device keeps what it last agreed with
//! the folder in `device_sync_items` and compares its tables with that.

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
/// number are left alone. Format 2: a rule can say `"notify": false`.
const FORMAT: u64 = 2;

/// The format a snapshot needs: the oldest that can say what is in it, so
/// that a device with an older program is shut out only by content it
/// would lose.
fn format_of(items: &Items) -> u64 {
    let quiet_rule = items.get("rule").is_some_and(|rules| {
        live(rules).any(|(_, d)| d.get("notify").and_then(Value::as_bool) == Some(false))
    });
    if quiet_rule { 2 } else { 1 }
}
const HEADER: &str = "X-Lalia-Settings";
const ATTACHMENT: &str = "lalia-settings.json";

/// The parts and the kinds of item in each, in the order they are applied
/// (a rule needs its category, a contact its groups).
const PARTS: &[(&str, &[&str])] = &[
    ("organizing", &["category", "rule", "view"]),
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
    /// Categories or groups with the same name that were made one.
    pub merged: u64,
    /// Items from another device that this program could not use. They
    /// are kept in the folder untouched.
    pub not_applied: u64,
    /// Messages put in categories by rules that arrived.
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
    let mut by_name: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (id, d) in live(kind) {
        if let Some(name) = d.get("name").and_then(Value::as_str) {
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

/// Settle what joining can leave inconsistent, the same way on every
/// device: one category or group per name, no rule without its category,
/// no membership of a group that is gone. Returns category merges
/// (loser → survivor) and how many items were merged.
fn normalize(items: &mut Items) -> (BTreeMap<String, String>, u64) {
    let mut category_merges = BTreeMap::new();
    let mut merged = 0;
    if let Some(cats) = items.get_mut("category") {
        category_merges = dedupe_by_name(cats);
        merged += category_merges.len() as u64;
        let alive: BTreeSet<String> = live(cats).map(|(id, _)| id.clone()).collect();
        if let Some(rules) = items.get_mut("rule") {
            for e in rules.values_mut() {
                let Some(d) = e.data.as_mut() else { continue };
                let cat = d
                    .get("category")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(to) = category_merges.get(&cat) {
                    d["category"] = json!(to);
                    e.stamp += 1;
                } else if !alive.contains(&cat) {
                    e.data = None;
                    e.stamp += 1;
                }
            }
        }
    } else if let Some(rules) = items.get_mut("rule") {
        for e in rules.values_mut().filter(|e| e.data.is_some()) {
            e.data = None;
            e.stamp += 1;
        }
    }
    let group_merges = items
        .get_mut("contact_group")
        .map(dedupe_by_name)
        .unwrap_or_default();
    merged += group_merges.len() as u64;
    let alive: BTreeSet<String> = items
        .get("contact_group")
        .map(|g| live(g).map(|(id, _)| id.clone()).collect())
        .unwrap_or_default();
    if let Some(contacts) = items.get_mut("contact") {
        for e in contacts.values_mut() {
            let Some(d) = e.data.as_mut() else { continue };
            let before: Vec<String> = d
                .get("groups")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let after: BTreeSet<String> = before
                .iter()
                .map(|g| group_merges.get(g).unwrap_or(g).clone())
                .filter(|g| alive.contains(g))
                .collect();
            let after: Vec<String> = after.into_iter().collect();
            if after != before {
                d["groups"] = json!(after);
                e.stamp += 1;
            }
        }
    }
    (category_merges, merged)
}

/// An item as it is in the tables now.
struct Local {
    data: Value,
    /// For choosing the time of a change made here.
    updated_at: i64,
    /// A built-in view nobody has changed: it must not win over what
    /// another device has done with the same view.
    untouched_builtin: bool,
}

fn read_kind(conn: &Connection, kind: &str) -> Result<BTreeMap<String, Local>> {
    let mut out = BTreeMap::new();
    let mut put = |id: String, data: Value, updated_at: i64| {
        out.insert(
            id,
            Local {
                data,
                updated_at,
                untouched_builtin: false,
            },
        );
    };
    match kind {
        "category" => {
            let mut st = conn.prepare(
                "SELECT id, name, color, inbox_policy, position, updated_at FROM categories",
            )?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                put(
                    r.get(0)?,
                    json!({
                        "name": r.get::<_, String>(1)?,
                        "color": r.get::<_, Option<String>>(2)?,
                        "inbox_policy": r.get::<_, String>(3)?,
                        "position": r.get::<_, i64>(4)?,
                    }),
                    r.get(5)?,
                );
            }
        }
        "rule" => {
            let mut st = conn.prepare(
                "SELECT id, category_id, query, enabled, position, updated_at, notify FROM rules",
            )?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let mut data = json!({
                    "category": r.get::<_, String>(1)?,
                    "query": r.get::<_, String>(2)?,
                    "enabled": r.get::<_, bool>(3)?,
                    "position": r.get::<_, i64>(4)?,
                });
                // Only when it is off, so that rules written before there
                // was such a setting stay as they were.
                if !r.get::<_, bool>(6)? {
                    data["notify"] = json!(false);
                }
                put(r.get(0)?, data, r.get(5)?);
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
                        untouched_builtin: builtin.is_some() && created == updated,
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
                    if !l.untouched_builtin {
                        changed += 1;
                    }
                    Entry {
                        stamp: if l.untouched_builtin {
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
        "category" => {
            let (Some(name), Some(policy)) = (text(d, "name"), text(d, "inbox_policy")) else {
                return Ok(false);
            };
            let name = name.trim();
            if name.is_empty()
                || name.eq_ignore_ascii_case("none")
                || !matches!(policy, "until_read" | "always" | "never")
            {
                return Ok(false);
            }
            conn.execute(
                "INSERT INTO categories (id, name, color, inbox_policy, position, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
                 ON CONFLICT (id) DO UPDATE SET name = excluded.name, color = excluded.color,
                     inbox_policy = excluded.inbox_policy, position = excluded.position,
                     updated_at = excluded.updated_at",
                params![id, name, text(d, "color"), policy, position, stamp],
            )?;
        }
        "rule" => {
            let (Some(cat), Some(query), Some(enabled)) = (
                text(d, "category"),
                text(d, "query"),
                d.get("enabled").and_then(Value::as_bool),
            ) else {
                return Ok(false);
            };
            let known: Option<i64> = conn
                .query_row("SELECT 1 FROM categories WHERE id = ?1", [cat], |r| {
                    r.get(0)
                })
                .optional()?;
            if known.is_none() || crate::categories::check_rule_query(query).is_err() {
                return Ok(false);
            }
            conn.execute(
                "INSERT INTO rules (id, category_id, query, enabled, position, created_at, updated_at, notify)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7)
                 ON CONFLICT (id) DO UPDATE SET category_id = excluded.category_id, query = excluded.query,
                     enabled = excluded.enabled, position = excluded.position,
                     updated_at = excluded.updated_at, notify = excluded.notify",
                params![
                    id,
                    cat,
                    query,
                    enabled,
                    position,
                    stamp,
                    d.get("notify").and_then(Value::as_bool).unwrap_or(true)
                ],
            )?;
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
        "category" => "DELETE FROM categories WHERE id = ?1",
        "rule" => "DELETE FROM rules WHERE id = ?1",
        // Built-in views are never deleted.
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
    /// Categories or rules changed: the rules must run on the mail here.
    rules_changed: bool,
}

/// Make the tables equal to the joined state and remember that state.
fn apply(
    conn: &Connection,
    kinds: &[&str],
    merged: &Items,
    category_merges: &BTreeMap<String, String>,
) -> Result<Applied> {
    let mut out = Applied::default();
    // Mail in a category that was made one with another moves along.
    for (from, to) in category_merges {
        for table in ["message_categories", "category_exclusions"] {
            conn.execute(
                &format!("UPDATE OR IGNORE {table} SET category_id = ?2 WHERE category_id = ?1"),
                [from, to],
            )?;
        }
    }
    let empty = Kind::new();
    for kind in kinds {
        let want = merged.get(*kind).unwrap_or(&empty);
        let current = read_kind(conn, kind)?;
        let mut unusable: BTreeSet<&String> = BTreeSet::new();
        for (id, e) in want {
            if e.data.is_none() && current.contains_key(id) {
                delete(conn, kind, id)?;
                out.changed += 1;
                out.rules_changed |= matches!(*kind, "category" | "rule");
            }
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
                out.rules_changed |= matches!(*kind, "category" | "rule");
            } else {
                out.not_applied += 1;
                unusable.insert(id);
            }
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
            "Lalia keeps your categories, rules, views and contacts the same on all your \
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

    /// Sync categories, rules, views and contacts with the settings folder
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
                let (category_merges, merged_count) = normalize(&mut merged);
                report.merged += merged_count;
                let applied = apply(&tx, kinds, &merged, &category_merges)?;
                report.received += applied.changed;
                report.not_applied += applied.not_applied;
                rules_changed |= applied.rules_changed;
                let same = theirs.len() == 1 && theirs[0].1.items == merged;
                if !same {
                    uploads.push((
                        Snapshot {
                            format: format_of(&merged),
                            part: (*part).to_string(),
                            device: device.clone(),
                            written: now,
                            items: merged,
                        },
                        theirs.iter().map(|(uid, _)| *uid).collect(),
                    ));
                }
            }
            if !uploads.is_empty() {
                // Until the new messages are on the server, the next sync
                // must look again.
                set_setting(&tx, KEY_SEEN, None)?;
            }
            if rules_changed {
                report.rule_additions = crate::categories::apply_rules(&tx, None, None)?
                    .iter()
                    .map(|c| c.1)
                    .sum();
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
            "category",
            &[
                ("1", entry(10, Some(json!({"name": "old"})))),
                ("2", entry(10, Some(json!({"name": "kept"})))),
                ("3", entry(30, None)),
                ("4", entry(5, Some(json!({"name": "b"})))),
            ],
        );
        let b = items(
            "category",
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
        let c = &ab["category"];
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
        let mut i = items(
            "category",
            &[
                ("b", entry(10, Some(json!({"name": "Family"})))),
                ("a", entry(20, Some(json!({"name": "family"})))),
                ("c", entry(5, Some(json!({"name": "Work"})))),
                ("d", entry(7, None)),
            ],
        );
        i.extend(items(
            "rule",
            &[
                (
                    "r1",
                    entry(3, Some(json!({"category": "b", "query": "from:x"}))),
                ),
                (
                    "r2",
                    entry(3, Some(json!({"category": "c", "query": "from:y"}))),
                ),
                (
                    "r3",
                    entry(3, Some(json!({"category": "d", "query": "from:z"}))),
                ),
            ],
        ));
        let (merges, n) = normalize(&mut i);
        assert_eq!(n, 1);
        assert_eq!(merges.get("b").map(String::as_str), Some("a"));
        assert_eq!(i["category"]["b"], entry(11, None));
        assert!(i["category"]["a"].data.is_some());
        // The rule of the merged category moved, the rule of the deleted
        // category is deleted.
        assert_eq!(
            i["rule"]["r1"],
            entry(4, Some(json!({"category": "a", "query": "from:x"})))
        );
        assert_eq!(i["rule"]["r2"].stamp, 3);
        assert_eq!(i["rule"]["r3"], entry(4, None));
        // Settled: a second pass changes nothing.
        let before = i.clone();
        assert_eq!(normalize(&mut i).1, 0);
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
                "category",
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
