// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Rules, called filters in the UI: what to do with new mail.
//!
//! A rule is a query and what to do with the mail it matches: put it in a
//! box, add tags, or both. Rules are one ordered list. The first enabled
//! rule that matches a message and names a box picks its box; every enabled
//! rule that matches adds its tags. Mail that no rule puts in a box follows
//! the message it replies to, so that a box holds both sides of a
//! conversation.
//!
//! Rules run on new mail as it is added, and on the mail already there when
//! asked. They never move mail from one box to another, never move mail the
//! user has placed by hand, and never put back a tag the user took off.
//! Trashed mail is left as it is.
//!
//! A rule's query cannot use boxes or the Inbox (which depend on rules
//! themselves), and has no `group:` or `sort:`. A rule that asks for a tag
//! sees the tags that rules before it in the list added.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::boxes::JUNK_BOX_ID;
use crate::query::{self, Compiler, Expr, Field, Query, Target};
use crate::tags::{self, Origin};
use crate::{Core, Error, ErrorKind, Result};

/// The rule of the Junk box, `role:junk`: the same id on every device.
pub const JUNK_RULE_ID: &str = "6c616c69-6100-4000-8000-00000000006b";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Rule {
    pub id: String,
    /// Query text (a filter, without directives).
    pub query: String,
    /// The box matching mail goes into.
    pub box_id: Option<String>,
    /// Ids of the tags matching mail gets.
    pub tags: Vec<String>,
    pub enabled: bool,
    pub position: i64,
    /// `junk` for the rule of the Junk box: always first, and only turned
    /// on or off.
    pub builtin: Option<String>,
}

/// A rule to create (no id) or change (with id). It needs a box or at
/// least one tag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RuleInput {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub id: Option<String>,
    pub query: String,
    /// A box, by id or name.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub box_id: Option<String>,
    /// Tags, by id or name.
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

/// Messages that rules put in one box, or would in a dry run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BoxAddition {
    pub box_id: String,
    pub name: String,
    pub added: u64,
}

/// Messages that rules gave one tag, or would in a dry run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TagAddition {
    pub tag_id: String,
    pub name: String,
    pub added: u64,
    /// Copies on servers that get the tag's keyword.
    pub server_copies: u64,
}

/// What running rules did, or would do in a dry run. Only boxes and tags
/// that something was added to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RuleRun {
    pub dry_run: bool,
    pub boxes: Vec<BoxAddition>,
    pub tags: Vec<TagAddition>,
}

/// What a rule would do if it were saved now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RulePreview {
    /// Messages the query matches (not counting the trash).
    pub matches: u64,
    /// What running it on the mail already there would do. Mail that is in
    /// a box, was placed by hand, or belongs to a rule before it in the
    /// list keeps its place.
    pub run: RuleRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SuggestionKind {
    Sender,
    Domain,
    List,
    Subject,
    Recipient,
}

/// A query built from one feature of a message, for "filter mail like
/// this".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RuleSuggestion {
    pub kind: SuggestionKind,
    pub query: String,
    /// Messages the query matches now.
    pub matches: u64,
}

fn filter_only(filter: Expr) -> Query {
    Query {
        filter: Some(filter),
        group: None,
        sort: None,
    }
}

/// Check rule text and return the parsed filter.
pub fn check_rule_query(text: &str) -> Result<Expr> {
    let q = query::parse(text)?;
    if q.group.is_some() || q.sort.is_some() {
        return Err(Error::invalid(
            "a filter only selects mail: group: and sort: do not apply to it",
        ));
    }
    let Some(filter) = q.filter else {
        return Err(Error::invalid("a filter needs a condition"));
    };
    for t in filter.terms() {
        let lv = t.value.to_ascii_lowercase();
        let refers_to_boxes = t.field == Field::Box
            || (t.field == Field::In && lv != "all" && lv != "anywhere")
            || (t.field == Field::Has && lv == "box");
        if refers_to_boxes {
            return Err(Error::invalid(format!(
                "a filter cannot use '{}:{}': boxes and the Inbox depend on filters",
                t.field.name(),
                t.value
            )));
        }
    }
    // Make sure it compiles.
    Compiler::new(Target::Messages, 0, &[]).compile(&filter_only(filter.clone()))?;
    Ok(filter)
}

