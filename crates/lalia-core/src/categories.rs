// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Categories, their rules and manual membership.
//!
//! A message is in a category when one of the category's enabled rules
//! matched it, or when the user put it there. Removing a message by hand
//! records an exclusion that rules respect from then on; putting it back by
//! hand clears the exclusion. Rules run on new mail as it is added, and on
//! all existing mail when asked. Running rules only adds messages. Trashed
//! messages are left as they are.
//!
//! Rules are filters: they cannot refer to categories or the inbox (which
//! depend on rules themselves), and they have no `group:` or `sort:`.

use std::collections::HashSet;

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::query::{self, Compiler, Expr, Field, Query, Target};
use crate::{Core, Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum InboxPolicy {
    /// The category's mail shows in the inbox until it is read.
    UntilRead,
    /// The category's mail always shows in the inbox.
    Always,
    /// The category's mail never shows in the inbox.
    Never,
}

impl InboxPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            InboxPolicy::UntilRead => "until_read",
            InboxPolicy::Always => "always",
            InboxPolicy::Never => "never",
        }
    }

    fn parse(s: &str) -> InboxPolicy {
        match s {
            "always" => InboxPolicy::Always,
            "never" => InboxPolicy::Never,
            _ => InboxPolicy::UntilRead,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Rule {
    pub id: String,
    pub category_id: String,
    /// Query text (a filter, without directives).
    pub query: String,
    pub enabled: bool,
    /// Off: new mail this rule matches is not announced.
    pub notify: bool,
    pub position: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Category {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    pub inbox_policy: InboxPolicy,
    pub position: i64,
    pub rules: Vec<Rule>,
    /// Messages in the category, not counting the trash.
    pub total: u64,
    pub unread: u64,
}

/// A category to create (no id) or change (with id).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CategoryInput {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub color: Option<String>,
    pub inbox_policy: InboxPolicy,
}

/// A rule to create (no id) or change (with id).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RuleInput {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub id: Option<String>,
    pub category_id: String,
    pub query: String,
    pub enabled: bool,
    /// Announce new mail the rule matches. Default: yes.
    #[serde(default = "yes")]
    pub notify: bool,
}

fn yes() -> bool {
    true
}

/// What running rules did to one category, or would do in a dry run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CategoryChange {
    pub category_id: String,
    pub name: String,
    pub added: u64,
    pub removed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RuleRun {
    pub dry_run: bool,
    pub categories: Vec<CategoryChange>,
}

/// What a rule would do if it were added to a category now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RulePreview {
    /// Messages the query matches (not counting the trash).
    pub matches: u64,
    /// Of those, the ones not yet in the category and not removed from it
    /// by hand: these would be added by a run on existing mail.
    pub would_add: u64,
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

/// A rule built from one feature of a message, for "filter mail like this".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RuleSuggestion {
    pub kind: SuggestionKind,
    pub query: String,
    /// Messages the query matches now.
    pub matches: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MembershipSource {
    Rule,
    Manual,
}

/// A category a message is in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Membership {
    pub category_id: String,
    pub name: String,
    pub source: MembershipSource,
}

/// Check rule text and return the parsed filter.
pub fn check_rule_query(text: &str) -> Result<Expr> {
    let q = query::parse(text)?;
    if q.group.is_some() || q.sort.is_some() {
        return Err(Error::invalid(
            "a rule is a filter: group: and sort: do not apply to it",
        ));
    }
    let Some(filter) = q.filter else {
        return Err(Error::invalid("a rule needs a condition"));
    };
    for t in filter.terms() {
        let lv = t.value.to_ascii_lowercase();
        let refers_to_categories = t.field == Field::Category
            || (t.field == Field::In && lv != "all")
            || (t.field == Field::Has && lv == "category");
        if refers_to_categories {
            return Err(Error::invalid(format!(
                "a rule cannot use '{}:{}': categories and the inbox depend on rules",
                t.field.name(),
                t.value
            )));
        }
    }
    // Make sure it compiles.
    Compiler::new(Target::Messages, 0).compile(&Query {
        filter: Some(filter.clone()),
        group: None,
        sort: None,
    })?;
    Ok(filter)
}

