// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Tags: marks on messages, as many as wanted on each.
//!
//! A tag is written to servers as an IMAP keyword, so it follows the mail
//! to other devices and other programs. Every change of a message's tags
//! goes through [`add`] or [`remove`], which also queue the keyword change
//! for the server copies. `message_keywords` holds the keywords of all
//! mail, those that stand for tags included.
//!
//! A tag the user takes off a message, here or in another program, is
//! remembered, so that filters do not put it back.

use std::collections::{BTreeMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::mail::mutf7;
use crate::sync::queue_flags;
use crate::{Core, Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Tag {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    pub position: i64,
    /// The IMAP keyword that stands for the tag on servers. Set when the
    /// tag is made; renaming the tag does not change it.
    pub keyword: String,
    /// Messages with the tag, not counting the trash.
    pub total: u64,
    pub unread: u64,
}

/// A tag to create (no id) or change (with id).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TagInput {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub color: Option<String>,
}

/// A tag on a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TagMark {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
}

/// What deleting a tag did, or would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TagDeletion {
    pub dry_run: bool,
    /// Messages that lose the tag, those in the trash included.
    pub messages: u64,
    /// Copies on servers that lose its keyword.
    pub server_copies: u64,
    /// Filters that did nothing but add this tag, and go with it.
    pub filters: u64,
}

/// A keyword found in mail that is neither a tag nor one that programs use
/// among themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UnknownKeyword {
    pub keyword: String,
    /// Messages with it, not counting the trash.
    pub messages: u64,
}

/// Where a change of a message's tags comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    /// The user, here.
    Hand,
    Rule,
    /// A server copy, changed by another program or device.
    Server,
    /// Undo of a bulk action.
    Undo,
}

/// What the functions here need to know about a tag.
#[derive(Debug, Clone)]
pub(crate) struct TagKey {
    pub id: String,
    pub keyword: String,
}

/// Thunderbird's five labels: keyword, id (the same on every device), name
/// and colour as Thunderbird has them.
const LABELS: &[(&str, &str, &str, &str)] = &[
    (
        "$label1",
        "6c616c69-6100-4000-8000-000000000001",
        "Important",
        "#ff0000",
    ),
    (
        "$label2",
        "6c616c69-6100-4000-8000-000000000002",
        "Work",
        "#ff9900",
    ),
    (
        "$label3",
        "6c616c69-6100-4000-8000-000000000003",
        "Personal",
        "#009900",
    ),
    (
        "$label4",
        "6c616c69-6100-4000-8000-000000000004",
        "To Do",
        "#3333ff",
    ),
    (
        "$label5",
        "6c616c69-6100-4000-8000-000000000005",
        "Later",
        "#993399",
    ),
];

/// Keywords that mail programs and servers use among themselves (the IANA
/// registry of IMAP keywords and a few in wide use). They say something
/// about the message or its handling; nobody chose them as tags.
const SYSTEM_KEYWORDS: &[&str] = &[
    "$autojunk",
    "$canunsubscribe",
    "$followed",
    "$forwarded",
    "$hasattachment",
    "$hasmemo",
    "$hasnoattachment",
    "$imported",
    "$istrusted",
    "$junk",
    "$mailflagbit0",
    "$mailflagbit1",
    "$mailflagbit2",
    "$maskedemail",
    "$mdnsent",
    "$memo",
    "$muted",
    "$new",
    "$notify",
    "$notjunk",
    "$phishing",
    "$recent",
    "$submitpending",
    "$submitted",
    "$unsubscribed",
    "forwarded",
    "junk",
    "junkrecorded",
    "nonjunk",
    "notjunk",
    "redirected",
];

/// Whether a tag id is that of one of Thunderbird's labels, which the
/// program makes itself.
pub(crate) fn is_label(id: &str) -> bool {
    LABELS.iter().any(|l| l.1 == id)
}