fn compile_rule(text: &str, now: i64, own: &[String]) -> Result<query::Sql> {
    let filter = check_rule_query(text)?;
    Compiler::new(Target::Messages, now, own).compile(&filter_only(filter))
}

struct StoredRule {
    id: String,
    query: String,
    box_id: Option<String>,
    tags: Vec<String>,
}

fn enabled_rules(conn: &Connection) -> Result<Vec<StoredRule>> {
    let mut st = conn
        .prepare("SELECT id, query, box_id FROM rules WHERE enabled = 1 ORDER BY position, id")?;
    let mut rules: Vec<StoredRule> = st
        .query_map([], |r| {
            Ok(StoredRule {
                id: r.get(0)?,
                query: r.get(1)?,
                box_id: r.get(2)?,
                tags: Vec::new(),
            })
        })?
        .collect::<std::result::Result<_, _>>()?;
    let tags = rule_tags(conn)?;
    for r in &mut rules {
        r.tags = tags.get(&r.id).cloned().unwrap_or_default();
    }
    Ok(rules)
}

/// Tag ids by rule, in the order of the tags.
fn rule_tags(conn: &Connection) -> Result<HashMap<String, Vec<String>>> {
    let mut st = conn.prepare(
        "SELECT rt.rule_id, rt.tag_id FROM rule_tags rt JOIN tags t ON t.id = rt.tag_id
         ORDER BY t.position, t.name",
    )?;
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for row in st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (rule, tag): (String, String) = row?;
        out.entry(rule).or_default().push(tag);
    }
    Ok(out)
}

fn ids_json<'a>(ids: impl IntoIterator<Item = &'a i64>) -> String {
    serde_json::to_string(&ids.into_iter().collect::<Vec<_>>()).expect("ids encode")
}

/// What [`apply`] did: messages added per box id, and per tag id with the
/// number of server copies that change.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    pub boxes: BTreeMap<String, u64>,
    pub tags: BTreeMap<String, (u64, u64)>,
}

/// Neither in a box nor placed by hand.
const UNPLACED: &str = "NOT EXISTS (SELECT 1 FROM box_messages bm WHERE bm.message_id = m.id)
    AND NOT EXISTS (SELECT 1 FROM placed_by_hand h WHERE h.message_id = m.id)";

/// Run the enabled rules over the messages with the given ids, or over all
/// mail. With `only`, do what that one rule does: mail that a rule before
/// it would put in a box is left alone.
pub(crate) fn apply(conn: &Connection, ids: Option<&[i64]>, only: Option<&str>) -> Result<Outcome> {
    apply_parts(conn, ids, only, true)
}

/// Put mail that is already here in boxes, for rules that arrived from
/// another device. No tags: which mail has a tag is known from the server,
/// and only running the rules by hand tags old mail.
pub(crate) fn apply_boxes(conn: &Connection) -> Result<Outcome> {
    apply_parts(conn, None, None, false)
}

