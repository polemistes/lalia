// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Wire types for search, views and the query syntax tree.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use lalia_core::query as q;
use lalia_core::views as v;

use crate::{ApiError, ErrorKind};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SearchTarget {
    /// One row per message.
    #[default]
    Messages,
    /// One row per attachment.
    Attachments,
}

impl From<SearchTarget> for q::Target {
    fn from(t: SearchTarget) -> Self {
        match t {
            SearchTarget::Messages => q::Target::Messages,
            SearchTarget::Attachments => q::Target::Attachments,
        }
    }
}

impl From<SearchTarget> for v::ViewTarget {
    fn from(t: SearchTarget) -> Self {
        match t {
            SearchTarget::Messages => v::ViewTarget::Messages,
            SearchTarget::Attachments => v::ViewTarget::Attachments,
        }
    }
}

impl From<v::ViewTarget> for SearchTarget {
    fn from(t: v::ViewTarget) -> Self {
        match t {
            v::ViewTarget::Messages => SearchTarget::Messages,
            v::ViewTarget::Attachments => SearchTarget::Attachments,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum LocationState {
    /// Only on a server.
    Server,
    /// Only on this device.
    Device,
    /// On this device and on a server.
    Both,
    /// Neither: a cached copy whose server copy is gone.
    None,
}

impl From<q::LocationState> for LocationState {
    fn from(l: q::LocationState) -> Self {
        match l {
            q::LocationState::Server => Self::Server,
            q::LocationState::Device => Self::Device,
            q::LocationState::Both => Self::Both,
            q::LocationState::None => Self::None,
        }
    }
}

/// One message in a result list. Dates are Unix seconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MessageRow {
    #[ts(type = "number")]
    pub id: i64,
    #[ts(type = "number")]
    pub thread_id: i64,
    #[ts(type = "number")]
    pub date: i64,
    pub from_name: String,
    pub from_addr: String,
    pub subject: String,
    #[ts(type = "number")]
    pub size: i64,
    pub is_read: bool,
    pub is_flagged: bool,
    pub is_answered: bool,
    pub is_draft: bool,
    pub has_attachments: bool,
    pub list_id: Option<String>,
    pub location: LocationState,
    /// Ids of the message's tags, in the order of the tags.
    pub tags: Vec<String>,
    /// Key of the group the row belongs to, when grouped.
    pub group: Option<String>,
}

impl From<q::MessageRow> for MessageRow {
    fn from(m: q::MessageRow) -> Self {
        Self {
            id: m.id,
            thread_id: m.thread_id,
            date: m.date,
            from_name: m.from_name,
            from_addr: m.from_addr,
            subject: m.subject,
            size: m.size,
            is_read: m.is_read,
            is_flagged: m.is_flagged,
            is_answered: m.is_answered,
            is_draft: m.is_draft,
            has_attachments: m.has_attachments,
            list_id: m.list_id,
            location: m.location.into(),
            tags: m.tags,
            group: m.group,
        }
    }
}

/// One attachment in a result list, with the message it came in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AttachmentRow {
    #[ts(type = "number")]
    pub id: i64,
    #[ts(type = "number")]
    pub message_id: i64,
    pub filename: String,
    pub mime_type: String,
    #[ts(type = "number")]
    pub size: i64,
    pub content_hash: Option<String>,
    pub is_inline: bool,
    pub thumbnail: Option<String>,
    #[ts(type = "number")]
    pub date: i64,
    pub from_name: String,
    pub from_addr: String,
    pub subject: String,
    pub group: Option<String>,
    /// Attachments with the same content outside the trash, this one
    /// included.
    #[ts(type = "number")]
    pub copies: u64,
}

impl From<q::AttachmentRow> for AttachmentRow {
    fn from(a: q::AttachmentRow) -> Self {
        Self {
            id: a.id,
            message_id: a.message_id,
            filename: a.filename,
            mime_type: a.mime_type,
            size: a.size,
            content_hash: a.content_hash,
            is_inline: a.is_inline,
            thumbnail: a.thumbnail,
            date: a.date,
            from_name: a.from_name,
            from_addr: a.from_addr,
            subject: a.subject,
            group: a.group,
            copies: a.copies,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct GroupCount {
    pub key: String,
    #[ts(type = "number")]
    pub count: u64,
}

/// One page of results. `groups` covers all matching rows, not only the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SearchResult {
    /// 0 when the search was made without counts.
    #[ts(type = "number")]
    pub total: u64,
    /// Grouped by thread, the threads on this page; otherwise all groups.
    /// Empty without counts.
    pub groups: Vec<GroupCount>,
    /// How many groups there are in all.
    #[ts(type = "number")]
    pub group_total: u64,
    pub messages: Vec<MessageRow>,
    pub attachments: Vec<AttachmentRow>,
}

impl From<q::SearchResult> for SearchResult {
    fn from(r: q::SearchResult) -> Self {
        Self {
            total: r.total,
            groups: r
                .groups
                .into_iter()
                .map(|g| GroupCount {
                    key: g.key,
                    count: g.count,
                })
                .collect(),
            group_total: r.group_total,
            messages: r.messages.into_iter().map(Into::into).collect(),
            attachments: r.attachments.into_iter().map(Into::into).collect(),
        }
    }
}

/// A saved view: a query, a grouping, a sort order and a layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct View {
    pub id: String,
    pub name: String,
    pub target: SearchTarget,
    /// Query text without `group:` and `sort:`.
    pub query: String,
    pub grouping: Option<String>,
    pub sort: Option<String>,
    /// Layout settings owned by the UI.
    #[ts(type = "Record<string, unknown>")]
    pub layout: serde_json::Value,
    /// `inbox`, `unread`, `sent`, `drafts`, `all`, `attachments` or `trash`
    /// for the built-in views.
    pub builtin: Option<String>,
    #[ts(type = "number")]
    pub position: i64,
}

impl From<v::View> for View {
    fn from(x: v::View) -> Self {
        Self {
            id: x.id,
            name: x.name,
            target: x.target.into(),
            query: x.query,
            grouping: x.grouping,
            sort: x.sort,
            layout: x.layout,
            builtin: x.builtin,
            position: x.position,
        }
    }
}

/// A view to create (without id) or change (with id). `group:` and `sort:`
/// in the query override `grouping` and `sort`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ViewInput {
    #[serde(default)]
    #[ts(optional)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub target: SearchTarget,
    pub query: String,
    #[serde(default)]
    #[ts(optional)]
    pub grouping: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub sort: Option<String>,
    #[serde(default = "empty_object")]
    #[ts(type = "Record<string, unknown>")]
    pub layout: serde_json::Value,
}

fn empty_object() -> serde_json::Value {
    serde_json::Value::Object(Default::default())
}

impl From<ViewInput> for v::ViewInput {
    fn from(x: ViewInput) -> Self {
        Self {
            id: x.id,
            name: x.name,
            target: x.target.into(),
            query: x.query,
            grouping: x.grouping,
            sort: x.sort,
            layout: x.layout,
        }
    }
}

/// A parsed query, for the visual query builder. Field names are the ones
/// used in query text, such as `from` or `attachment:type`; free text has
/// the field `text`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct QueryAst {
    pub filter: Option<QueryExpr>,
    pub group: Option<String>,
    pub sort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "op", rename_all = "snake_case")]