/// Whether a server would accept this as a keyword.
pub(crate) fn is_valid_keyword(keyword: &str) -> bool {
    !keyword.is_empty()
        && keyword
            .chars()
            .all(|c| c.is_ascii_graphic() && !"(){%*<>\\\"]".contains(c))
}

pub(crate) fn is_system_keyword(keyword: &str) -> bool {
    let k = keyword.to_ascii_lowercase();
    SYSTEM_KEYWORDS.contains(&k.as_str())
}

/// The keyword for a tag's name, in the form Thunderbird uses: lower case,
/// characters an IMAP keyword cannot have replaced by `_`, and letters
/// other than ASCII in modified UTF-7.
pub(crate) fn keyword_for(name: &str) -> String {
    let safe: String = name
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_control() || " ()/{%*<>\\\"]".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    mutf7::encode(&safe)
}

/// A name for a tag made from a keyword: `_` as a space, modified UTF-7
/// decoded.
fn name_for(keyword: &str) -> String {
    let text = mutf7::decode(keyword).unwrap_or_else(|| keyword.to_string());
    let text = text.replace('_', " ");
    let text = text.trim();
    if text.is_empty() {
        keyword.to_string()
    } else {
        text.to_string()
    }
}

fn ids_json(ids: &[i64]) -> String {
    serde_json::to_string(ids).expect("ids encode")
}

/// A tag by id.
pub(crate) fn load_key(conn: &Connection, id: &str) -> Result<Option<TagKey>> {
    Ok(conn
        .prepare_cached("SELECT id, keyword FROM tags WHERE id = ?1")?
        .query_row([id], |r| {
            Ok(TagKey {
                id: r.get(0)?,
                keyword: r.get(1)?,
            })
        })
        .optional()?)
}

