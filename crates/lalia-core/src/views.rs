// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Views: a query, a grouping, a sort order and a layout. The inbox, saved
//! searches and the attachment browser are all views.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::query::{self, Expr, Query, SearchOptions, SearchResult, Target};
use crate::scope::Scope;
use crate::{Core, Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewTarget {
    Messages,
    Attachments,
}

impl ViewTarget {
    fn as_str(self) -> &'static str {
        match self {
            ViewTarget::Messages => "messages",
            ViewTarget::Attachments => "attachments",
        }
    }

    fn parse(s: &str) -> ViewTarget {
        if s == "attachments" {
            ViewTarget::Attachments
        } else {
            ViewTarget::Messages
        }
    }

    pub fn target(self) -> Target {
        match self {
            ViewTarget::Messages => Target::Messages,
            ViewTarget::Attachments => Target::Attachments,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub id: String,
    pub name: String,
    pub target: ViewTarget,
    /// Query text without `group:` and `sort:`; those are stored apart.
    pub query: String,
    pub grouping: Option<String>,
    pub sort: Option<String>,
    /// Layout settings owned by the UI (columns, header fields, mode).
    pub layout: serde_json::Value,
    /// Set for the built-in views: `inbox`, `unread`, `sent`, `drafts`, `all`,
    /// `attachments` and `trash`.
    pub builtin: Option<String>,
    pub position: i64,
}

/// A view to create (no id) or update (with id).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewInput {
    pub id: Option<String>,
    pub name: String,
    pub target: ViewTarget,
    /// May contain `group:` and `sort:`, which override `grouping` and `sort`.
    pub query: String,
    pub grouping: Option<String>,
    pub sort: Option<String>,
    pub layout: serde_json::Value,
}

const BUILTIN: &[(&str, &str, ViewTarget, &str, Option<&str>)] = &[
    ("inbox", "Inbox", ViewTarget::Messages, "in:inbox", None),
    (
        "unread",
        "Unread",
        ViewTarget::Messages,
        "is:unread -is:mine -box:junk",
        None,
    ),
    ("sent", "Sent", ViewTarget::Messages, "in:sent", None),
    ("drafts", "Drafts", ViewTarget::Messages, "in:drafts", None),
    ("all", "All mail", ViewTarget::Messages, "", None),
    (
        "attachments",
        "Attachments",
        ViewTarget::Attachments,
        "",
        Some("type"),
    ),
    ("trash", "Trash", ViewTarget::Messages, "in:trash", None),
];

fn row_to_view(r: &rusqlite::Row) -> rusqlite::Result<View> {
    let layout: String = r.get(6)?;
    Ok(View {
        id: r.get(0)?,
        name: r.get(1)?,
        target: ViewTarget::parse(&r.get::<_, String>(2)?),
        query: r.get(3)?,
        grouping: r.get(4)?,
        sort: r.get(5)?,
        layout: serde_json::from_str(&layout)
            .unwrap_or(serde_json::Value::Object(Default::default())),
        builtin: r.get(7)?,
        position: r.get(8)?,
    })
}

const VIEW_COLUMNS: &str = "id, name, target, query, grouping, sort, layout, builtin, position";

impl Core {
    /// Create the built-in views that are missing, and keep them in order at
    /// the top.
    pub(crate) fn ensure_builtin_views(&self) -> Result<()> {
        let conn = self.db().conn();
        let now = crate::time::now();
        for (i, (key, name, target, q, group)) in BUILTIN.iter().enumerate() {
            let position = i as i64 - 100;
            let exists: Option<i64> = conn
                .query_row(
                    "SELECT position FROM views WHERE builtin = ?1",
                    [key],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_some_and(|p| p != position) {
                conn.execute(
                    "UPDATE views SET position = ?2 WHERE builtin = ?1",
                    params![key, position],
                )?;
            }
            if exists.is_none() {
                conn.execute(
                    "INSERT INTO views (id, name, target, query, grouping, layout, builtin, position, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, '{}', ?6, ?7, ?8, ?8)",
                    params![
                        uuid::Uuid::new_v4().to_string(),
                        name,
                        target.as_str(),
                        q,
                        group,
                        key,
                        position,
                        now
                    ],
                )?;
            }
        }
        Ok(())
    }

    pub fn list_views(&self) -> Result<Vec<View>> {
        let conn = self.db().conn();
        let mut st = conn.prepare(&format!(
            "SELECT {VIEW_COLUMNS} FROM views ORDER BY position, name"
        ))?;
        let rows = st.query_map([], row_to_view)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn get_view(&self, id: &str) -> Result<View> {
        let conn = self.db().conn();
        conn.query_row(
            &format!("SELECT {VIEW_COLUMNS} FROM views WHERE id = ?1 OR builtin = ?1"),
            [id],
            row_to_view,
        )
        .optional()?
        .ok_or_else(|| Error::not_found("no such view"))
    }

    /// Create or update a view. The query is checked; `group:` and `sort:`
    /// in it are moved to the view's grouping and sort.
    pub fn save_view(&self, input: &ViewInput) -> Result<View> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err(Error::invalid("a view needs a name"));
        }
        let mut q = query::parse(&input.query)?;
        let grouping = q
            .group
            .take()
            .or_else(|| input.grouping.clone())
            .filter(|g| g != "none");
        let sort = q.sort.take().or_else(|| input.sort.clone());
        // Check everything compiles before saving.
        let check = Query {
            filter: q.filter.clone(),
            group: grouping.clone(),
            sort: sort.clone(),
        };
        self.search_query(
            &check,
            &SearchOptions {
                target: input.target.target(),
                limit: 0,
                ..SearchOptions::default()
            },
        )?;
        let text = query::print(&Query {
            filter: q.filter,
            group: None,
            sort: None,
        });
        if !input.layout.is_object() {
            return Err(Error::invalid("layout must be a JSON object"));
        }
        let layout = input.layout.to_string();
        let now = crate::time::now();
        let id = {
            let conn = self.db().conn();
            match &input.id {
                Some(id) => {
                    let n = conn.execute(
                        "UPDATE views SET name = ?2, target = ?3, query = ?4, grouping = ?5, sort = ?6, layout = ?7, updated_at = ?8
                         WHERE id = ?1",
                        params![id, name, input.target.as_str(), text, grouping, sort, layout, now],
                    )?;
                    if n == 0 {
                        return Err(Error::not_found("no such view"));
                    }
                    id.clone()
                }
                None => {
                    let id = uuid::Uuid::new_v4().to_string();
                    let pos: i64 = conn.query_row(
                        "SELECT coalesce(max(position), 0) + 1 FROM views",
                        [],
                        |r| r.get(0),
                    )?;
                    conn.execute(
                        "INSERT INTO views (id, name, target, query, grouping, sort, layout, position, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
                        params![id, name, input.target.as_str(), text, grouping, sort, layout, pos, now],
                    )?;
                    id
                }
            }
        };
        self.get_view(&id)
    }

    pub fn delete_view(&self, id: &str) -> Result<()> {
        let v = self.get_view(id)?;
        if v.builtin.is_some() {
            return Err(Error::invalid("built-in views cannot be deleted"));
        }
        self.db()
            .conn()
            .execute("DELETE FROM views WHERE id = ?1", [&v.id])?;
        Ok(())
    }

    /// Run a view. `extra` is a query that narrows it (search within the
    /// view); its `group:` and `sort:` override the view's. `scope` narrows
    /// it further.
    pub fn run_view(
        &self,
        id: &str,
        extra: Option<&str>,
        scope: &Scope,
        offset: u64,
        limit: u64,
    ) -> Result<SearchResult> {
        let v = self.get_view(id)?;
        let base = query::parse(&v.query)?;
        let extra = match extra {
            Some(e) => query::parse(e)?,
            None => Query::default(),
        };
        let filter = match (base.filter, extra.filter) {
            (Some(a), Some(b)) => Some(Expr::And(vec![a, b])),
            (a, b) => a.or(b),
        };
        let q = Query {
            filter,
            group: extra.group,
            sort: extra.sort,
        };
        self.search_query(
            &q,
            &SearchOptions {
                target: v.target.target(),
                scope: scope.clone(),
                offset,
                limit,
                default_group: v.grouping,
                default_sort: v.sort,
                counts: true,
            },
        )
    }
}
