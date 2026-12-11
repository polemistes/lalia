// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Syntax tree of the query language.

use serde::{Deserialize, Serialize};

/// A search field. The text form is what users type before the colon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Field {
    /// Free text: any indexed text (subject, addresses, body, attachment names).
    Text,
    From,
    To,
    Cc,
    Bcc,
    /// To, Cc or Bcc.
    Recipient,
    /// Any address header.
    Address,
    /// Sender's domain (or a subdomain of it).
    Domain,
    List,
    Subject,
    Body,
    /// The box a message is in, by name or id; `none` for mail in no box.
    Box,
    Has,
    Is,
    In,
    /// A Lalia tag, by name or id; `none` for mail without tags.
    Tag,
    /// An IMAP keyword, whether it stands for a tag or not.
    Keyword,
    /// What the folder the mail is in (or was imported from) is for.
    Role,
    Larger,
    Smaller,
    Before,
    After,
    Date,
    Older,
    Newer,
    Location,
    Folder,
    Account,
    AttachmentType,
    AttachmentName,
    AttachmentLarger,
    AttachmentSmaller,
    /// The attachment's content hash (SHA-256 hex): the same file.
    AttachmentHash,
    /// Mail to or from any member of a contact group, by name or id.
    ContactGroup,
    /// Mail to or from any address of a contact, given by name, id or one
    /// of its addresses.
    Contact,
    Duplicate,
    Id,
    Thread,
    MessageId,
}

impl Field {
    pub const ALL: &'static [Field] = &[
        Field::From,
        Field::To,
        Field::Cc,
        Field::Bcc,
        Field::Recipient,
        Field::Address,
        Field::Domain,
        Field::List,
        Field::Subject,
        Field::Body,
        Field::Box,
        Field::Has,
        Field::Is,
        Field::In,
        Field::Tag,
        Field::Keyword,
        Field::Role,
        Field::Larger,
        Field::Smaller,
        Field::Before,
        Field::After,
        Field::Date,
        Field::Older,
        Field::Newer,
        Field::Location,
        Field::Folder,
        Field::Account,
        Field::AttachmentType,
        Field::AttachmentName,
        Field::AttachmentLarger,
        Field::AttachmentSmaller,
        Field::AttachmentHash,
        Field::ContactGroup,
        Field::Contact,
        Field::Duplicate,
        Field::Id,
        Field::Thread,
        Field::MessageId,
    ];

    /// The name typed before the colon. `Text` has none.
    pub fn name(self) -> &'static str {
        match self {
            Field::Text => "",
            Field::From => "from",
            Field::To => "to",
            Field::Cc => "cc",
            Field::Bcc => "bcc",
            Field::Recipient => "recipient",
            Field::Address => "address",
            Field::Domain => "domain",
            Field::List => "list",
            Field::Subject => "subject",
            Field::Body => "body",
            Field::Box => "box",
            Field::Has => "has",
            Field::Is => "is",
            Field::In => "in",
            Field::Tag => "tag",
            Field::Keyword => "keyword",
            Field::Role => "role",
            Field::Larger => "larger",
            Field::Smaller => "smaller",
            Field::Before => "before",
            Field::After => "after",
            Field::Date => "date",
            Field::Older => "older",
            Field::Newer => "newer",
            Field::Location => "location",
            Field::Folder => "folder",
            Field::Account => "account",
            Field::AttachmentType => "attachment:type",
            Field::AttachmentName => "attachment:name",
            Field::AttachmentLarger => "attachment:larger",
            Field::AttachmentSmaller => "attachment:smaller",
            Field::AttachmentHash => "attachment:hash",
            Field::ContactGroup => "contact-group",
            Field::Contact => "contact",
            Field::Duplicate => "duplicate",
            Field::Id => "id",
            Field::Thread => "thread",
            Field::MessageId => "message-id",
        }
    }

    pub fn from_name(name: &str) -> Option<Field> {
        let n = name.to_ascii_lowercase();
        let n = match n.as_str() {
            "msgid" => "message-id",
            "size-larger" => "larger",
            other => other,
        };
        Field::ALL.iter().copied().find(|f| f.name() == n)
    }

    /// Fields that apply to an attachment rather than to its message.
    pub fn is_attachment(self) -> bool {
        matches!(
            self,
            Field::AttachmentType
                | Field::AttachmentName
                | Field::AttachmentLarger
                | Field::AttachmentSmaller
                | Field::AttachmentHash
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Term {
    pub field: Field,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expr {
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Not(Box<Expr>),
    Term(Term),
}

/// A parsed query: an optional filter and view directives.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Query {
    pub filter: Option<Expr>,
    /// `group:` directive, such as `year` or `sender`.
    pub group: Option<String>,
    /// `sort:` directive, such as `date-desc`.
    pub sort: Option<String>,
}

impl Expr {
    pub fn term(field: Field, value: impl Into<String>) -> Expr {
        Expr::Term(Term {
            field,
            value: value.into(),
        })
    }

    /// Visit every term.
    pub fn terms(&self) -> Vec<&Term> {
        let mut out = Vec::new();
        fn walk<'a>(e: &'a Expr, out: &mut Vec<&'a Term>) {
            match e {
                Expr::And(v) | Expr::Or(v) => v.iter().for_each(|x| walk(x, out)),
                Expr::Not(x) => walk(x, out),
                Expr::Term(t) => out.push(t),
            }
        }
        walk(self, &mut out);
        out
    }
}
