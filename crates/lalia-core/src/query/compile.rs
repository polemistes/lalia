// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Compile a query to an SQL condition with bound parameters.
//!
//! The condition is written for `messages m` (message target) or for
//! `attachments a JOIN messages m` (attachment target). Values are always
//! bound parameters, never pasted into the SQL text.
//!
//! Semantics, shared with the reference implementation in the tests:
//! - Text fields (free text, `subject:`, `body:`) use the full-text index:
//!   the words of the value must occur one after another (a phrase); a
//!   trailing `*` makes the last word a prefix. A value without letters or
//!   digits matches nothing.
//! - Address fields: a value with `@` in it matches the whole address; one
//!   starting with `@` matches the domain; anything else matches part of the
//!   address or display name. Matching ignores case (Unicode rules).
//! - Dates are UTC days. `before:D` is before day D, `after:D` is after day
//!   D, `date:D` is during D. D is `YYYY`, `YYYY-MM` or `YYYY-MM-DD`.
//! - Sizes take K, M and G suffixes (powers of 1024).
//! - Trashed messages are left out unless the query contains `in:trash`.
//! - Own mail is mail whose sender is one of the user's own addresses, which
//!   the compiler is given. `in:inbox`, `in:sent` and `in:drafts` are the
//!   views of those names (PLAN.md, section 4).

use rusqlite::types::Value;

use super::ast::{Expr, Field, Query, Term};
use crate::time::days_from_civil;
use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Messages,
    Attachments,
}

/// An SQL condition and its parameters.
#[derive(Debug, Clone, Default)]
pub struct Sql {
    pub condition: String,
    pub params: Vec<Value>,
}

pub struct Compiler {
    pub target: Target,
    /// "Now" for `older:` and `newer:`, as Unix time.
    pub now: i64,
    /// The user's own addresses, lower-case.
    own: Vec<String>,
    params: Vec<Value>,
}

/// A draft: flagged as one, or in a folder for drafts.
const DRAFT_SQL: &str = "(m.is_draft = 1 OR m.id IN (
    SELECT l.message_id FROM folders f JOIN locations l ON l.folder_id = f.id WHERE f.role = 'drafts'
    UNION ALL SELECT i.message_id FROM message_imports i WHERE i.role = 'drafts'))";

/// In no box, or unread in a box whose mail stays in the Inbox until read.
const UNBOXED_SQL: &str = "(NOT EXISTS (SELECT 1 FROM box_messages bm WHERE bm.message_id = m.id)
    OR (m.is_read = 0 AND EXISTS (SELECT 1 FROM box_messages bm JOIN boxes b ON b.id = bm.box_id
                                  WHERE bm.message_id = m.id AND b.stay_until_read = 1)))";

/// Parse a size such as `5M`, `100k`, `1.5G` or `1234`.
pub fn parse_size(v: &str) -> Result<i64> {
    let v = v.trim();
    let (num, mult) = match v.chars().last().map(|c| c.to_ascii_uppercase()) {
        Some('K') => (&v[..v.len() - 1], 1024.0),
        Some('M') => (&v[..v.len() - 1], 1024.0 * 1024.0),
        Some('G') => (&v[..v.len() - 1], 1024.0 * 1024.0 * 1024.0),
        _ => (v, 1.0),
    };
    let n: f64 = num
        .parse()
        .map_err(|_| Error::invalid(format!("not a size: '{v}' (use for example 500K or 5M)")))?;
    if !(0.0..1e15).contains(&n) {
        return Err(Error::invalid(format!("size out of range: '{v}'")));
    }
    Ok((n * mult) as i64)
}