/// A tag by id, or by name (ignoring case).
pub(crate) fn load(conn: &Connection, id_or_name: &str) -> Result<TagKey> {
    conn.query_row(
        "SELECT id, keyword FROM tags WHERE id = ?1 OR ulower(name) = ulower(?1) ORDER BY id = ?1 DESC LIMIT 1",
        [id_or_name],
        |r| {
            Ok(TagKey {
                id: r.get(0)?,
                keyword: r.get(1)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| Error::not_found(format!("no tag '{id_or_name}'")))
}

/// Copies of messages on servers, in folders that take keywords: those
/// that a tag change on the messages changes.
pub(crate) fn server_copies(conn: &Connection, ids: &[i64]) -> Result<u64> {
    let n: i64 = conn
        .prepare_cached(
            "SELECT count(*) FROM locations l JOIN folders f ON f.id = l.folder_id
             WHERE f.takes_keywords = 1 AND l.message_id IN (SELECT value FROM json_each(?1))",
        )?
        .query_row([ids_json(ids)], |r| r.get(0))?;
    Ok(n as u64)
}

/// Queue the keyword change on the messages' server copies. A change that
/// came from a server is only passed on to copies that differ.
fn queue(
    conn: &Connection,
    tag: &TagKey,
    changed: &[i64],
    adding: bool,
    origin: Origin,
) -> Result<()> {
    let differ: Vec<i64>;
    let ids = if origin == Origin::Server {
        differ = conn
            .prepare_cached(
                "SELECT DISTINCT l.message_id FROM locations l
                 WHERE l.message_id IN (SELECT value FROM json_each(?1))
                   AND (instr(' ' || lower(coalesce(l.flags, '')) || ' ', ' ' || lower(?2) || ' ') > 0) != ?3",
            )?
            .query_map(params![ids_json(changed), tag.keyword, adding], |r| {
                r.get(0)
            })?
            .collect::<std::result::Result<_, _>>()?;
        &differ
    } else {
        changed
    };
    let keyword = [tag.keyword.as_str()];
    if adding {
        queue_flags(conn, ids, &keyword, &[])
    } else {
        queue_flags(conn, ids, &[], &keyword)
    }
}

/// Give messages a tag. Returns those that did not have it. Filters leave
/// out messages the tag was taken off.
pub(crate) fn add(
    conn: &Connection,
    tag: &TagKey,
    ids: &[i64],
    origin: Origin,
) -> Result<Vec<i64>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut text = String::from(
        "SELECT m.id FROM messages m WHERE m.id IN (SELECT value FROM json_each(?1))
           AND NOT EXISTS (SELECT 1 FROM message_tags x WHERE x.message_id = m.id AND x.tag_id = ?2)",
    );
    if origin == Origin::Rule {
        text.push_str(
            " AND NOT EXISTS (SELECT 1 FROM tag_removals x WHERE x.message_id = m.id AND x.tag_id = ?2)",
        );
    }
    let changed: Vec<i64> = conn
        .prepare_cached(&text)?
        .query_map(params![ids_json(ids), tag.id], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    if changed.is_empty() {
        return Ok(changed);
    }
    let json = ids_json(&changed);
    conn.prepare_cached(
        "INSERT INTO message_tags (message_id, tag_id) SELECT value, ?2 FROM json_each(?1)",
    )?
    .execute(params![json, tag.id])?;
    conn.prepare_cached(
        "DELETE FROM tag_removals WHERE tag_id = ?2 AND message_id IN (SELECT value FROM json_each(?1))",
    )?
    .execute(params![json, tag.id])?;
    conn.prepare_cached(
        "INSERT INTO message_keywords (message_id, keyword) SELECT j.value, ?2 FROM json_each(?1) j
         WHERE NOT EXISTS (SELECT 1 FROM message_keywords k
                           WHERE k.message_id = j.value AND k.keyword = ?2 COLLATE NOCASE)",
    )?
    .execute(params![json, tag.keyword])?;
    queue(conn, tag, &changed, true, origin)?;
    Ok(changed)
}

/// Take a tag off messages. Returns those that had it. Taken off by the
/// user or on a server, filters will not put it back.
pub(crate) fn remove(
    conn: &Connection,
    tag: &TagKey,
    ids: &[i64],
    origin: Origin,
) -> Result<Vec<i64>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let changed: Vec<i64> = conn
        .prepare_cached(
            "SELECT message_id FROM message_tags WHERE tag_id = ?2 AND message_id IN (SELECT value FROM json_each(?1))",
        )?
        .query_map(params![ids_json(ids), tag.id], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    if changed.is_empty() {
        return Ok(changed);
    }
    let json = ids_json(&changed);
    conn.prepare_cached(
        "DELETE FROM message_tags WHERE tag_id = ?2 AND message_id IN (SELECT value FROM json_each(?1))",
    )?
    .execute(params![json, tag.id])?;
    conn.prepare_cached(
        "DELETE FROM message_keywords WHERE keyword = ?2 COLLATE NOCASE AND message_id IN (SELECT value FROM json_each(?1))",
    )?
    .execute(params![json, tag.keyword])?;
    if matches!(origin, Origin::Hand | Origin::Server) {
        conn.prepare_cached(
            "INSERT OR IGNORE INTO tag_removals (message_id, tag_id) SELECT value, ?2 FROM json_each(?1)",
        )?
        .execute(params![json, tag.id])?;
    }
    queue(conn, tag, &changed, false, origin)?;
    Ok(changed)
}

/// One tag takes the place of another that has been deleted (two devices
/// made the same tag): its mail gets the new one.
pub(crate) fn replace(conn: &Connection, from: &TagKey, to: &TagKey, ids: &[i64]) -> Result<()> {
    if from.keyword.eq_ignore_ascii_case(&to.keyword) {
        // The server copies have the keyword already.
        conn.execute(
            "INSERT OR IGNORE INTO message_tags (message_id, tag_id) SELECT value, ?2 FROM json_each(?1)",
            params![ids_json(ids), to.id],
        )?;
        return Ok(());
    }
    conn.execute(
        "DELETE FROM message_keywords WHERE keyword = ?2 COLLATE NOCASE
           AND message_id IN (SELECT value FROM json_each(?1))",
        params![ids_json(ids), from.keyword],
    )?;
    queue(conn, from, ids, false, Origin::Undo)?;
    add(conn, to, ids, Origin::Undo)?;
    Ok(())
}

/// Of the messages, those the tag was taken off.
pub(crate) fn removed_from(conn: &Connection, tag: &str, ids: &[i64]) -> Result<HashSet<i64>> {
    let mut st = conn.prepare(
        "SELECT message_id FROM tag_removals WHERE tag_id = ?2 AND message_id IN (SELECT value FROM json_each(?1))",
    )?;
    let rows = st.query_map(params![ids_json(ids), tag], |r| r.get(0))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Remember that a tag was taken off messages (undo of adding it).
pub(crate) fn mark_removed(conn: &Connection, tag: &str, ids: &[i64]) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO tag_removals (message_id, tag_id)
         SELECT m.id, ?2 FROM messages m WHERE m.id IN (SELECT value FROM json_each(?1))
           AND EXISTS (SELECT 1 FROM tags WHERE id = ?2)",
        params![ids_json(ids), tag],
    )?;
    Ok(())
}

/// Make the tags for those of Thunderbird's labels among `keywords` that
/// have not been made before. A label tag the user deleted is not made
/// again.
pub(crate) fn make_labels<'a>(
    conn: &Connection,
    keywords: impl Iterator<Item = &'a str>,
) -> Result<()> {
    let wanted: HashSet<String> = keywords
        .filter(|k| k.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("$label")))
        .map(str::to_ascii_lowercase)
        .collect();
    if wanted.is_empty() {
        return Ok(());
    }
    let made: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'labels_made'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let mut made: Vec<String> = made
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default();
    let now = crate::time::now();
    let mut any = false;
    for (keyword, id, name, color) in LABELS {
        if !wanted.contains(*keyword) || made.iter().any(|m| m == keyword) {
            continue;
        }
        made.push(keyword.to_string());
        any = true;
        let name = crate::names::free_name(conn, "tags", name)?;
        conn.execute(
            "INSERT OR IGNORE INTO tags (id, name, color, position, keyword, created_at, updated_at)
             VALUES (?1, ?2, ?3, (SELECT coalesce(max(position), 0) + 1 FROM tags), ?4, ?5, ?5)",
            params![id, name, color, keyword, now],
        )?;
    }
    if any {
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('labels_made', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [serde_json::to_string(&made).expect("list encodes")],
        )?;
    }
    Ok(())
}