fn apply_parts(
    conn: &Connection,
    ids: Option<&[i64]>,
    only: Option<&str>,
    with_tags: bool,
) -> Result<Outcome> {
    let mut out = Outcome::default();
    if ids.is_some_and(|i| i.is_empty()) {
        return Ok(out);
    }
    let json = ids.map(ids_json);
    let now = crate::time::now();
    let own = crate::settings::own_addresses(conn)?;
    // Placed in this run; and, with `only`, what belongs to other rules.
    let mut placed: HashSet<i64> = HashSet::new();
    let mut claimed: HashSet<i64> = HashSet::new();
    for rule in enabled_rules(conn)? {
        let runs = only.is_none_or(|o| o == rule.id);
        if !runs && rule.box_id.is_none() {
            continue;
        }
        // Stored rules were checked when saved; one that no longer
        // compiles (after a language change) is skipped, not fatal.
        let Ok(sql) = compile_rule(&rule.query, now, &own) else {
            continue;
        };
        let select = |extra: &str| -> Result<Vec<i64>> {
            let mut text = format!("SELECT m.id FROM messages m WHERE ({})", sql.condition);
            let mut params: Vec<Value> = sql.params.clone();
            if let Some(j) = &json {
                text.push_str(" AND m.id IN (SELECT value FROM json_each(?))");
                params.push(j.clone().into());
            }
            text.push_str(extra);
            let mut st = conn.prepare_cached(&text)?;
            let rows = st.query_map(params_from_iter(params), |r| r.get(0))?;
            Ok(rows.collect::<std::result::Result<_, _>>()?)
        };
        // Matched before anything changes: the same mail for box and tags.
        let tagging = runs && with_tags;
        let matched = if tagging && !rule.tags.is_empty() {
            select("")?
        } else {
            Vec::new()
        };
        if let Some(target) = &rule.box_id {
            let mut add = select(&format!(" AND {UNPLACED}"))?;
            if only.is_some() {
                add.retain(|id| !claimed.contains(id));
            }
            if runs && !add.is_empty() {
                conn.prepare_cached(
                    "INSERT INTO box_messages (message_id, box_id, source, rule_id)
                     SELECT value, ?2, 'filter', ?3 FROM json_each(?1)",
                )?
                .execute(params![ids_json(&add), target, rule.id])?;
                *out.boxes.entry(target.clone()).or_default() += add.len() as u64;
                placed.extend(add);
            } else if !runs {
                claimed.extend(add);
            }
        }
        for tag in &rule.tags {
            if !tagging {
                break;
            }
            let Some(tag) = tags::load_key(conn, tag)? else {
                continue;
            };
            let added = tags::add(conn, &tag, &matched, Origin::Rule)?;
            if !added.is_empty() {
                let e = out.tags.entry(tag.id).or_default();
                e.0 += added.len() as u64;
                e.1 += tags::server_copies(conn, &added)?;
            }
        }
    }
    follow_replies(conn, ids, only.is_some(), &placed, &claimed, &mut out)?;
    Ok(out)
}

/// A message that may follow the one it replies to.
struct Reply {
    id: i64,
    in_reply_to: Option<String>,
}

