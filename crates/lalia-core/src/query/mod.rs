// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The query language: one language for search, rules, views and bulk
//! actions. See `parse` for the grammar and `compile` for the meaning of
//! each field.

pub mod ast;
pub mod compile;
pub mod parse;

use rusqlite::params_from_iter;
use rusqlite::types::Value;
use serde::Serialize;

pub use ast::{Expr, Field, Query, Term};
pub(crate) use compile::like_escape;
pub use compile::{Compiler, Sql, Target};
pub use parse::{parse, print};

use crate::scope::Scope;
use crate::{Core, Error, Result};

/// A message has a duplicate: another message (not trashed) with the same
/// Message-ID, or with the same sender, date and body text (the same
/// unreadable Date header text when the date could not be read).
pub const DUPLICATE_SQL: &str = "m.id IN (
    SELECT x.id FROM messages x JOIN messages d ON d.message_id = x.message_id
     WHERE d.id != x.id AND d.trashed_at IS NULL
    UNION
    SELECT x.id FROM messages x JOIN messages d ON d.body_hash = x.body_hash AND d.from_addr = x.from_addr
      AND ((x.bad_date IS NULL AND d.bad_date IS NULL AND d.date = x.date) OR d.bad_date = x.bad_date)
     WHERE d.id != x.id AND d.trashed_at IS NULL)";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LocationState {
    /// Only on a server.
    Server,
    /// Only on this device.
    Device,
    Both,
    /// Neither: a cached copy whose server copy is gone.
    None,
}

/// One message in a result list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MessageRow {
    pub id: i64,
    pub thread_id: i64,
    pub date: i64,
    pub from_name: String,
    pub from_addr: String,
    pub subject: String,
    pub size: i64,
    pub is_read: bool,
    pub is_flagged: bool,
    pub is_answered: bool,
    pub is_draft: bool,
    pub has_attachments: bool,
    pub list_id: Option<String>,
    pub location: LocationState,
    /// Ids of the tags on the message, in the order of the tags.
    pub tags: Vec<String>,
    /// Key of the group the row belongs to, when grouped.
    pub group: Option<String>,
}

/// One attachment in a result list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AttachmentRow {
    pub id: i64,
    pub message_id: i64,
    pub filename: String,
    pub mime_type: String,
    pub size: i64,
    pub content_hash: Option<String>,
    pub is_inline: bool,
    pub thumbnail: Option<String>,
    pub date: i64,
    pub from_name: String,
    pub from_addr: String,
    pub subject: String,
    pub group: Option<String>,
    /// Attachments with the same content, in mail outside the trash (this
    /// one included).
    pub copies: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GroupCount {
    pub key: String,
    pub count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SearchResult {
    /// Rows matching.
    pub total: u64,
    /// Group counts. Grouped by thread, only for the threads on this page;
    /// otherwise for all groups. Empty without `counts`.
    pub groups: Vec<GroupCount>,
    /// How many groups there are in all.
    pub group_total: u64,
    pub messages: Vec<MessageRow>,
    pub attachments: Vec<AttachmentRow>,
}

#[derive(Debug, Clone)]
pub struct SearchOptions {
    pub target: Target,
    /// Narrows the result.
    pub scope: Scope,
    pub offset: u64,
    pub limit: u64,
    /// Grouping and sort to use when the query has no directive.
    pub default_group: Option<String>,
    pub default_sort: Option<String>,
    /// Count the total and the groups. Pages after the first can leave
    /// this out: counting is most of the cost of a page in a large result.
    pub counts: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            target: Target::Messages,
            scope: Scope::default(),
            offset: 0,
            limit: 200,
            default_group: None,
            default_sort: None,
            counts: true,
        }
    }
}