struct StoredRule {
    id: String,
    category_id: String,
    query: String,
}

fn enabled_rules(conn: &Connection, category: Option<&str>) -> Result<Vec<StoredRule>> {
    let mut st = conn.prepare(
        "SELECT r.id, r.category_id, r.query FROM rules r JOIN categories c ON c.id = r.category_id
         WHERE r.enabled = 1 AND (?1 IS NULL OR r.category_id = ?1)
         ORDER BY c.position, c.name, r.position, r.created_at",
    )?;
    let rows = st.query_map([category], |r| {
        Ok(StoredRule {
            id: r.get(0)?,
            category_id: r.get(1)?,
            query: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

fn compile_rule(text: &str, now: i64) -> Result<query::Sql> {
    let filter = check_rule_query(text)?;
    Compiler::new(Target::Messages, now).compile(&Query {
        filter: Some(filter),
        group: None,
        sort: None,
    })
}

const NOT_EXCLUDED: &str = "NOT EXISTS (SELECT 1 FROM category_exclusions e WHERE e.message_id = m.id AND e.category_id = ?)";
const NOT_MEMBER: &str = "NOT EXISTS (SELECT 1 FROM message_categories x WHERE x.message_id = m.id AND x.category_id = ?)";

/// Run the enabled rules (of one category, or all) over the messages with
/// the given ids, or over all messages. Adds memberships and returns the
/// number added per category id.
pub(crate) fn apply_rules(
    conn: &Connection,
    category: Option<&str>,
    ids: Option<&[i64]>,
) -> Result<Vec<(String, u64)>> {
    if ids.is_some_and(|i| i.is_empty()) {
        return Ok(Vec::new());
    }
    let ids_json = ids.map(|i| serde_json::to_string(i).expect("ids encode"));
    let now = crate::time::now();
    let mut out: Vec<(String, u64)> = Vec::new();
    for rule in enabled_rules(conn, category)? {
        let sql = match compile_rule(&rule.query, now) {
            Ok(s) => s,
            // Stored rules were checked when saved; one that no longer
            // compiles (after a language change) is skipped, not fatal.
            Err(_) => continue,
        };
        let mut params: Vec<Value> = vec![rule.category_id.clone().into(), rule.id.clone().into()];
        params.extend(sql.params);
        let mut text = format!(
            "INSERT OR IGNORE INTO message_categories (message_id, category_id, source, rule_id)
             SELECT m.id, ?, 'rule', ? FROM messages m WHERE ({})",
            sql.condition
        );
        if let Some(j) = &ids_json {
            text.push_str(" AND m.id IN (SELECT value FROM json_each(?))");
            params.push(j.clone().into());
        }
        text.push_str(" AND ");
        text.push_str(NOT_EXCLUDED);
        params.push(rule.category_id.clone().into());
        let n = conn
            .prepare_cached(&text)?
            .execute(params_from_iter(params))? as u64;
        match out.iter_mut().find(|(c, _)| *c == rule.category_id) {
            Some(e) => e.1 += n,
            None => out.push((rule.category_id, n)),
        }
    }
    Ok(out)
}

/// Of the messages with the given ids, those that an enabled rule with the
/// announcement turned off matches: new mail the user does not want to be
/// told about.
pub(crate) fn silenced(conn: &Connection, ids: &[i64]) -> Result<HashSet<i64>> {
    let mut out = HashSet::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let ids_json = serde_json::to_string(ids).expect("ids encode");
    let now = crate::time::now();
    let queries: Vec<String> = conn
        .prepare("SELECT query FROM rules WHERE enabled = 1 AND notify = 0")?
        .query_map([], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    for text in queries {
        // As in apply_rules: a rule that no longer compiles is skipped.
        let Ok(sql) = compile_rule(&text, now) else {
            continue;
        };
        let mut params: Vec<Value> = sql.params;
        params.push(ids_json.clone().into());
        let mut st = conn.prepare_cached(&format!(
            "SELECT m.id FROM messages m WHERE ({}) AND m.id IN (SELECT value FROM json_each(?))",
            sql.condition
        ))?;
        for id in st.query_map(params_from_iter(params), |r| r.get::<_, i64>(0))? {
            out.insert(id?);
        }
    }
    Ok(out)
}

/// Count, without writing, how many messages the enabled rules of each
/// category would add.
fn count_rule_additions(conn: &Connection, category: Option<&str>) -> Result<Vec<(String, u64)>> {
    let now = crate::time::now();
    let mut by_cat: Vec<(String, Vec<query::Sql>)> = Vec::new();
    for rule in enabled_rules(conn, category)? {
        let Ok(sql) = compile_rule(&rule.query, now) else {
            continue;
        };
        match by_cat.iter_mut().find(|(c, _)| *c == rule.category_id) {
            Some(e) => e.1.push(sql),
            None => by_cat.push((rule.category_id, vec![sql])),
        }
    }
    let mut out = Vec::new();
    for (cat, sqls) in by_cat {
        let mut params: Vec<Value> = Vec::new();
        let mut conds = Vec::new();
        for s in sqls {
            conds.push(format!("({})", s.condition));
            params.extend(s.params);
        }
        params.push(cat.clone().into());
        params.push(cat.clone().into());
        let text = format!(
            "SELECT count(*) FROM messages m WHERE ({}) AND {NOT_EXCLUDED} AND {NOT_MEMBER}",
            conds.join(" OR ")
        );
        let n: i64 = conn.query_row(&text, params_from_iter(params), |r| r.get(0))?;
        out.push((cat, n as u64));
    }
    Ok(out)
}

/// The id of a category given by id or by name (ignoring case).
pub(crate) fn category_id(conn: &Connection, id_or_name: &str) -> Result<String> {
    conn.query_row(
        "SELECT id FROM categories WHERE id = ?1 OR ulower(name) = ulower(?1) ORDER BY id = ?1 DESC LIMIT 1",
        [id_or_name],
        |r| r.get(0),
    )
    .optional()?
    .ok_or_else(|| Error::not_found(format!("no category '{id_or_name}'")))
}

/// Put messages in a category by hand (see [`Core::assign_category`]).
/// Returns the ids that were not in it before.
pub(crate) fn assign(conn: &Connection, cat: &str, message_ids: &[i64]) -> Result<Vec<i64>> {
    let mut added = Vec::new();
    for &id in message_ids {
        let exists: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM messages WHERE id = ?1)",
            [id],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(Error::not_found(format!("no message {id}")));
        }
        let member: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM message_categories WHERE message_id = ?1 AND category_id = ?2)",
            params![id, cat],
            |r| r.get(0),
        )?;
        conn.execute(
            "DELETE FROM category_exclusions WHERE message_id = ?1 AND category_id = ?2",
            params![id, cat],
        )?;
        conn.execute(
            "INSERT INTO message_categories (message_id, category_id, source) VALUES (?1, ?2, 'manual')
             ON CONFLICT (message_id, category_id) DO UPDATE SET source = 'manual', rule_id = NULL",
            params![id, cat],
        )?;
        if !member {
            added.push(id);
        }
    }
    Ok(added)
}

/// Take messages out of a category by hand and record the exclusions.
/// Returns the ids that were in it.
pub(crate) fn unassign(conn: &Connection, cat: &str, message_ids: &[i64]) -> Result<Vec<i64>> {
    let mut removed = Vec::new();
    for &id in message_ids {
        if conn.execute(
            "DELETE FROM message_categories WHERE message_id = ?1 AND category_id = ?2",
            params![id, cat],
        )? > 0
        {
            removed.push(id);
        }
        conn.execute(
            "INSERT OR IGNORE INTO category_exclusions (message_id, category_id)
             SELECT id, ?2 FROM messages WHERE id = ?1",
            params![id, cat],
        )?;
    }
    Ok(removed)
}

fn row_to_rule(r: &rusqlite::Row) -> rusqlite::Result<Rule> {
    Ok(Rule {
        id: r.get(0)?,
        category_id: r.get(1)?,
        query: r.get(2)?,
        enabled: r.get(3)?,
        position: r.get(4)?,
        notify: r.get(5)?,
    })
}

const RULE_COLUMNS: &str = "id, category_id, query, enabled, position, notify";

impl Core {
    pub fn list_categories(&self) -> Result<Vec<Category>> {
        let conn = self.db().conn();
        let mut st = conn.prepare(
            "SELECT c.id, c.name, c.color, c.inbox_policy, c.position,
                    count(m.id), coalesce(sum(m.is_read = 0), 0)
             FROM categories c
             LEFT JOIN message_categories mc ON mc.category_id = c.id
             LEFT JOIN messages m ON m.id = mc.message_id AND m.trashed_at IS NULL
             GROUP BY c.id ORDER BY c.position, c.name",
        )?;
        let mut cats: Vec<Category> = st
            .query_map([], |r| {
                Ok(Category {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    color: r.get(2)?,
                    inbox_policy: InboxPolicy::parse(&r.get::<_, String>(3)?),
                    position: r.get(4)?,
                    rules: Vec::new(),
                    total: r.get::<_, i64>(5)? as u64,
                    unread: r.get::<_, i64>(6)? as u64,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        let mut st = conn.prepare(&format!(
            "SELECT {RULE_COLUMNS} FROM rules ORDER BY position, created_at"
        ))?;
        for rule in st.query_map([], row_to_rule)? {
            let rule = rule?;
            if let Some(c) = cats.iter_mut().find(|c| c.id == rule.category_id) {
                c.rules.push(rule);
            }
        }
        Ok(cats)
    }

    /// A category by id, or by name (ignoring case).
    pub fn get_category(&self, id_or_name: &str) -> Result<Category> {
        let id = category_id(&self.db().conn(), id_or_name)?;
        self.list_categories()?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| Error::not_found(format!("no category '{id_or_name}'")))
    }

    /// Create or change a category. Names are unique, ignoring case,
    /// because queries refer to categories by name.
    pub fn save_category(&self, input: &CategoryInput) -> Result<Category> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err(Error::invalid("a category needs a name"));
        }
        if name.eq_ignore_ascii_case("none") {
            return Err(Error::invalid(
                "'none' is reserved: category:none finds mail in no category",
            ));
        }
        let now = crate::time::now();
        let id = {
            let conn = self.db().conn();
            let clash: Option<String> = conn
                .query_row(
                    "SELECT id FROM categories WHERE ulower(name) = ulower(?1) AND id IS NOT ?2",
                    params![name, input.id],
                    |r| r.get(0),
                )
                .optional()?;
            if clash.is_some() {
                return Err(Error::invalid(format!(
                    "there is already a category named '{name}'"
                )));
            }
            match &input.id {
                Some(id) => {
                    let n = conn.execute(
                        "UPDATE categories SET name = ?2, color = ?3, inbox_policy = ?4, updated_at = ?5 WHERE id = ?1",
                        params![id, name, input.color, input.inbox_policy.as_str(), now],
                    )?;
                    if n == 0 {
                        return Err(Error::not_found("no such category"));
                    }
                    id.clone()
                }
                None => {
                    let id = uuid::Uuid::new_v4().to_string();
                    conn.execute(
                        "INSERT INTO categories (id, name, color, inbox_policy, position, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, (SELECT coalesce(max(position), 0) + 1 FROM categories), ?5, ?5)",
                        params![id, name, input.color, input.inbox_policy.as_str(), now],
                    )?;
                    id
                }
            }
        };
        self.get_category(&id)
    }

    /// Delete a category and its rules. The messages stay; only their
    /// membership goes.
    pub fn delete_category(&self, id_or_name: &str) -> Result<()> {
        let conn = self.db().conn();
        let id = category_id(&conn, id_or_name)?;
        conn.execute("DELETE FROM categories WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Set the order of categories: ids listed first come first.
    pub fn order_categories(&self, ids: &[String]) -> Result<()> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        for (i, id) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE categories SET position = ?2 WHERE id = ?1",
                params![id, i as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Create or change a rule. Saving does not touch existing mail: the
    /// rule applies to new mail, and [`Core::run_rules`] applies it to the
    /// mail already there.
    pub fn save_rule(&self, input: &RuleInput) -> Result<Rule> {
        let filter = check_rule_query(&input.query)?;
        let text = query::print(&Query {
            filter: Some(filter),
            group: None,
            sort: None,
        });
        let now = crate::time::now();
        let conn = self.db().conn();
        let cat = category_id(&conn, &input.category_id)?;
        let id = match &input.id {
            Some(id) => {
                let n = conn.execute(
                    "UPDATE rules SET category_id = ?2, query = ?3, enabled = ?4, updated_at = ?5, notify = ?6 WHERE id = ?1",
                    params![id, cat, text, input.enabled, now, input.notify],
                )?;
                if n == 0 {
                    return Err(Error::not_found("no such rule"));
                }
                id.clone()
            }
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                conn.execute(
                    "INSERT INTO rules (id, category_id, query, enabled, position, created_at, updated_at, notify)
                     VALUES (?1, ?2, ?3, ?4, (SELECT coalesce(max(position), 0) + 1 FROM rules WHERE category_id = ?2), ?5, ?5, ?6)",
                    params![id, cat, text, input.enabled, now, input.notify],
                )?;
                id
            }
        };
        Ok(conn.query_row(
            &format!("SELECT {RULE_COLUMNS} FROM rules WHERE id = ?1"),
            [id],
            row_to_rule,
        )?)
    }

    /// Delete a rule. With `remove_members`, messages the rule put in the
    /// category leave it, unless another rule of the category matches them
    /// or they were put there by hand.
    pub fn delete_rule(&self, id: &str, remove_members: bool) -> Result<CategoryChange> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let (cat, name): (String, String) = tx
            .query_row(
                "SELECT c.id, c.name FROM rules r JOIN categories c ON c.id = r.category_id WHERE r.id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| Error::not_found("no such rule"))?;
        let mut removed = 0;
        if remove_members {
            let ids: Vec<i64> = tx
                .prepare(
                    "SELECT mc.message_id FROM message_categories mc JOIN messages m ON m.id = mc.message_id
                     WHERE mc.rule_id = ?1 AND mc.source = 'rule' AND m.trashed_at IS NULL",
                )?
                .query_map([id], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
            let json = serde_json::to_string(&ids).expect("ids encode");
            tx.execute(
                "DELETE FROM message_categories WHERE category_id = ?1 AND message_id IN (SELECT value FROM json_each(?2))",
                params![cat, json],
            )?;
            tx.execute("DELETE FROM rules WHERE id = ?1", [id])?;
            let back: u64 = apply_rules(&tx, Some(&cat), Some(&ids))?
                .iter()
                .map(|x| x.1)
                .sum();
            removed = ids.len() as u64 - back;
        } else {
            tx.execute("DELETE FROM rules WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(CategoryChange {
            category_id: cat,
            name,
            added: 0,
            removed,
        })
    }

    /// Run the enabled rules of one category, or of all, over all mail
    /// that is not in the trash. Only adds messages. A dry run counts.
    pub fn run_rules(&self, category: Option<&str>, dry_run: bool) -> Result<RuleRun> {
        let mut conn = self.db().conn();
        let cat = category.map(|c| category_id(&conn, c)).transpose()?;
        let counts = if dry_run {
            count_rule_additions(&conn, cat.as_deref())?
        } else {
            let tx = conn.transaction()?;
            let c = apply_rules(&tx, cat.as_deref(), None)?;
            tx.commit()?;
            c
        };
        let names: Vec<(String, String)> = conn
            .prepare("SELECT id, name FROM categories WHERE ?1 IS NULL OR id = ?1 ORDER BY position, name")?
            .query_map([&cat], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(RuleRun {
            dry_run,
            categories: names
                .into_iter()
                .map(|(id, name)| CategoryChange {
                    added: counts.iter().find(|c| c.0 == id).map(|c| c.1).unwrap_or(0),
                    removed: 0,
                    category_id: id,
                    name,
                })
                .collect(),
        })
    }

    /// What a rule with this query would do in a category.
    pub fn preview_rule(&self, category: &str, query_text: &str) -> Result<RulePreview> {
        let sql = compile_rule(query_text, crate::time::now())?;
        let conn = self.db().conn();
        let cat = category_id(&conn, category)?;
        let matches: i64 = conn.query_row(
            &format!("SELECT count(*) FROM messages m WHERE {}", sql.condition),
            params_from_iter(sql.params.iter()),
            |r| r.get(0),
        )?;
        let mut params = sql.params;
        params.push(cat.clone().into());
        params.push(cat.into());
        let would_add: i64 = conn.query_row(
            &format!(
                "SELECT count(*) FROM messages m WHERE ({}) AND {NOT_EXCLUDED} AND {NOT_MEMBER}",
                sql.condition
            ),
            params_from_iter(params),
            |r| r.get(0),
        )?;
        Ok(RulePreview {
            matches: matches as u64,
            would_add: would_add as u64,
        })
    }

    /// Put messages in a category by hand. This clears an earlier manual
    /// removal, and a rule membership becomes a manual one, so it stays if
    /// the rule is deleted. Returns how many were not in it before.
    pub fn assign_category(&self, category: &str, message_ids: &[i64]) -> Result<u64> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let cat = category_id(&tx, category)?;
        let added = assign(&tx, &cat, message_ids)?.len() as u64;
        tx.commit()?;
        Ok(added)
    }

    /// Take messages out of a category by hand. Rules will not put them
    /// back. Returns how many were in it.
    pub fn unassign_category(&self, category: &str, message_ids: &[i64]) -> Result<u64> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let cat = category_id(&tx, category)?;
        let removed = unassign(&tx, &cat, message_ids)?.len() as u64;
        tx.commit()?;
        Ok(removed)
    }

    /// The categories a message is in.
    pub fn message_categories(&self, message_id: i64) -> Result<Vec<Membership>> {
        let conn = self.db().conn();
        let mut st = conn.prepare(
            "SELECT c.id, c.name, mc.source FROM message_categories mc JOIN categories c ON c.id = mc.category_id
             WHERE mc.message_id = ?1 ORDER BY c.position, c.name",
        )?;
        let rows = st.query_map([message_id], |r| {
            Ok(Membership {
                category_id: r.get(0)?,
                name: r.get(1)?,
                source: if r.get::<_, String>(2)? == "manual" {
                    MembershipSource::Manual
                } else {
                    MembershipSource::Rule
                },
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Rules built from one message's features: its sender, the sender's
    /// domain, its mailing list, its subject and its first recipient that
    /// is not one of the user's accounts. Each comes with its match count.
    pub fn suggest_rules(&self, message_id: i64) -> Result<Vec<RuleSuggestion>> {
        let (from, list, base_subject): (String, Option<String>, String) = {
            let conn = self.db().conn();
            conn.query_row(
                "SELECT from_addr, list_id, base_subject FROM messages WHERE id = ?1",
                [message_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or_else(|| Error::not_found(format!("no message {message_id}")))?
        };
        let recipient: Option<String> = {
            let conn = self.db().conn();
            conn.query_row(
                "SELECT a.address FROM message_addresses a WHERE a.message_id = ?1 AND a.kind IN ('to', 'cc')
                   AND a.address != ?2 AND a.address NOT IN (SELECT ulower(email) FROM accounts)
                 ORDER BY a.kind = 'cc', a.position LIMIT 1",
                params![message_id, from],
                |r| r.get(0),
            )
            .optional()?
        };
        let mut out = Vec::new();
        let mut add = |kind: SuggestionKind, field: Field, value: String| -> Result<()> {
            let filter = Expr::term(field, value);
            let q = Query {
                filter: Some(filter),
                group: None,
                sort: None,
            };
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
