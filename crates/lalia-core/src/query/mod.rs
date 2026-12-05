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
pub use compile::{Compiler, Sql, Target};
pub use parse::{parse, print};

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
    /// Rows matching (with grouping by category, a message in two
    /// categories counts twice).
    pub total: u64,
    pub groups: Vec<GroupCount>,
    pub messages: Vec<MessageRow>,
    pub attachments: Vec<AttachmentRow>,
}

#[derive(Debug, Clone)]
pub struct SearchOptions {
    pub target: Target,
    pub offset: u64,
    pub limit: u64,
    /// Grouping and sort to use when the query has no directive.
    pub default_group: Option<String>,
    pub default_sort: Option<String>,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            target: Target::Messages,
            offset: 0,
            limit: 200,
            default_group: None,
            default_sort: None,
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
        // date of the thread's latest message.
        "thread" => (
            "printf('%012d:%d', (SELECT coalesce(max(t.date), 0) FROM messages t WHERE t.thread_id = m.thread_id AND t.trashed_at IS NULL), m.thread_id)".into(),
            true,
            "",
        ),
        "category" => (
            "coalesce(gc.name, '')".into(),
            false,
            " LEFT JOIN message_categories gmc ON gmc.message_id = m.id LEFT JOIN categories gc ON gc.id = gmc.category_id",
        ),
        "type" if target == Target::Attachments => ("a.mime_type".into(), false, ""),
        "type" => return Err(Error::invalid("group:type is for attachment views")),
        _ => {
            return Err(Error::invalid(format!(
                "unknown grouping '{group}' (use none, year, month, day, sender, domain, list, thread, category{})",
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
    let col = match (key, target) {
        ("date", _) => "m.date".to_string(),
        ("size", Target::Messages) => "m.size".into(),
        ("size", Target::Attachments) | ("attachment-size", Target::Attachments) => "a.size".into(),
        ("attachment-size", Target::Messages) => {
            "(SELECT coalesce(max(x.size), 0) FROM attachments x WHERE x.message_id = m.id)".into()
        }
        ("from", _) | ("sender", _) => "m.from_addr".into(),
        ("subject", _) => "m.base_subject".into(),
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
    let tie = match target {
        Target::Messages => "m.id",
        Target::Attachments => "a.id",
    };
    let dir = if desc { "DESC" } else { "ASC" };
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
        Compiler::new(target, crate::time::now()).compile(query)
    }

    /// Ids of the messages matching `query`, in no particular order. Used by
    /// rules and bulk actions.
    pub fn matching_ids(&self, query: &Query) -> Result<Vec<i64>> {
        let sql = self.compile_query(query, Target::Messages)?;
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
        let sql = self.compile_query(query, target)?;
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
        let gsel = gexpr.clone().unwrap_or_else(|| "NULL".into());
        let gorder = match &gexpr {
            Some(e) => format!("{e} {}, ", if gdesc { "DESC" } else { "ASC" }),
            None => String::new(),
        };
        let conn = self.db().conn();
        let params: Vec<Value> = sql.params.clone();

        let total: i64 = conn.query_row(
            &format!("SELECT count(*) FROM {from} WHERE {}", sql.condition),
            params_from_iter(params.iter()),
            |r| r.get(0),
        )?;

        let mut groups = Vec::new();
        if let Some(e) = &gexpr {
            let mut st = conn.prepare(&format!(
                "SELECT {e} AS g, count(*) FROM {from} WHERE {} GROUP BY g ORDER BY g {}",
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
        }

        let mut page_params = params.clone();
        page_params.push(Value::from(opts.limit.min(10_000) as i64));
        page_params.push(Value::from(opts.offset as i64));
        let mut result = SearchResult {
            total: total as u64,
            groups,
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
                        group: r.get(14)?,
                    })
                })?;
                for row in rows {
                    result.messages.push(row?);
                }
            }
            Target::Attachments => {
                let mut st = conn.prepare(&format!(
                    "SELECT a.id, a.message_id, a.filename, a.mime_type, a.size, a.content_hash, a.is_inline, nullif(a.thumbnail, ''),
                            m.date, m.from_name, m.from_addr, m.subject, {gsel},
                            (SELECT count(*) FROM attachments c JOIN messages cm ON cm.id = c.message_id
                              WHERE c.content_hash = a.content_hash AND cm.trashed_at IS NULL)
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
                        copies: r.get::<_, i64>(13)? as u64,
                    })
                })?;
                for row in rows {
                    result.attachments.push(row?);
                }
            }
        }
        Ok(result)
    }
}