/// New mail was added with keywords: those that stand for tags set them.
pub(crate) fn from_keywords(conn: &Connection, ids: &[i64]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let json = ids_json(ids);
    let keywords: Vec<String> = conn
        .prepare_cached(
            "SELECT DISTINCT keyword FROM message_keywords WHERE message_id IN (SELECT value FROM json_each(?1))",
        )?
        .query_map([&json], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    if keywords.is_empty() {
        return Ok(());
    }
    make_labels(conn, keywords.iter().map(String::as_str))?;
    conn.prepare_cached(
        "INSERT OR IGNORE INTO message_tags (message_id, tag_id)
         SELECT k.message_id, t.id FROM message_keywords k JOIN tags t ON t.keyword = k.keyword COLLATE NOCASE
         WHERE k.message_id IN (SELECT value FROM json_each(?1))",
    )?
    .execute([&json])?;
    Ok(())
}

/// Messages by keyword.
pub(crate) type KeywordChanges = BTreeMap<String, Vec<i64>>;

/// Keywords were added to or removed from server copies by another program
/// or device. Those that stand for tags change the tags.
pub(crate) fn changed_on_server(
    conn: &Connection,
    added: &KeywordChanges,
    removed: &KeywordChanges,
) -> Result<()> {
    make_labels(conn, added.keys().map(String::as_str))?;
    for (changes, adding) in [(added, true), (removed, false)] {
        for (keyword, ids) in changes {
            let tag = conn
                .prepare_cached("SELECT id, keyword FROM tags WHERE keyword = ?1 COLLATE NOCASE")?
                .query_row([keyword], |r| {
                    Ok(TagKey {
                        id: r.get(0)?,
                        keyword: r.get(1)?,
                    })
                })
                .optional()?;
            match (tag, adding) {
                (Some(t), true) => {
                    add(conn, &t, ids, Origin::Server)?;
                }
                (Some(t), false) => {
                    remove(conn, &t, ids, Origin::Server)?;
                }
                (None, true) => {
                    conn.prepare_cached(
                        "INSERT INTO message_keywords (message_id, keyword) SELECT j.value, ?2 FROM json_each(?1) j
                         WHERE NOT EXISTS (SELECT 1 FROM message_keywords k
                                           WHERE k.message_id = j.value AND k.keyword = ?2 COLLATE NOCASE)",
                    )?
                    .execute(params![ids_json(ids), keyword])?;
                }
                (None, false) => {
                    conn.prepare_cached(
                        "DELETE FROM message_keywords WHERE keyword = ?2 COLLATE NOCASE
                           AND message_id IN (SELECT value FROM json_each(?1))",
                    )?
                    .execute(params![ids_json(ids), keyword])?;
                }
            }
        }
    }
    Ok(())
}

/// The tags on each of the messages, in the order of the tags.
pub(crate) fn marks(conn: &Connection, ids: &[i64]) -> Result<BTreeMap<i64, Vec<TagMark>>> {
    let mut out: BTreeMap<i64, Vec<TagMark>> = BTreeMap::new();
    let mut st = conn.prepare_cached(
        "SELECT mt.message_id, t.id, t.name, t.color FROM message_tags mt JOIN tags t ON t.id = mt.tag_id
         WHERE mt.message_id IN (SELECT value FROM json_each(?1)) ORDER BY t.position, t.name",
    )?;
    let rows = st.query_map([ids_json(ids)], |r| {
        Ok((
            r.get(0)?,
            TagMark {
                id: r.get(1)?,
                name: r.get(2)?,
                color: r.get(3)?,
            },
        ))
    })?;
    for row in rows {
        let (id, mark) = row?;
        out.entry(id).or_default().push(mark);
    }
    Ok(out)
}

/// Whether two tags would share a keyword.
fn keyword_taken(conn: &Connection, keyword: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM tags WHERE keyword = ?1 COLLATE NOCASE)",
        [keyword],
        |r| r.get(0),
    )?)
}