/// SQL expression of a group key, and whether groups sort newest first.
fn group_expr(group: &str, target: Target) -> Result<(String, bool, &'static str)> {
    let date = "m.date";
    Ok(match group {
        "year" => (format!("strftime('%Y', {date}, 'unixepoch')"), true, ""),
        "month" => (format!("strftime('%Y-%m', {date}, 'unixepoch')"), true, ""),
        "day" => (
            format!("strftime('%Y-%m-%d', {date}, 'unixepoch')"),
            true,
            "",
        ),
        "sender" | "from" => ("m.from_addr".into(), false, ""),
        "domain" => (
            "substr(m.from_addr, instr(m.from_addr, '@') + 1)".into(),
            false,
            "",
        ),
        "list" => ("coalesce(m.list_id, '')".into(), false, ""),
        // Threads with the newest message first: the key starts with the
        // date of the thread's latest message (see thread_dates in the
        // schema; search_query sorts on its index rather than on the key).
        "thread" => (
            "printf('%012d:%d', gt.latest, m.thread_id)".into(),
            true,
            " JOIN thread_dates gt ON gt.thread_id = m.thread_id",
        ),
        "box" => (
            "coalesce(gb.name, '')".into(),
            false,
            " LEFT JOIN box_messages gbm ON gbm.message_id = m.id LEFT JOIN boxes gb ON gb.id = gbm.box_id",
        ),
        "type" if target == Target::Attachments => ("a.mime_type".into(), false, ""),
        "type" => return Err(Error::invalid("group:type is for attachment views")),
        _ => {
            return Err(Error::invalid(format!(
                "unknown grouping '{group}' (use none, year, month, day, sender, domain, list, thread, box{})",
                if target == Target::Attachments {
                    " or type"
                } else {
                    ""
                }
            )));
        }
    })
}

fn sort_expr(sort: &str, target: Target) -> Result<String> {
    let (key, desc) = match sort.strip_suffix("-desc") {
        Some(k) => (k, true),
        None => (sort.strip_suffix("-asc").unwrap_or(sort), false),
    };
    let tie = match target {
        Target::Messages => "m.id",
        Target::Attachments => "a.id",
    };
    let dir = if desc { "DESC" } else { "ASC" };
    // By words: as they are shown, without regard to case, and what has the
    // same with the newest first, whichever way the words go.
    let words = match key {
        // The name, or the address of those who have none.
        "from" | "sender" => Some(format!(
            "ulower(CASE WHEN m.from_name = '' THEN m.from_addr ELSE m.from_name END) {dir}, m.from_addr {dir}"
        )),
        "subject" => Some(format!("ulower(m.base_subject) {dir}")),
        _ => None,
    };
    if let Some(words) = words {
        return Ok(format!("{words}, m.date DESC, {tie} DESC"));
    }
    let col = match (key, target) {
        ("date", _) => "m.date".to_string(),
        ("size", Target::Messages) => "m.size".into(),
        ("size", Target::Attachments) | ("attachment-size", Target::Attachments) => "a.size".into(),
        ("attachment-size", Target::Messages) => {
            "(SELECT coalesce(max(x.size), 0) FROM attachments x WHERE x.message_id = m.id)".into()
        }
        ("name", Target::Attachments) => "a.filename".into(),
        ("type", Target::Attachments) => "a.mime_type".into(),
        _ => {
            return Err(Error::invalid(format!(
                "unknown sort '{sort}' (use date, size, from, subject, attachment-size{}, each optionally with -desc)",
                if target == Target::Attachments {
                    ", name, type"
                } else {
                    ""
                }
            )));
        }
    };
    Ok(format!("{col} {dir}, {tie} {dir}"))
}

const LOCATION_SQL: &str = "CASE WHEN EXISTS (SELECT 1 FROM locations l WHERE l.message_id = m.id)
    THEN (CASE WHEN m.kept = 1 THEN 'both' ELSE 'server' END)
    ELSE (CASE WHEN m.kept = 1 THEN 'device' ELSE 'none' END) END";

fn location_state(s: &str) -> LocationState {
    match s {
        "server" => LocationState::Server,
        "device" => LocationState::Device,
        "both" => LocationState::Both,
        _ => LocationState::None,
    }
}

impl Core {
    /// Compile query text for a target.
    pub fn compile_query(&self, query: &Query, target: Target) -> Result<Sql> {
        Compiler::new(target, crate::time::now(), &self.own_addresses()?).compile(query)
    }

    /// Ids of the messages matching `query`, in no particular order. Used by
    /// rules and bulk actions.
    pub fn matching_ids(&self, query: &Query) -> Result<Vec<i64>> {
        self.matching_ids_in(query, &Scope::default())
    }

    /// Ids of the messages in `scope` matching `query`.
    pub fn matching_ids_in(&self, query: &Query, scope: &Scope) -> Result<Vec<i64>> {
        let sql = scope.narrow(self.compile_query(query, Target::Messages)?);
        let conn = self.db().conn();
        let mut st = conn.prepare(&format!(
            "SELECT m.id FROM messages m WHERE {}",
            sql.condition
        ))?;
        let ids = st
            .query_map(params_from_iter(sql.params.iter()), |r| r.get(0))?
            .collect::<std::result::Result<Vec<i64>, _>>()?;
        Ok(ids)
    }