/// The UTC day range [start, end) named by `YYYY`, `YYYY-MM` or `YYYY-MM-DD`.
pub fn parse_date_range(v: &str) -> Result<(i64, i64)> {
    let bad = || {
        Error::invalid(format!(
            "not a date: '{v}' (use YYYY, YYYY-MM or YYYY-MM-DD)"
        ))
    };
    let parts: Vec<&str> = v.split('-').collect();
    let num = |s: &str, lo: i64, hi: i64| -> Result<i64> {
        let n: i64 = s.parse().map_err(|_| bad())?;
        if (lo..=hi).contains(&n) {
            Ok(n)
        } else {
            Err(bad())
        }
    };
    let day = 86_400;
    match parts.as_slice() {
        [y] => {
            let y = num(y, 1900, 3000)?;
            Ok((
                days_from_civil(y, 1, 1) * day,
                days_from_civil(y + 1, 1, 1) * day,
            ))
        }
        [y, m] => {
            let (y, m) = (num(y, 1900, 3000)?, num(m, 1, 12)? as u32);
            let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
            Ok((
                days_from_civil(y, m, 1) * day,
                days_from_civil(ny, nm, 1) * day,
            ))
        }
        [y, m, d] => {
            let (y, m, d) = (
                num(y, 1900, 3000)?,
                num(m, 1, 12)? as u32,
                num(d, 1, 31)? as u32,
            );
            let start = days_from_civil(y, m, d) * day;
            Ok((start, start + day))
        }
        _ => Err(bad()),
    }
}

/// Parse an age such as `30d`, `2w`, `6m` (30 days) or `1y` (365 days),
/// in seconds.
pub fn parse_age(v: &str) -> Result<i64> {
    let bad = || {
        Error::invalid(format!(
            "not an age: '{v}' (use for example 30d, 2w, 6m or 1y)"
        ))
    };
    let v = v.trim();
    let unit = v.chars().last().ok_or_else(bad)?.to_ascii_lowercase();
    let n: i64 = v[..v.len() - unit.len_utf8()].parse().map_err(|_| bad())?;
    let secs = match unit {
        'd' => 86_400,
        'w' => 7 * 86_400,
        'm' => 30 * 86_400,
        'y' => 365 * 86_400,
        _ => return Err(bad()),
    };
    if !(0..=100_000).contains(&n) {
        return Err(bad());
    }
    Ok(n * secs)
}

/// Words of a text value as the full-text index sees them, for checking
/// that a value has any.
pub fn has_word_chars(v: &str) -> bool {
    v.chars().any(char::is_alphanumeric)
}

/// FTS5 query string for a text term. The value is one phrase: its words
/// must occur one after another. A trailing `*` makes the last word a prefix.
fn fts_query(column: Option<&str>, value: &str) -> String {
    let prefix = value.ends_with('*');
    let v = value.trim_end_matches('*');
    let mut phrase = format!("\"{}\"", v.replace('"', "\"\""));
    if prefix {
        phrase.push('*');
    }
    match column {
        Some(c) => format!("{c} : {phrase}"),
        None => phrase,
    }
}

pub(crate) fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

impl Compiler {
    /// `own` are the user's own addresses, lower-case.
    pub fn new(target: Target, now: i64, own: &[String]) -> Self {
        Self {
            target,
            now,
            own: own.to_vec(),
            params: Vec::new(),
        }
    }