fn check_name(conn: &Connection, name: &str, id: Option<&str>) -> Result<()> {
    if name.is_empty() {
        return Err(Error::invalid("a tag needs a name"));
    }
    if name.to_lowercase() == "none" {
        return Err(Error::invalid(
            "'none' is reserved: tag:none finds mail without tags",
        ));
    }
    crate::names::check_free(conn, "tags", "tag", name, id)
}

fn insert(conn: &Connection, name: &str, color: Option<&str>, keyword: &str) -> Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO tags (id, name, color, position, keyword, created_at, updated_at)
         VALUES (?1, ?2, ?3, (SELECT coalesce(max(position), 0) + 1 FROM tags), ?4, ?5, ?5)",
        params![id, name, color, keyword, crate::time::now()],
    )?;
    Ok(id)
}

impl Core {
    pub fn list_tags(&self) -> Result<Vec<Tag>> {
        let conn = self.db().conn();
        let mut st = conn.prepare(
            "SELECT t.id, t.name, t.color, t.position, t.keyword, count(m.id), coalesce(sum(m.is_read = 0), 0)
             FROM tags t
             LEFT JOIN message_tags mt ON mt.tag_id = t.id
             LEFT JOIN messages m ON m.id = mt.message_id AND m.trashed_at IS NULL
             GROUP BY t.id ORDER BY t.position, t.name",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Tag {
                id: r.get(0)?,
                name: r.get(1)?,
                color: r.get(2)?,
                position: r.get(3)?,
                keyword: r.get(4)?,
                total: r.get::<_, i64>(5)? as u64,
                unread: r.get::<_, i64>(6)? as u64,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// A tag by id, or by name (ignoring case).
    pub fn get_tag(&self, id_or_name: &str) -> Result<Tag> {
        let id = load(&self.db().conn(), id_or_name)?.id;
        self.list_tags()?
            .into_iter()
            .find(|t| t.id == id)
            .ok_or_else(|| Error::not_found(format!("no tag '{id_or_name}'")))
    }

    /// Create or change a tag. Names are unique, ignoring case, because
    /// queries refer to tags by name. A new tag gets its keyword from its
    /// name; mail that already has that keyword gets the tag.
    pub fn save_tag(&self, input: &TagInput) -> Result<Tag> {
        let name = input.name.trim();
        let id = {
            let mut conn = self.db().conn();
            let tx = conn.transaction()?;
            check_name(&tx, name, input.id.as_deref())?;
            let id = match &input.id {
                Some(id) => {
                    let n = tx.execute(
                        "UPDATE tags SET name = ?2, color = ?3, updated_at = ?4 WHERE id = ?1",
                        params![id, name, input.color, crate::time::now()],
                    )?;
                    if n == 0 {
                        return Err(Error::not_found("no such tag"));
                    }
                    id.clone()
                }
                None => {
                    let base = keyword_for(name);
                    let mut keyword = base.clone();
                    let mut n = 2;
                    while is_system_keyword(&keyword)
                        || keyword.starts_with('$')
                        || keyword_taken(&tx, &keyword)?
                    {
                        // `$` names belong to programs.
                        keyword = format!("{}_{n}", base.trim_start_matches('$'));
                        n += 1;
                    }
                    let id = insert(&tx, name, input.color.as_deref(), &keyword)?;
                    tag_mail_with_keyword(&tx, &id, &keyword)?;
                    id
                }
            };
            tx.commit()?;
            id
        };
        self.get_tag(&id)
    }

    /// Delete a tag: it goes from all mail, and its keyword from all server
    /// copies. Filters that only add this tag go with it. A dry run counts.
    pub fn delete_tag(&self, id_or_name: &str, dry_run: bool) -> Result<TagDeletion> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let tag = load(&tx, id_or_name)?;
        let ids: Vec<i64> = tx
            .prepare("SELECT message_id FROM message_tags WHERE tag_id = ?1")?
            .query_map([&tag.id], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        let server_copies = server_copies(&tx, &ids)?;
        remove(&tx, &tag, &ids, Origin::Undo)?;
        tx.execute("DELETE FROM tags WHERE id = ?1", [&tag.id])?;
        let filters = crate::rules::delete_empty(&tx)?;
        if !dry_run {
            tx.commit()?;
        }
        Ok(TagDeletion {
            dry_run,
            messages: ids.len() as u64,
            server_copies,
            filters,
        })
    }

    /// Set the order of tags: ids listed first come first.
    pub fn order_tags(&self, ids: &[String]) -> Result<()> {
        crate::names::set_order(&mut self.db().conn(), "tags", ids)
    }

    /// Give messages a tag by hand. Returns how many did not have it.
    pub fn tag_messages(&self, id_or_name: &str, message_ids: &[i64]) -> Result<u64> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let tag = load(&tx, id_or_name)?;
        let n = add(&tx, &tag, message_ids, Origin::Hand)?.len() as u64;
        tx.commit()?;
        Ok(n)
    }

    /// Take a tag off messages by hand. Filters will not put it back.
    /// Returns how many had it.
    pub fn untag_messages(&self, id_or_name: &str, message_ids: &[i64]) -> Result<u64> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let tag = load(&tx, id_or_name)?;
        let n = remove(&tx, &tag, message_ids, Origin::Hand)?.len() as u64;
        tx.commit()?;
        Ok(n)
    }