#[ts(export)]
pub enum QueryExpr {
    And { items: Vec<QueryExpr> },
    Or { items: Vec<QueryExpr> },
    Not { item: Box<QueryExpr> },
    Term { field: String, value: String },
}

impl From<q::Expr> for QueryExpr {
    fn from(e: q::Expr) -> Self {
        match e {
            q::Expr::And(v) => Self::And {
                items: v.into_iter().map(Into::into).collect(),
            },
            q::Expr::Or(v) => Self::Or {
                items: v.into_iter().map(Into::into).collect(),
            },
            q::Expr::Not(x) => Self::Not {
                item: Box::new((*x).into()),
            },
            q::Expr::Term(t) => Self::Term {
                field: match t.field {
                    q::Field::Text => "text".to_owned(),
                    f => f.name().to_owned(),
                },
                value: t.value,
            },
        }
    }
}

impl TryFrom<QueryExpr> for q::Expr {
    type Error = ApiError;

    fn try_from(e: QueryExpr) -> Result<Self, ApiError> {
        let list = |v: Vec<QueryExpr>| -> Result<Vec<q::Expr>, ApiError> {
            if v.is_empty() {
                return Err(ApiError {
                    kind: ErrorKind::InvalidInput,
                    message: "an AND or OR group needs at least one item".into(),
                });
            }
            v.into_iter().map(TryInto::try_into).collect()
        };
        Ok(match e {
            QueryExpr::And { items } => q::Expr::And(list(items)?),
            QueryExpr::Or { items } => q::Expr::Or(list(items)?),
            QueryExpr::Not { item } => q::Expr::Not(Box::new((*item).try_into()?)),
            QueryExpr::Term { field, value } => {
                let f = match field.as_str() {
                    "text" | "" => Some(q::Field::Text),
                    name => q::Field::from_name(name),
                };
                let f = f.ok_or_else(|| ApiError {
                    kind: ErrorKind::InvalidInput,
                    message: format!("unknown field '{field}'"),
                })?;
                q::Expr::Term(q::Term { field: f, value })
            }
        })
    }
}

impl From<q::Query> for QueryAst {
    fn from(x: q::Query) -> Self {
        Self {
            filter: x.filter.map(Into::into),
            group: x.group,
            sort: x.sort,
        }
    }
}

impl TryFrom<QueryAst> for q::Query {
    type Error = ApiError;

    fn try_from(x: QueryAst) -> Result<Self, ApiError> {
        Ok(Self {
            filter: x.filter.map(TryInto::try_into).transpose()?,
            group: x.group,
            sort: x.sort,
        })
    }
}