    /// Run a search.
    pub fn search(&self, text: &str, opts: &SearchOptions) -> Result<SearchResult> {
        let query = parse(text)?;
        self.search_query(&query, opts)
    }

    pub fn search_query(&self, query: &Query, opts: &SearchOptions) -> Result<SearchResult> {
        let target = opts.target;
        let sql = opts.scope.narrow(self.compile_query(query, target)?);
        let group = query
            .group
            .clone()
            .or_else(|| opts.default_group.clone())
            .filter(|g| g != "none");
        let sort = query
            .sort
            .clone()
            .or_else(|| opts.default_sort.clone())
            .unwrap_or_else(|| "date-desc".into());
        let order = sort_expr(&sort, target)?;
        let (gexpr, gdesc, gjoin) = match &group {
            Some(g) => {
                let (e, d, j) = group_expr(g, target)?;
                (Some(e), d, j)
            }
            None => (None, false, ""),
        };
        let from = match target {
            Target::Messages => format!("messages m{gjoin}"),
            Target::Attachments => {
                format!("attachments a JOIN messages m ON m.id = a.message_id{gjoin}")
            }
        };
        let by_thread = group.as_deref() == Some("thread");
        let gsel = gexpr.clone().unwrap_or_else(|| "NULL".into());
        let gorder = match &gexpr {
            // The same order as the key, on the index of thread_dates.
            Some(_) if by_thread => "gt.latest DESC, gt.thread_id DESC, ".into(),
            Some(e) => format!("{e} {}, ", if gdesc { "DESC" } else { "ASC" }),
            None => String::new(),
        };
        // A row per message or attachment; grouping never adds rows.
        let count_from = match target {
            Target::Messages => "messages m",
            Target::Attachments => "attachments a JOIN messages m ON m.id = a.message_id",
        };
        let conn = self.db().conn();
        let params: Vec<Value> = sql.params.clone();

        let total: i64 = if opts.counts {
            conn.query_row(
                &format!("SELECT count(*) FROM {count_from} WHERE {}", sql.condition),
                params_from_iter(params.iter()),
                |r| r.get(0),
            )?
        } else {
            0
        };

        // Thread counts come from the page, below.
        let page_threads = by_thread && target == Target::Messages;
        let mut groups = Vec::new();
        let mut group_total = 0;
        if page_threads && opts.counts {
            group_total = conn.query_row(
                &format!(
                    "SELECT count(DISTINCT m.thread_id) FROM messages m WHERE {}",
                    sql.condition
                ),
                params_from_iter(params.iter()),
                |r| r.get::<_, i64>(0),
            )? as u64;
        }
        if let Some(e) = gexpr.as_ref().filter(|_| opts.counts && !page_threads) {
            // The unary + keeps SQLite from grouping along an index on the
            // key (the sender, say): that visits every row in random order
            // to check the condition, and on 200,000 messages was 2.5 times
            // slower than reading the table and sorting the keys.
            let mut st = conn.prepare(&format!(
                "SELECT +({e}) AS g, count(*) FROM {from} WHERE {} GROUP BY g ORDER BY g {}",
                sql.condition,
                if gdesc { "DESC" } else { "ASC" }
            ))?;
            let rows = st.query_map(params_from_iter(params.iter()), |r| {
                Ok(GroupCount {
                    key: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    count: r.get::<_, i64>(1)? as u64,
                })
            })?;
            for g in rows {
                groups.push(g?);
            }
            group_total = groups.len() as u64;
        }

        let mut page_params = params.clone();
        page_params.push(Value::from(opts.limit.min(10_000) as i64));
        page_params.push(Value::from(opts.offset as i64));
        let mut result = SearchResult {
            total: total as u64,
            groups,
            group_total,
            ..SearchResult::default()
        };
        match target {
            Target::Messages => {
                let mut st = conn.prepare(&format!(
                    "SELECT m.id, m.thread_id, m.date, m.from_name, m.from_addr, m.subject, m.size,
                            m.is_read, m.is_flagged, m.is_answered, m.is_draft, m.has_attachments, m.list_id,
                            {LOCATION_SQL}, {gsel}
                     FROM {from} WHERE {} ORDER BY {gorder}{order} LIMIT ? OFFSET ?",
                    sql.condition
                ))?;
                let rows = st.query_map(params_from_iter(page_params.iter()), |r| {
                    Ok(MessageRow {
                        id: r.get(0)?,
                        thread_id: r.get::<_, Option<i64>>(1)?.unwrap_or_default(),
                        date: r.get(2)?,
                        from_name: r.get(3)?,
                        from_addr: r.get(4)?,
                        subject: r.get(5)?,
                        size: r.get(6)?,
                        is_read: r.get(7)?,
                        is_flagged: r.get(8)?,
                        is_answered: r.get(9)?,
                        is_draft: r.get(10)?,
                        has_attachments: r.get(11)?,
                        list_id: r.get(12)?,
                        location: location_state(&r.get::<_, String>(13)?),
                        tags: Vec::new(),
                        group: r.get(14)?,
                    })
                })?;
                for row in rows {
                    result.messages.push(row?);
                }
                let ids: Vec<i64> = result.messages.iter().map(|m| m.id).collect();
                let mut marks = crate::tags::marks(&conn, &ids)?;
                for m in &mut result.messages {
                    if let Some(tags) = marks.remove(&m.id) {
                        m.tags = tags.into_iter().map(|t| t.id).collect();
                    }
                }
                if page_threads && !result.messages.is_empty() {
                    let mut keys: Vec<(i64, String)> = Vec::new();
                    for m in &result.messages {
                        if keys.last().map(|k| k.0) != Some(m.thread_id) {
                            keys.push((m.thread_id, m.group.clone().unwrap_or_default()));
                        }
                    }
                    keys.dedup_by_key(|k| k.0);
                    let marks = vec!["?"; keys.len()].join(",");
                    let mut args = params.clone();
                    args.extend(keys.iter().map(|k| Value::from(k.0)));
                    let mut st = conn.prepare(&format!(
                        "SELECT m.thread_id, count(*) FROM messages m WHERE ({}) AND m.thread_id IN ({marks}) GROUP BY m.thread_id",
                        sql.condition
                    ))?;
                    let counts: std::collections::HashMap<i64, u64> = st
                        .query_map(params_from_iter(args.iter()), |r| {
                            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? as u64))
                        })?
                        .collect::<rusqlite::Result<_>>()?;
                    result.groups = keys
                        .into_iter()
                        .map(|(t, key)| GroupCount {
                            key,
                            count: counts.get(&t).copied().unwrap_or(0),
                        })
                        .collect();
                }
            }
            Target::Attachments => {
                let mut st = conn.prepare(&format!(
                    "SELECT a.id, a.message_id, a.filename, a.mime_type, a.size, a.content_hash, a.is_inline, nullif(a.thumbnail, ''),
                            m.date, m.from_name, m.from_addr, m.subject, {gsel}
                     FROM {from} WHERE {} ORDER BY {gorder}{order} LIMIT ? OFFSET ?",
                    sql.condition
                ))?;
                let rows = st.query_map(params_from_iter(page_params.iter()), |r| {
                    Ok(AttachmentRow {
                        id: r.get(0)?,
                        message_id: r.get(1)?,
                        filename: r.get(2)?,
                        mime_type: r.get(3)?,
                        size: r.get(4)?,
                        content_hash: r.get(5)?,
                        is_inline: r.get(6)?,
                        thumbnail: r.get(7)?,
                        date: r.get(8)?,
                        from_name: r.get(9)?,
                        from_addr: r.get(10)?,
                        subject: r.get(11)?,
                        group: r.get(12)?,
                        copies: 0,
                    })
                })?;
                for row in rows {
                    result.attachments.push(row?);
                }
                // Copies are counted for the rows on the page only, after
                // sorting: a common file (a logo in every newsletter) has
                // thousands, and counting them for every match was slow.
                let hashes: Vec<&str> = {
                    let mut h: Vec<&str> = result
                        .attachments
                        .iter()
                        .filter_map(|a| a.content_hash.as_deref())
                        .collect();
                    h.sort_unstable();
                    h.dedup();
                    h
                };
                let mut copies = std::collections::HashMap::new();
                if !hashes.is_empty() {
                    let marks = vec!["?"; hashes.len()].join(",");
                    let mut st = conn.prepare(&format!(
                        "SELECT c.content_hash, count(*) FROM attachments c JOIN messages cm ON cm.id = c.message_id
                         WHERE c.content_hash IN ({marks}) AND cm.trashed_at IS NULL GROUP BY c.content_hash"
                    ))?;
                    let rows = st.query_map(params_from_iter(hashes.iter()), |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
                    })?;
                    for row in rows {
                        let (h, n) = row?;
                        copies.insert(h, n);
                    }
                }
                for a in &mut result.attachments {
                    if let Some(h) = &a.content_hash {
                        a.copies = copies.get(h).copied().unwrap_or(0);
                    }
                }
            }
        }
        Ok(result)
    }
}