    /// The tags on a message.
    pub fn message_tags(&self, message_id: i64) -> Result<Vec<TagMark>> {
        Ok(marks(&self.db().conn(), &[message_id])?
            .remove(&message_id)
            .unwrap_or_default())
    }

    /// Keywords found in mail that are not tags, most used first. Those
    /// that mail programs use among themselves are left out.
    pub fn unknown_keywords(&self) -> Result<Vec<UnknownKeyword>> {
        let conn = self.db().conn();
        let mut st = conn.prepare(
            "SELECT min(k.keyword), count(*) FROM message_keywords k JOIN messages m ON m.id = k.message_id
             WHERE m.trashed_at IS NULL
               AND NOT EXISTS (SELECT 1 FROM tags t WHERE t.keyword = k.keyword COLLATE NOCASE)
             GROUP BY k.keyword COLLATE NOCASE ORDER BY count(*) DESC, min(k.keyword)",
        )?;
        let rows = st.query_map([], |r| {
            Ok(UnknownKeyword {
                keyword: r.get(0)?,
                messages: r.get::<_, i64>(1)? as u64,
            })
        })?;
        let mut out = Vec::new();
        for k in rows {
            let k = k?;
            if !is_system_keyword(&k.keyword) {
                out.push(k);
            }
        }
        Ok(out)
    }