/// Put replies in the box of the message they reply to: the one named by
/// In-Reply-To, else the last one in References that is known here.
///
/// `ids` are new messages, `placed` those that rules just put in a box. A
/// reply can arrive before the message it answers (the Sent folder before
/// the Inbox, in an import), so replies to the messages just placed are
/// looked at too. With `only_placed`, nothing but those is followed.
fn follow_replies(
    conn: &Connection,
    ids: Option<&[i64]>,
    only_placed: bool,
    placed: &HashSet<i64>,
    claimed: &HashSet<i64>,
    out: &mut Outcome,
) -> Result<()> {
    let among = if only_placed || ids.is_some() {
        let mut set: BTreeSet<i64> = replies_to(conn, placed)?;
        if !only_placed {
            set.extend(ids.unwrap_or_default());
        }
        Some(set)
    } else {
        None
    };
    if among.as_ref().is_some_and(|s| s.is_empty()) {
        return Ok(());
    }
    let candidates: Vec<Reply> = {
        let mut text = format!(
            "SELECT m.id, m.in_reply_to FROM messages m
             WHERE m.trashed_at IS NULL AND {UNPLACED}
               AND (m.in_reply_to IS NOT NULL OR EXISTS (SELECT 1 FROM message_references r WHERE r.message_id = m.id))"
        );
        if among.is_some() {
            text.push_str(" AND m.id IN (SELECT value FROM json_each(?))");
        }
        let mut st = conn.prepare_cached(&text)?;
        let args: Vec<String> = among.iter().map(ids_json).collect();
        let rows = st.query_map(params_from_iter(args), |r| {
            Ok(Reply {
                id: r.get(0)?,
                in_reply_to: r.get(1)?,
            })
        })?;
        rows.collect::<std::result::Result<_, _>>()?
    };
    // The message each one replies to, with its box.
    let mut parents: HashMap<i64, (i64, Option<String>)> = HashMap::new();
    let mut find = conn.prepare_cached(
        "SELECT m.id, bm.box_id FROM messages m LEFT JOIN box_messages bm ON bm.message_id = m.id
         WHERE m.message_id = ?1 AND m.id != ?2 ORDER BY bm.box_id IS NULL, m.id LIMIT 1",
    )?;
    let mut references = conn.prepare_cached(
        "SELECT reference FROM message_references WHERE message_id = ?1 ORDER BY position DESC",
    )?;
    for c in &candidates {
        if claimed.contains(&c.id) {
            continue;
        }
        let mut names: Vec<String> = c.in_reply_to.iter().cloned().collect();
        for r in references.query_map([c.id], |r| r.get(0))? {
            names.push(r?);
        }
        for name in names {
            let parent = find
                .query_row(params![name, c.id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if let Some(p) = parent {
                parents.insert(c.id, p);
                break;
            }
        }
    }
    let mut by_box: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for c in &candidates {
        // Up the conversation to the first message that is in a box.
        let mut seen = HashSet::from([c.id]);
        let mut at = c.id;
        while let Some((parent, place)) = parents.get(&at) {
            if let Some(b) = place {
                if !only_placed || placed.contains(parent) {
                    by_box.entry(b.clone()).or_default().push(c.id);
                }
                break;
            }
            if !seen.insert(*parent) {
                break;
            }
            at = *parent;
        }
    }
    for (target, ids) in by_box {
        conn.prepare_cached(
            "INSERT INTO box_messages (message_id, box_id, source) SELECT value, ?2, 'reply' FROM json_each(?1)",
        )?
        .execute(params![ids_json(&ids), target])?;
        *out.boxes.entry(target).or_default() += ids.len() as u64;
    }
    Ok(())
}

/// Every message that replies, directly or through others, to one of
/// `roots`.
fn replies_to(conn: &Connection, roots: &HashSet<i64>) -> Result<BTreeSet<i64>> {
    let mut all = BTreeSet::new();
    let mut frontier: Vec<i64> = roots.iter().copied().collect();
    let mut st = conn.prepare_cached(
        "SELECT DISTINCT r.message_id FROM json_each(?1) j JOIN messages m ON m.id = j.value
         JOIN message_references r ON r.reference = m.message_id",
    )?;
    while !frontier.is_empty() {
        let found: Vec<i64> = st
            .query_map([ids_json(&frontier)], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        frontier = found
            .into_iter()
            .filter(|id| !roots.contains(id) && all.insert(*id))
            .collect();
    }
    Ok(all)
}

/// Keep the Junk box in step with the servers' junk folders: mail that is
/// moved there by the server or another program goes in the box (unless it
/// has a place already), and mail the Junk rule put in the box leaves it
/// when its copies are in other folders now. `seen` are the messages whose
/// copies changed.
pub(crate) fn follow_junk_folders(conn: &Connection, seen: &[i64]) -> Result<()> {
    if seen.is_empty() {
        return Ok(());
    }
    apply(conn, Some(seen), Some(JUNK_RULE_ID))?;
    let out: Vec<i64> = conn
        .prepare(
            "SELECT bm.message_id FROM box_messages bm
             WHERE bm.box_id = ?1 AND bm.rule_id = ?2 AND bm.source = 'filter'
               AND bm.message_id IN (SELECT value FROM json_each(?3))
               AND EXISTS (SELECT 1 FROM locations l WHERE l.message_id = bm.message_id)
               AND NOT EXISTS (SELECT 1 FROM locations l JOIN folders f ON f.id = l.folder_id
                               WHERE l.message_id = bm.message_id AND f.role = 'junk')
               AND NOT EXISTS (SELECT 1 FROM message_imports i
                               WHERE i.message_id = bm.message_id AND i.role = 'junk')",
        )?
        .query_map(params![JUNK_BOX_ID, JUNK_RULE_ID, ids_json(seen)], |r| {
            r.get(0)
        })?
        .collect::<std::result::Result<_, _>>()?;
    if out.is_empty() {
        return Ok(());
    }
    conn.execute(
        "DELETE FROM box_messages WHERE message_id IN (SELECT value FROM json_each(?1))",
        [ids_json(&out)],
    )?;
    apply(conn, Some(&out), None)?;
    Ok(())
}

/// Delete rules that have neither a box nor a tag left, after one of those
/// was deleted. Returns how many.
pub(crate) fn delete_empty(conn: &Connection) -> Result<u64> {
    Ok(conn.execute(
        "DELETE FROM rules WHERE box_id IS NULL AND id NOT IN (SELECT rule_id FROM rule_tags)",
        [],
    )? as u64)
}

fn load_rules(conn: &Connection) -> Result<Vec<Rule>> {
    let tags = rule_tags(conn)?;
    let mut st = conn.prepare(
        "SELECT id, query, box_id, enabled, position, builtin FROM rules ORDER BY position, id",
    )?;
    let rows = st.query_map([], |r| {
        let id: String = r.get(0)?;
        Ok(Rule {
            tags: tags.get(&id).cloned().unwrap_or_default(),
            id,
            query: r.get(1)?,
            box_id: r.get(2)?,
            enabled: r.get(3)?,
            position: r.get(4)?,
            builtin: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

fn load_rule(conn: &Connection, id: &str) -> Result<Rule> {
    load_rules(conn)?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| Error::not_found(format!("no filter '{id}'")))
}

/// Write a rule that has been checked. `box_id` and `tags` are resolved
/// here. A new rule goes last.
fn store_rule(conn: &Connection, input: &RuleInput) -> Result<String> {
    let filter = check_rule_query(&input.query)?;
    let text = query::print(&filter_only(filter));
    let target = input
        .box_id
        .as_deref()
        .map(|b| crate::boxes::box_id(conn, b))
        .transpose()?;
    let mut tag_ids = Vec::new();
    for t in &input.tags {
        let id = tags::load(conn, t)?.id;
        if !tag_ids.contains(&id) {
            tag_ids.push(id);
        }
    }
    if target.is_none() && tag_ids.is_empty() {
        return Err(Error::invalid("a filter needs a box or at least one tag"));
    }
    let now = crate::time::now();
    let id = match &input.id {
        Some(id) => {
            let n = conn.execute(
                "UPDATE rules SET query = ?2, box_id = ?3, enabled = ?4, updated_at = ?5 WHERE id = ?1",
                params![id, text, target, input.enabled, now],
            )?;
            if n == 0 {
                return Err(Error::not_found("no such filter"));
            }
            id.clone()
        }
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            conn.execute(
                "INSERT INTO rules (id, query, box_id, enabled, position, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, (SELECT max(coalesce(max(position), 0), 0) + 1 FROM rules), ?5, ?5)",
                params![id, text, target, input.enabled, now],
            )?;
            id
        }
    };
    conn.execute("DELETE FROM rule_tags WHERE rule_id = ?1", [&id])?;
    for t in tag_ids {
        conn.execute(
            "INSERT INTO rule_tags (rule_id, tag_id) VALUES (?1, ?2)",
            params![id, t],
        )?;
    }
    Ok(id)
}

/// Make a box or tag of this name if there is none, for a preview that is
/// taken back.
fn make_for_preview(conn: &Connection, table: &str, name: &str) -> Result<()> {
    let found = match table {
        "boxes" => crate::boxes::box_id(conn, name).map(drop),
        _ => crate::tags::load(conn, name).map(drop),
    };
    match found {
        Err(e) if e.kind == ErrorKind::NotFound => {}
        other => return other,
    }
    let id = uuid::Uuid::new_v4().to_string();
    let columns = if table == "boxes" {
        "stay_until_read, notify) VALUES (?1, ?2, 1000000, 0, 0, 0, 1)"
    } else {
        "keyword) VALUES (?1, ?2, 1000000, 0, 0, ?1)"
    };
    conn.execute(
        &format!("INSERT INTO {table} (id, name, position, created_at, updated_at, {columns}"),
        params![id, name.trim()],
    )?;
    Ok(())
}

fn describe(conn: &Connection, dry_run: bool, out: Outcome) -> Result<RuleRun> {
    let mut run = RuleRun {
        dry_run,
        ..RuleRun::default()
    };
    let mut st =
        conn.prepare("SELECT id, name FROM boxes ORDER BY builtin IS NULL, position, name")?;
    for row in st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (box_id, name): (String, String) = row?;
        if let Some(added) = out.boxes.get(&box_id).copied().filter(|n| *n > 0) {
            run.boxes.push(BoxAddition {
                box_id,
                name,
                added,
            });
        }
    }
    let mut st = conn.prepare("SELECT id, name FROM tags ORDER BY position, name")?;
    for row in st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (tag_id, name): (String, String) = row?;
        if let Some((added, server_copies)) = out.tags.get(&tag_id).copied() {
            run.tags.push(TagAddition {
                tag_id,
                name,
                added,
                server_copies,
            });
        }
    }
    Ok(run)
}

impl Core {
    /// The rules in their order, the one of the Junk box first.
    pub fn list_rules(&self) -> Result<Vec<Rule>> {
        load_rules(&self.db().conn())
    }

    pub fn get_rule(&self, id: &str) -> Result<Rule> {
        load_rule(&self.db().conn(), id)
    }

    /// Create or change a rule. Saving does not touch existing mail: the
    /// rule applies to new mail, and [`Core::run_rules`] applies it to the
    /// mail already there.
    pub fn save_rule(&self, input: &RuleInput) -> Result<Rule> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let rule = if input.id.as_deref() == Some(JUNK_RULE_ID) {
            let now = load_rule(&tx, JUNK_RULE_ID)?;
            let same_box = input
                .box_id
                .as_deref()
                .map(|b| crate::boxes::box_id(&tx, b))
                .transpose()?
                == now.box_id;
            if input.query.trim() != now.query || !same_box || !input.tags.is_empty() {
                return Err(Error::invalid(
                    "the filter of the Junk box can only be turned on or off",
                ));
            }
            tx.execute(
                "UPDATE rules SET enabled = ?2, updated_at = ?3 WHERE id = ?1",
                params![JUNK_RULE_ID, input.enabled, crate::time::now()],
            )?;
            load_rule(&tx, JUNK_RULE_ID)?
        } else {
            let id = store_rule(&tx, input)?;
            load_rule(&tx, &id)?
        };
        tx.commit()?;
        Ok(rule)
    }

    /// Delete a rule. Returns how many messages left a box because of it:
    /// with `remove_members`, mail the rule put in a box leaves it, with
    /// the answers that followed it, and goes where the other rules put it, or to the Inbox. Mail placed by
    /// hand stays, and so do tags.
    pub fn delete_rule(&self, id: &str, remove_members: bool) -> Result<u64> {
        if id == JUNK_RULE_ID {
            return Err(Error::invalid(
                "the filter of the Junk box cannot be deleted, only turned off",
            ));
        }
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        load_rule(&tx, id)?;
        let mut removed = 0;
        if remove_members {
            let mut before: HashMap<i64, String> = tx
                .prepare(
                    "SELECT bm.message_id, bm.box_id FROM box_messages bm JOIN messages m ON m.id = bm.message_id
                     WHERE bm.rule_id = ?1 AND m.trashed_at IS NULL",
                )?
                .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<std::result::Result<_, _>>()?;
            // The answers that followed that mail go with it.
            let answers = replies_to(&tx, &before.keys().copied().collect())?;
            let mut st = tx.prepare(
                "SELECT bm.message_id, bm.box_id FROM box_messages bm JOIN messages m ON m.id = bm.message_id
                 WHERE bm.source = 'reply' AND m.trashed_at IS NULL
                   AND bm.message_id IN (SELECT value FROM json_each(?1))",
            )?;
            for row in st.query_map([ids_json(&answers)], |r| Ok((r.get(0)?, r.get(1)?)))? {
                let (m, b) = row?;
                before.insert(m, b);
            }
            drop(st);
            let ids: Vec<i64> = before.keys().copied().collect();
            let json = ids_json(&ids);
            tx.execute(
                "DELETE FROM box_messages WHERE message_id IN (SELECT value FROM json_each(?1))",
                [&json],
            )?;
            tx.execute("DELETE FROM rules WHERE id = ?1", [id])?;
            apply(&tx, Some(&ids), None)?;
            let mut still = 0;
            let mut st = tx.prepare(
                "SELECT message_id, box_id FROM box_messages WHERE message_id IN (SELECT value FROM json_each(?1))",
            )?;
            for row in st.query_map([&json], |r| Ok((r.get(0)?, r.get(1)?)))? {
                let (m, b): (i64, String) = row?;
                still += u64::from(before.get(&m) == Some(&b));
            }
            removed = ids.len() as u64 - still;
        } else {
            tx.execute("DELETE FROM rules WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(removed)
    }

    /// Set the order of the whole list: ids listed first come first. The
    /// rule of the Junk box stays first.
    pub fn order_rules(&self, ids: &[String]) -> Result<()> {
        crate::names::set_order(&mut self.db().conn(), "rules", ids)
    }

    /// Run the enabled rules, or only one of them, over all mail that is
    /// not in the trash. Adds tags, and places mail that is in no box and
    /// was never placed by hand. A dry run does the same work and takes it
    /// back, so its counts are what a run would change.
    pub fn run_rules(&self, only: Option<&str>, dry_run: bool) -> Result<RuleRun> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        if let Some(id) = only
            && !load_rule(&tx, id)?.enabled
        {
            return Err(Error::invalid("this filter is turned off"));
        }
        let run = apply(&tx, None, only)?;
        let run = describe(&tx, dry_run, run)?;
        if !dry_run {
            tx.commit()?;
        }
        Ok(run)
    }

    /// What a rule would do, without saving it. A rule without box and
    /// tags (one that is being written) only gets its matches counted. A
    /// box or tag that does not exist yet counts as a new one of that name.
    pub fn preview_rule(&self, input: &RuleInput) -> Result<RulePreview> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let own = crate::settings::own_addresses(&tx)?;
        let sql = compile_rule(&input.query, crate::time::now(), &own)?;
        let matches: i64 = tx.query_row(
            &format!("SELECT count(*) FROM messages m WHERE {}", sql.condition),
            params_from_iter(sql.params),
            |r| r.get(0),
        )?;
        let run = if input.box_id.is_none() && input.tags.is_empty() {
            RuleRun {
                dry_run: true,
                ..RuleRun::default()
            }
        } else {
            if let Some(b) = &input.box_id {
                make_for_preview(&tx, "boxes", b)?;
            }
            for t in &input.tags {
                make_for_preview(&tx, "tags", t)?;
            }
            let id = store_rule(
                &tx,
                &RuleInput {
                    enabled: true,
                    ..input.clone()
                },
            )?;
            let out = apply(&tx, None, Some(&id))?;
            describe(&tx, true, out)?
        };
        // The transaction is dropped here: nothing was saved.
        Ok(RulePreview {
            matches: matches as u64,
            run,
        })
    }

    /// Queries built from one message's features: its sender, the sender's
    /// domain, its mailing list, its subject and its first recipient that
    /// is not the user. Each comes with its match count.
    pub fn suggest_rules(&self, message_id: i64) -> Result<Vec<RuleSuggestion>> {
        let own = serde_json::to_string(&self.own_addresses()?).expect("addresses encode");
        let (from, list, base_subject, recipient) = {
            let conn = self.db().conn();
            let (from, list, base_subject): (String, Option<String>, String) = conn
                .query_row(
                    "SELECT from_addr, list_id, base_subject FROM messages WHERE id = ?1",
                    [message_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?
                .ok_or_else(|| Error::not_found(format!("no message {message_id}")))?;
            let recipient: Option<String> = conn
                .query_row(
                    "SELECT a.address FROM message_addresses a WHERE a.message_id = ?1 AND a.kind IN ('to', 'cc')
                       AND a.address != ?2 AND a.address NOT IN (SELECT value FROM json_each(?3))
                     ORDER BY a.kind = 'cc', a.position LIMIT 1",
                    params![message_id, from, own],
                    |r| r.get(0),
                )
                .optional()?;
            (from, list, base_subject, recipient)
        };
        let mut out = Vec::new();
        let mut add = |kind: SuggestionKind, field: Field, value: String| -> Result<()> {
            let q = filter_only(Expr::term(field, value));
            let matches = self.matching_ids(&q)?.len() as u64;
            out.push(RuleSuggestion {
                kind,
                query: query::print(&q),
                matches,
            });
            Ok(())
        };
        if from.contains('@') {
            add(SuggestionKind::Sender, Field::From, from.clone())?;
            if let Some((_, host)) = from.split_once('@')
                && !host.is_empty()
            {
                add(SuggestionKind::Domain, Field::Domain, host.to_owned())?;
            }
        }
        if let Some(l) = list {
            add(SuggestionKind::List, Field::List, l)?;
        }
        if base_subject.chars().any(char::is_alphanumeric) {
            add(SuggestionKind::Subject, Field::Subject, base_subject)?;
        }
        if let Some(r) = recipient {
            add(SuggestionKind::Recipient, Field::To, r)?;
        }
        Ok(out)
    }
}