    fn p(&mut self, v: impl Into<Value>) -> &'static str {
        self.params.push(v.into());
        "?"
    }

    /// Compile a query's filter. Trashed messages are excluded unless the
    /// query asks for `in:trash`.
    pub fn compile(mut self, q: &Query) -> Result<Sql> {
        let mut parts = Vec::new();
        let wants_trash = q
            .filter
            .as_ref()
            .map(|e| {
                e.terms()
                    .iter()
                    .any(|t| t.field == Field::In && t.value.eq_ignore_ascii_case("trash"))
            })
            .unwrap_or(false);
        if !wants_trash {
            parts.push("m.trashed_at IS NULL".to_string());
        }
        if let Some(e) = &q.filter {
            parts.push(self.expr(e)?);
        }
        let condition = if parts.is_empty() {
            "1".into()
        } else {
            parts.join(" AND ")
        };
        Ok(Sql {
            condition,
            params: self.params,
        })
    }

    fn expr(&mut self, e: &Expr) -> Result<String> {
        Ok(match e {
            Expr::And(v) => {
                let parts = v.iter().map(|x| self.expr(x)).collect::<Result<Vec<_>>>()?;
                format!("({})", parts.join(" AND "))
            }
            Expr::Or(v) => {
                let parts = v.iter().map(|x| self.expr(x)).collect::<Result<Vec<_>>>()?;
                format!("({})", parts.join(" OR "))
            }
            // A term on a NULL column is NULL, and NOT NULL is NULL too: count
            // NULL as false so that negation includes those rows.
            Expr::Not(x) => format!("(NOT coalesce({}, 0))", self.expr(x)?),
            Expr::Term(t) => self.term(t)?,
        })
    }

    /// `column` is one of the user's own addresses.
    fn own_address(&mut self, column: &str) -> String {
        if self.own.is_empty() {
            return "0".into();
        }
        let marks = vec!["?"; self.own.len()].join(",");
        self.params
            .extend(self.own.iter().map(|a| Value::from(a.clone())));
        format!("{column} IN ({marks})")
    }

    /// Mail in a folder with a role, on a server or imported.
    fn role(&mut self, role: &str) -> String {
        let p1 = self.p(role.to_string());
        let p2 = self.p(role.to_string());
        format!(
            "m.id IN (SELECT l.message_id FROM folders f JOIN locations l ON l.folder_id = f.id WHERE f.role = {p1}
                      UNION ALL SELECT i.message_id FROM message_imports i WHERE i.role = {p2})"
        )
    }

    fn addr_match(&mut self, kinds: &[&str], v: &str) -> String {
        let kinds = kinds
            .iter()
            .map(|k| format!("'{k}'"))
            .collect::<Vec<_>>()
            .join(",");
        let v = v.to_lowercase();
        let cond = if let Some(domain) = v.strip_prefix('@') {
            let p = self.p(format!("%@{}", like_escape(domain)));
            format!("a.address LIKE {p} ESCAPE '\\'")
        } else if v.contains('@') {
            let p = self.p(v);
            format!("a.address = {p}")
        } else {
            let p1 = self.p(v.clone());
            let p2 = self.p(v);
            format!("(instr(a.address, {p1}) > 0 OR instr(ulower(a.name), {p2}) > 0)")
        };
        format!(
            "m.id IN (SELECT a.message_id FROM message_addresses a WHERE a.kind IN ({kinds}) AND {cond})"
        )
    }

    fn text(&mut self, column: Option<&str>, t: &Term) -> String {
        if !has_word_chars(&t.value) {
            return "0".into();
        }
        let q = fts_query(column, &t.value);
        let p = self.p(q);
        format!("m.id IN (SELECT rowid FROM messages_fts WHERE messages_fts MATCH {p})")
    }

    /// Condition on attachment `a` for an attachment field.
    fn att_cond(&mut self, t: &Term, alias: &str) -> Result<String> {
        let v = t.value.to_lowercase();
        Ok(match t.field {
            Field::AttachmentType => {
                if v.contains('/') {
                    let p = self.p(v);
                    format!("{alias}.mime_type = {p}")
                } else if matches!(
                    v.as_str(),
                    "image" | "audio" | "video" | "text" | "application" | "message"
                ) {
                    let p = self.p(format!("{v}/%"));
                    format!("{alias}.mime_type LIKE {p}")
                } else {
                    let p1 = self.p(format!("%/{}", like_escape(&v)));
                    let p2 = self.p(format!("%.{}", like_escape(&v)));
                    format!(
                        "({alias}.mime_type LIKE {p1} ESCAPE '\\' OR ulower({alias}.filename) LIKE {p2} ESCAPE '\\')"
                    )
                }
            }
            Field::AttachmentName => {
                let p = self.p(v);
                format!("instr(ulower({alias}.filename), {p}) > 0")
            }
            Field::AttachmentHash => {
                let p = self.p(v);
                format!("{alias}.content_hash = {p}")
            }
            Field::AttachmentLarger => {
                let p = self.p(parse_size(&v)?);
                format!("{alias}.size > {p}")
            }
            Field::AttachmentSmaller => {
                let p = self.p(parse_size(&v)?);
                format!("{alias}.size < {p}")
            }
            _ => unreachable!("not an attachment field"),
        })
    }

    fn term(&mut self, t: &Term) -> Result<String> {
        let v = t.value.as_str();
        let lv = v.to_lowercase();
        let unknown = |what: &str, allowed: &str| {
            Error::invalid(format!("unknown value '{v}' for {what}: (use {allowed})"))
        };
        Ok(match t.field {
            Field::Text => self.text(None, t),
            Field::Subject => self.text(Some("subject"), t),
            Field::Body => self.text(Some("body"), t),
            Field::From => self.addr_match(&["from"], v),
            Field::To => self.addr_match(&["to"], v),
            Field::Cc => self.addr_match(&["cc"], v),
            Field::Bcc => self.addr_match(&["bcc"], v),
            Field::Recipient => self.addr_match(&["to", "cc", "bcc"], v),
            Field::Address => {
                self.addr_match(&["from", "to", "cc", "bcc", "reply-to", "sender"], v)
            }
            Field::Domain => {
                let d = lv.trim_start_matches('@').to_string();
                let p1 = self.p(d.clone());
                let p2 = self.p(format!("%.{}", like_escape(&d)));
                format!(
                    "(substr(m.from_addr, instr(m.from_addr, '@') + 1) = {p1} OR substr(m.from_addr, instr(m.from_addr, '@') + 1) LIKE {p2} ESCAPE '\\')"
                )
            }
            Field::List => {
                let p1 = self.p(lv.clone());
                let p2 = self.p(format!("{}.%", like_escape(&lv)));
                format!("(m.list_id = {p1} OR m.list_id LIKE {p2} ESCAPE '\\')")
            }
            Field::Box => {
                if lv == "none" {
                    "NOT EXISTS (SELECT 1 FROM box_messages bm WHERE bm.message_id = m.id)".into()
                } else {
                    let p1 = self.p(lv.clone());
                    let p2 = self.p(v.to_string());
                    format!(
                        "m.id IN (SELECT bm.message_id FROM boxes b JOIN box_messages bm ON bm.box_id = b.id WHERE {p1} IN (ulower(b.name), b.builtin) OR b.id = {p2})"
                    )
                }
            }
            Field::Role => {
                if !crate::mail::roles::ROLES.contains(&lv.as_str()) {
                    return Err(unknown(
                        "role",
                        "inbox, sent, drafts, trash, junk or archive",
                    ));
                }
                self.role(&lv)
            }
            Field::Has => match lv.as_str() {
                "attachment" | "attachments" => "m.has_attachments = 1".into(),
                "tag" | "tags" => {
                    "EXISTS (SELECT 1 FROM message_tags mt WHERE mt.message_id = m.id)".into()
                }
                "keyword" | "keywords" => {
                    "EXISTS (SELECT 1 FROM message_keywords k WHERE k.message_id = m.id)".into()
                }
                "list" => "m.list_id IS NOT NULL".into(),
                "box" => "EXISTS (SELECT 1 FROM box_messages bm WHERE bm.message_id = m.id)".into(),
                _ => return Err(unknown("has", "attachment, tag, keyword, list or box")),
            },
            Field::Is => match lv.as_str() {
                "read" | "seen" => "m.is_read = 1".into(),
                "unread" | "unseen" => "m.is_read = 0".into(),
                "flagged" | "starred" => "m.is_flagged = 1".into(),
                "unflagged" | "unstarred" => "m.is_flagged = 0".into(),
                "answered" | "replied" => "m.is_answered = 1".into(),
                "unanswered" => "m.is_answered = 0".into(),
                "draft" => "m.is_draft = 1".into(),
                "mine" => self.own_address("m.from_addr"),
                _ => {
                    return Err(unknown(
                        "is",
                        "read, unread, flagged, unflagged, answered, unanswered, draft or mine",
                    ));
                }
            },
            Field::In => match lv.as_str() {
                "inbox" => {
                    // Mail from others, and mail to oneself.
                    let mine = self.own_address("m.from_addr");
                    let to_me = self.own_address("o.address");
                    format!(
                        "(NOT {DRAFT_SQL} AND (NOT {mine} OR EXISTS (SELECT 1 FROM message_addresses o
                            WHERE o.message_id = m.id AND o.kind IN ('to', 'cc', 'bcc') AND {to_me})) AND {UNBOXED_SQL})"
                    )
                }
                "sent" => {
                    let mine = self.own_address("m.from_addr");
                    format!(
                        "(({mine} AND NOT {DRAFT_SQL}) OR m.id IN (SELECT l.message_id FROM folders f
                            JOIN locations l ON l.folder_id = f.id WHERE f.role = 'sent'))"
                    )
                }
                "drafts" => DRAFT_SQL.into(),
                "trash" => "m.trashed_at IS NOT NULL".into(),
                "all" | "anywhere" => "1".into(),
                _ => return Err(unknown("in", "inbox, sent, drafts, trash or all")),
            },
            Field::Tag => {
                if lv == "none" {
                    "NOT EXISTS (SELECT 1 FROM message_tags mt WHERE mt.message_id = m.id)".into()
                } else {
                    let p1 = self.p(lv.clone());
                    let p2 = self.p(v.to_string());
                    format!(
                        "m.id IN (SELECT mt.message_id FROM tags t JOIN message_tags mt ON mt.tag_id = t.id WHERE ulower(t.name) = {p1} OR t.id = {p2})"
                    )
                }
            }
            Field::Keyword => {
                let p = self.p(lv);
                format!(
                    "EXISTS (SELECT 1 FROM message_keywords k WHERE k.message_id = m.id AND ulower(k.keyword) = {p})"
                )
            }
            Field::Larger => {
                let p = self.p(parse_size(v)?);
                format!("m.size > {p}")
            }
            Field::Smaller => {
                let p = self.p(parse_size(v)?);
                format!("m.size < {p}")
            }
            Field::Before => {
                let (start, _) = parse_date_range(v)?;
                let p = self.p(start);
                format!("m.date < {p}")
            }
            Field::After => {
                let (_, end) = parse_date_range(v)?;
                let p = self.p(end);
                format!("m.date >= {p}")
            }
            Field::Date => {
                let (start, end) = parse_date_range(v)?;
                let p1 = self.p(start);
                let p2 = self.p(end);
                format!("(m.date >= {p1} AND m.date < {p2})")
            }
            Field::Older => {
                let p = self.p(self.now - parse_age(v)?);
                format!("m.date < {p}")
            }
            Field::Newer => {
                let p = self.p(self.now - parse_age(v)?);
                format!("m.date >= {p}")
            }
            Field::Location => {
                let server = "EXISTS (SELECT 1 FROM locations l WHERE l.message_id = m.id)";
                match lv.as_str() {
                    "server" => server.into(),
                    "device" | "local" => "m.kept = 1".into(),
                    "both" => format!("(m.kept = 1 AND {server})"),
                    "server-only" => format!("(m.kept = 0 AND {server})"),
                    "device-only" | "local-only" => format!("(m.kept = 1 AND NOT {server})"),
                    _ => {
                        return Err(unknown(
                            "location",
                            "server, device, both, server-only or device-only",
                        ));
                    }
                }
            }
            Field::Folder => {
                let p1 = self.p(lv.clone());
                let p2 = self.p(format!("{}/%", like_escape(&lv)));
                let p3 = self.p(lv.clone());
                let p4 = self.p(format!("{}/%", like_escape(&lv)));
                format!(
                    "(EXISTS (SELECT 1 FROM locations l JOIN folders f ON f.id = l.folder_id WHERE l.message_id = m.id AND (ulower(f.path) = {p1} OR ulower(f.path) LIKE {p2} ESCAPE '\\'))
                      OR EXISTS (SELECT 1 FROM message_imports i WHERE i.message_id = m.id AND (ulower(i.folder) = {p3} OR ulower(i.folder) LIKE {p4} ESCAPE '\\')))"
                )
            }
            Field::Account if lv == "none" => {
                "NOT EXISTS (SELECT 1 FROM message_accounts ma WHERE ma.message_id = m.id)".into()
            }
            Field::Account => {
                let p1 = self.p(lv.clone());
                let p2 = self.p(lv.clone());
                let p3 = self.p(v.to_string());
                format!(
                    "EXISTS (SELECT 1 FROM message_accounts ma JOIN accounts ac ON ac.id = ma.account_id
                             WHERE ma.message_id = m.id AND (ulower(ac.name) = {p1} OR ulower(ac.email) = {p2} OR ac.id = {p3}))"
                )
            }
            f if f.is_attachment() => match self.target {
                Target::Attachments => self.att_cond(t, "a")?,
                Target::Messages => {
                    let c = self.att_cond(t, "x")?;
                    format!(
                        "EXISTS (SELECT 1 FROM attachments x WHERE x.message_id = m.id AND {c})"
                    )
                }
            },
            Field::ContactGroup => {
                let p1 = self.p(lv.clone());
                let p2 = self.p(v.to_string());
                format!(
                    "m.id IN (SELECT ma.message_id FROM contact_groups g
                             JOIN contact_group_members gm ON gm.group_id = g.id
                             JOIN contact_addresses ca ON ca.contact_id = gm.contact_id
                             JOIN message_addresses ma ON ma.address = ca.address
                             WHERE ma.kind IN ('from', 'to', 'cc', 'bcc') AND (ulower(g.name) = {p1} OR g.id = {p2}))"
                )
            }
            Field::Contact => {
                let p1 = self.p(lv.clone());
                let p2 = self.p(v.to_string());
                let p3 = self.p(lv.clone());
                format!(
                    "m.id IN (SELECT ma.message_id FROM contacts ct
                             JOIN contact_addresses ca ON ca.contact_id = ct.id
                             JOIN message_addresses ma ON ma.address = ca.address
                             WHERE ma.kind IN ('from', 'to', 'cc', 'bcc') AND (ulower(ct.display_name) = {p1} OR ct.id = {p2}
                                   OR ct.id IN (SELECT contact_id FROM contact_addresses WHERE address = {p3})))"
                )
            }
            Field::Duplicate => {
                let dup = super::DUPLICATE_SQL;
                match lv.as_str() {
                    "yes" | "true" => dup.into(),
                    "no" | "false" => format!("(NOT {dup})"),
                    _ => return Err(unknown("duplicate", "yes or no")),
                }
            }
            Field::Id => {
                let ids: Vec<i64> = v
                    .split(',')
                    .map(|id| id.parse())
                    .collect::<std::result::Result<_, _>>()
                    .map_err(|_| Error::invalid(format!("not a message id: '{v}'")))?;
                if let [id] = ids[..] {
                    let p = self.p(id);
                    format!("m.id = {p}")
                } else {
                    let p = self.p(serde_json::to_string(&ids).expect("numbers encode"));
                    format!("m.id IN (SELECT value FROM json_each({p}))")
                }
            }
            Field::Thread => {
                let id: i64 = v
                    .parse()
                    .map_err(|_| Error::invalid(format!("not a thread id: '{v}'")))?;
                let p = self.p(id);
                format!("m.thread_id = {p}")
            }
            Field::MessageId => {
                let p = self.p(v
                    .trim()
                    .trim_start_matches('<')
                    .trim_end_matches('>')
                    .to_string());
                format!("m.message_id = {p}")
            }
            _ => unreachable!("all fields handled"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_dates_ages() {
        assert_eq!(parse_size("5M").unwrap(), 5 * 1024 * 1024);
        assert_eq!(parse_size("1.5k").unwrap(), 1536);
        assert_eq!(parse_size("123").unwrap(), 123);
        assert!(parse_size("five").is_err());
        assert_eq!(parse_date_range("2020").unwrap().0, 1_577_836_800);
        assert_eq!(parse_date_range("2020-12").unwrap().1, 1_609_459_200);
        assert_eq!(
            parse_date_range("2020-02-29").unwrap().1 - parse_date_range("2020-02-29").unwrap().0,
            86_400
        );
        assert!(parse_date_range("2020-13").is_err());
        assert!(parse_date_range("yesterday").is_err());
        assert_eq!(parse_age("2w").unwrap(), 14 * 86_400);
        assert!(parse_age("2x").is_err());
    }

    #[test]
    fn fts_strings() {
        assert_eq!(fts_query(Some("subject"), "hello"), "subject : \"hello\"");
        assert_eq!(fts_query(None, "two words"), "\"two words\"");
        assert_eq!(fts_query(None, "borr*"), "\"borr\"*");
        assert_eq!(fts_query(None, "say \"x\""), "\"say \"\"x\"\"\"");
    }
}