    /// Make a tag of a keyword found in mail. All mail with the keyword has
    /// the tag then. Without a name, the keyword gives it one.
    pub fn adopt_keyword(&self, keyword: &str, name: Option<&str>) -> Result<Tag> {
        let id = {
            let mut conn = self.db().conn();
            let tx = conn.transaction()?;
            let found: Option<String> = tx
                .query_row(
                    "SELECT keyword FROM message_keywords WHERE keyword = ?1 COLLATE NOCASE LIMIT 1",
                    [keyword],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(keyword) = found.filter(|k| !is_system_keyword(k)) else {
                return Err(Error::not_found(format!(
                    "no mail has the keyword '{keyword}', or it is not for tags"
                )));
            };
            if keyword_taken(&tx, &keyword)? {
                return Err(Error::invalid(format!("'{keyword}' is a tag already")));
            }
            let label = LABELS.iter().find(|l| l.0.eq_ignore_ascii_case(&keyword));
            let name = match name.map(str::trim).filter(|n| !n.is_empty()) {
                Some(n) => {
                    check_name(&tx, n, None)?;
                    n.to_string()
                }
                None => {
                    let n = label.map_or_else(|| name_for(&keyword), |l| l.2.to_string());
                    let n = if n.to_lowercase() == "none" {
                        format!("{n} 2")
                    } else {
                        n
                    };
                    crate::names::free_name(&tx, "tags", &n)?
                }
            };
            let id = insert(&tx, &name, label.map(|l| l.3), &keyword)?;
            tag_mail_with_keyword(&tx, &id, &keyword)?;
            tx.commit()?;
            id
        };
        self.get_tag(&id)
    }
}

/// A tag was made for a keyword: the mail that has the keyword gets it.
pub(crate) fn tag_mail_with_keyword(conn: &Connection, tag: &str, keyword: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO message_tags (message_id, tag_id)
         SELECT message_id, ?1 FROM message_keywords WHERE keyword = ?2 COLLATE NOCASE",
        params![tag, keyword],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_as_thunderbird_writes_them() {
        assert_eq!(keyword_for("Work"), "work");
        assert_eq!(keyword_for(" To Read (soon) "), "to_read__soon_");
        assert_eq!(keyword_for("50% off / \"new\""), "50__off____new_");
        assert_eq!(keyword_for("Møte"), "m&APg-te");
        assert_eq!(keyword_for("R&D"), "r&-d");
        assert_eq!(name_for("m&APg-te"), "møte");
        assert_eq!(name_for("to_read"), "to read");
        assert_eq!(name_for("__"), "__");
    }

    #[test]
    fn system_keywords_are_known_in_any_case() {
        for k in ["$Forwarded", "$MDNSent", "Junk", "NonJunk", "$NotJunk"] {
            assert!(is_system_keyword(k), "{k}");
        }
        assert!(!is_system_keyword("$label1"));
        assert!(!is_system_keyword("work"));
    }
}
