// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Writing to people: finding them while a recipient is typed, turning a
//! selection in the address books into recipients, reading and writing
//! lists of recipients as text, and mail links.
//!
//! A selection is a list of keys, as in [`crate::scope::Scope`]: an entry
//! with an `@` is an address, any other is the id of a contact or of a
//! contact group.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::addresses::is_automatic;
use crate::contacts::{ContactAddress, ContactInput, group_id, store_contact};
use crate::query::{Expr, Field, Query, print};
use crate::send::{Draft, Recipient, check_address};
use crate::settings::own_addresses;
use crate::{Core, Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum FoundKind {
    /// An address of a contact.
    Contact,
    /// An address in the collected book.
    Collected,
    /// One of the user's own addresses.
    Own,
    Group,
}

/// Someone who may be meant by what is typed in a recipient field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FoundRecipient {
    pub kind: FoundKind,
    /// The address, or the id of the group.
    pub key: String,
    pub name: String,
    /// Empty for a group.
    pub address: String,
    /// What the contact calls the address, such as `work`.
    pub label: String,
    /// The members of a group.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub members: u64,
}

/// A selection of people, as recipients.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PeopleRecipients {
    pub recipients: Vec<Recipient>,
    /// The same as text, to copy or drag: `Anna Berg <anna@example.org>, …`.
    pub text: String,
    /// The addresses alone, as text.
    pub addresses: String,
    /// People in the selection nothing can be sent to: contacts without an
    /// address, and what was collected from broken mail.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub without_address: u64,
}

/// One entry of a list of recipients that was typed or pasted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ParsedRecipient {
    pub name: String,
    /// The address, or what was written when it is none.
    pub address: String,
    /// Why nothing can be sent to it.
    #[cfg_attr(feature = "ts", ts(optional))]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GroupAddition {
    pub group: crate::contacts::ContactGroup,
    /// Contacts that were not in the group before.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub added: u64,
    /// Of those, contacts made now, for addresses that had none.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub contacts_made: u64,
}

// ---------------------------------------------------------------- as text

/// A list of recipients as text. [`parse_recipients`] reads it back.
pub fn format_recipients(list: &[Recipient]) -> String {
    list.iter()
        .map(|r| {
            let name = r.name.split_whitespace().collect::<Vec<_>>().join(" ");
            let address = r.address.trim();
            if name.is_empty() || name.eq_ignore_ascii_case(address) {
                address.to_string()
            } else if name.contains([',', ';', ':', '"', '\\', '<', '>', '(', ')', '@', '[', ']'])
                || name.starts_with('\'')
            {
                let quoted = name.replace('\\', "\\\\").replace('"', "\\\"");
                format!("\"{quoted}\" <{address}>")
            } else {
                format!("{name} <{address}>")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Split at the characters `at` accepts, outside quotes and `<…>`. A quote
/// that is never closed, or closed on another line, is an ordinary
/// character.
fn split_outside(text: &str, at: impl Fn(char) -> bool) -> Vec<&str> {
    let closes = |from: usize| -> Option<usize> {
        let mut escaped = false;
        for (i, c) in text[from..].char_indices() {
            match c {
                '\n' => return None,
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => return Some(from + i),
                _ => {}
            }
        }
        None
    };
    let mut out = Vec::new();
    let mut start = 0;
    let mut inside_until = 0;
    for (i, c) in text.char_indices() {
        if i < inside_until {
            continue;
        }
        match c {
            '"' => {
                if let Some(end) = closes(i + 1) {
                    inside_until = end + 1;
                }
            }
            '<' => {
                let rest = &text[i..];
                if let Some(end) = rest.find('>')
                    && !rest[1..end].contains(['<', '\n'])
                {
                    inside_until = i + end;
                }
            }
            c if at(c) => {
                out.push(&text[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

/// A name without the quotes around it.
fn unquote(name: &str) -> String {
    let n = name.trim();
    let inner = match n.strip_prefix('"').and_then(|n| n.strip_suffix('"')) {
        Some(inner) => {
            let mut out = String::new();
            let mut chars = inner.chars();
            while let Some(c) = chars.next() {
                out.push(if c == '\\' {
                    chars.next().unwrap_or(c)
                } else {
                    c
                });
            }
            out
        }
        None => n.to_string(),
    };
    inner.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// An address as written: with or without `<…>` and `mailto:`.
fn bare_address(text: &str) -> String {
    let t = text.trim().trim_start_matches('<').trim_end_matches('>');
    match t.get(..7) {
        Some(scheme) if scheme.eq_ignore_ascii_case("mailto:") => {
            percent_decode(t[7..].split('?').next().unwrap_or(""))
        }
        _ => t.to_string(),
    }
    .trim()
    .to_string()
}

fn is_address(text: &str) -> bool {
    check_address(&bare_address(text)).is_ok()
}

fn entry(name: &str, address: &str) -> ParsedRecipient {
    let address = bare_address(address);
    let problem = check_address(&address).err().map(|e| e.message);
    let name = unquote(name);
    ParsedRecipient {
        name: if name.eq_ignore_ascii_case(&address) {
            String::new()
        } else {
            name
        },
        address,
        problem,
    }
}

/// One recipient, or several addresses with only spaces between them.
fn parse_one(text: &str, out: &mut Vec<ParsedRecipient>) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    // Columns of a spreadsheet: the names come before the address, or, if
    // the address is first, right after it.
    let columns: Vec<&str> = text.split('\t').map(str::trim).collect();
    if columns.len() > 1
        && let Some(i) = columns.iter().position(|c| is_address(c))
    {
        let name = if i > 0 {
            columns[..i].join(" ")
        } else {
            columns[1].to_string()
        };
        out.push(entry(&name, columns[i]));
        return;
    }
    // Name <address>
    if let Some(open) = text.rfind('<')
        && let Some(close) = text[open..].find('>')
    {
        out.push(entry(&text[..open], &text[open + 1..open + close]));
        return;
    }
    // address (Name)
    if let Some((address, name)) = text.strip_suffix(')').and_then(|t| t.split_once('('))
        && is_address(address)
    {
        out.push(entry(name, address));
        return;
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    let addresses = words.iter().filter(|w| is_address(w)).count();
    if words.len() > 1 && addresses == words.len() {
        out.extend(words.iter().map(|w| entry("", w)));
    } else if words.len() > 1 && addresses == 1 {
        // Name address
        let i = words.iter().position(|w| is_address(w)).expect("counted");
        let name = [&words[..i], &words[i + 1..]].concat().join(" ");
        out.push(entry(&name, words[i]));
    } else {
        out.push(entry("", text));
    }
}

/// Read a list of recipients as people write and paste it: separated by
/// commas, semicolons or line breaks, with or without names. What is not an
/// address is given back with the reason.
pub fn parse_recipients(text: &str) -> Vec<ParsedRecipient> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = Vec::new();
    for line in split_outside(&text, |c| c == ';' || c == '\n') {
        // `Berg, Anna <anna@example.org>`, as Outlook writes it: a part
        // without an address belongs to the name of the one after it, if
        // that one has its address in brackets.
        let mut waiting: Vec<&str> = Vec::new();
        for part in split_outside(line, |c| c == ',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if !part.contains('@') {
                waiting.push(part);
                continue;
            }
            if part.contains('<') && !part.starts_with(['<', '"']) && !waiting.is_empty() {
                waiting.push(part);
                parse_one(&waiting.join(", "), &mut out);
                waiting.clear();
                continue;
            }
            for w in waiting.drain(..) {
                parse_one(w, &mut out);
            }
            parse_one(part, &mut out);
        }
        for w in waiting {
            parse_one(w, &mut out);
        }
    }
    out
}

fn percent_decode(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |at: usize| b.get(at).and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(hi), Some(lo)) => {
                out.push((hi * 16 + lo) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The message a mail link (`mailto:`, RFC 6068) asks for: recipients,
/// subject and text. Nothing else in the link is used, least of all files
/// to attach. The account is left for the user to choose, and an entry that
/// is not an address is kept as it is, to be seen.
pub fn parse_mailto(link: &str) -> Result<Draft> {
    let link = link.trim();
    let rest = match link.get(..7) {
        Some(scheme) if scheme.eq_ignore_ascii_case("mailto:") => &link[7..],
        _ => return Err(Error::invalid("not a mail link")),
    };
    // Some programs write `mailto://`.
    let rest = rest.strip_prefix("//").unwrap_or(rest);
    let (to, fields) = rest.split_once('?').unwrap_or((rest, ""));
    let people = |value: &str| -> Vec<Recipient> {
        value
            .split(',')
            .flat_map(|v| parse_recipients(&percent_decode(v)))
            .map(|p| Recipient {
                name: p.name,
                address: p.address,
            })
            .collect()
    };
    let mut draft = Draft {
        to: people(to),
        ..Draft::default()
    };
    // Links in web pages sometimes have `&amp;` where `&` is meant.
    for field in fields.replace("&amp;", "&").split('&') {
        let (name, value) = field.split_once('=').unwrap_or((field, ""));
        match percent_decode(name).to_ascii_lowercase().as_str() {
            "to" => draft.to.extend(people(value)),
            "cc" => draft.cc.extend(people(value)),
            "bcc" => draft.bcc.extend(people(value)),
            "subject" => {
                draft.subject = percent_decode(value)
                    .split(char::is_control)
                    .filter(|p| !p.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            "body" => {
                let text = percent_decode(value)
                    .replace("\r\n", "\n")
                    .replace('\r', "\n");
                if !draft.text.is_empty() {
                    draft.text.push('\n');
                }
                draft.text.extend(
                    text.chars()
                        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t')),
                );
            }
            _ => {}
        }
    }
    Ok(draft)
}

// ------------------------------------------------------ finding while typing

/// How well `words` fit a name and an address: 0 when each is the start of
/// a word there, 1 when some are inside one, none when one is not there.
fn fit(words: &[String], texts: &[&str]) -> Option<u8> {
    let mut worst = 0;
    for w in words {
        let mut best = None;
        for t in texts {
            for (i, _) in t.match_indices(w.as_str()) {
                let starts = !t[..i]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric);
                best = Some(best.unwrap_or(1).min(u8::from(!starts)));
                if starts {
                    break;
                }
            }
        }
        worst = worst.max(best?);
    }
    Some(worst)
}

/// How much the user writes to an address: how often, counting for less the
/// longer it is since the last time.
fn use_score(written: i64, last: Option<i64>, now: i64) -> i64 {
    let days = now.saturating_sub(last.unwrap_or(0)) / 86_400;
    let weight = match days {
        ..=30 => 100,
        31..=90 => 60,
        91..=365 => 25,
        366..=1095 => 8,
        _ => 2,
    };
    written.min(1_000_000) * weight
}

/// The order of what is found: how it fits, whether the user has written to
/// them, contacts before collected addresses, use, newest mail, name.
type Rank = (u8, u8, Reverse<i64>, Reverse<i64>, String, String, i64);

struct Found {
    rank: Rank,
    found: FoundRecipient,
}

impl Core {
    /// People who may be meant by `text`: contacts, collected addresses,
    /// groups and the user's own addresses, the likeliest first. Hidden
    /// addresses and automatic senders are left out unless they are
    /// contacts, and so are the addresses in `exclude`.
    pub fn suggest_recipients(
        &self,
        text: &str,
        exclude: &[String],
        limit: u64,
    ) -> Result<Vec<FoundRecipient>> {
        let words: Vec<String> = text
            .to_lowercase()
            .split(|c: char| c.is_whitespace() || matches!(c, '"' | '<' | '>' | ',' | ';'))
            .filter(|w| !w.is_empty())
            .map(String::from)
            .collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.min(1000) as usize;
        let now = crate::time::now();
        let mut skip: HashSet<String> = exclude.iter().map(|a| a.trim().to_lowercase()).collect();
        let conn = self.db().conn();
        let mut all: Vec<Found> = Vec::new();

        // Contacts. What fits, and how much they are written to, counts for
        // the whole contact, so that their addresses stay together with the
        // preferred one first.
        let mut contacts: HashMap<String, Vec<(Found, i64)>> = HashMap::new();
        let mut in_contacts: HashSet<String> = HashSet::new();
        let mut st = conn.prepare(
            "SELECT a.contact_id, a.address, a.label, a.position, c.display_name, coalesce(h.name, ''),
                    coalesce(h.seen_to, 0), h.last_to, coalesce(h.last_seen, 0)
             FROM contact_addresses a JOIN contacts c ON c.id = a.contact_id
             LEFT JOIN harvested_addresses h ON h.address = a.address",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let address: String = r.get(1)?;
            in_contacts.insert(address.clone());
            let name: String = r.get(4)?;
            let seen_name: String = r.get(5)?;
            let label: String = r.get(2)?;
            let Some(fit) = fit(
                &words,
                &[
                    &name.to_lowercase(),
                    &address,
                    &seen_name.to_lowercase(),
                    &label.to_lowercase(),
                ],
            ) else {
                continue;
            };
            let id: String = r.get(0)?;
            let score = use_score(r.get(6)?, r.get(7)?, now);
            let shown = if name.is_empty() { seen_name } else { name };
            let sort_name = if shown.is_empty() { &address } else { &shown }.to_lowercase();
            contacts.entry(id.clone()).or_default().push((
                Found {
                    rank: (
                        fit,
                        2,
                        Reverse(0),
                        Reverse(r.get(8)?),
                        sort_name,
                        id,
                        r.get(3)?,
                    ),
                    found: FoundRecipient {
                        kind: FoundKind::Contact,
                        key: address.clone(),
                        name: shown,
                        address,
                        label,
                        members: 0,
                    },
                },
                score,
            ));
        }
        for list in contacts.into_values() {
            let score = list.iter().map(|x| x.1).max().unwrap_or(0);
            let fit = list.iter().map(|x| x.0.rank.0).min().unwrap_or(1);
            let seen = list.iter().map(|x| x.0.rank.3.0).max().unwrap_or(0);
            for (mut f, _) in list {
                f.rank.0 = fit;
                f.rank.1 = if score > 0 { 0 } else { 2 };
                f.rank.2 = Reverse(score);
                f.rank.3 = Reverse(seen);
                all.push(f);
            }
        }

        // The user's own addresses, under the names of their accounts.
        let own = own_addresses(&conn)?;
        let mut st = conn.prepare(
            "SELECT coalesce((SELECT name FROM accounts WHERE ulower(email) = ?1 ORDER BY created_at, id LIMIT 1), ''),
                    coalesce((SELECT seen_to FROM harvested_addresses WHERE address = ?1), 0),
                    (SELECT last_to FROM harvested_addresses WHERE address = ?1)",
        )?;
        for address in &own {
            if in_contacts.contains(address) {
                continue;
            }
            let (name, written, last): (String, i64, Option<i64>) =
                st.query_row([address], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            if let Some(fit) = fit(&words, &[&name.to_lowercase(), address]) {
                let score = use_score(written, last, now);
                all.push(Found {
                    rank: (
                        fit,
                        if score > 0 { 0 } else { 2 },
                        Reverse(score),
                        Reverse(0),
                        name.to_lowercase(),
                        address.clone(),
                        0,
                    ),
                    found: FoundRecipient {
                        kind: FoundKind::Own,
                        key: address.clone(),
                        name,
                        address: address.clone(),
                        label: String::new(),
                        members: 0,
                    },
                });
            }
        }

        // The collected book. It can be very large, and one letter fits most
        // of it, so only the best are kept along the way.
        let mut best: Vec<Found> = Vec::new();
        let mut worst = None;
        let mut st = conn.prepare(
            "SELECT address, name, seen_to, last_to, coalesce(last_seen, 0) FROM harvested_addresses WHERE dismissed = 0",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let address = r.get_ref(0)?.as_str().unwrap_or_default();
            let name = r.get_ref(1)?.as_str().unwrap_or_default();
            let Some(fit) = fit(&words, &[&name.to_lowercase(), address]) else {
                continue;
            };
            let score = use_score(r.get(2)?, r.get(3)?, now);
            let tier = if score > 0 { 0 } else { 3 };
            let order = (fit, tier, Reverse(score), Reverse(r.get::<_, i64>(4)?));
            if worst.is_some_and(|w| order > w)
                || skip.contains(address)
                || in_contacts.contains(address)
                || own.iter().any(|o| o == address)
                || is_automatic(address)
                || check_address(address).is_err()
            {
                continue;
            }
            let sort_name = if name.is_empty() { address } else { name }.to_lowercase();
            best.push(Found {
                rank: (
                    order.0,
                    order.1,
                    order.2,
                    order.3,
                    sort_name,
                    address.to_string(),
                    0,
                ),
                found: FoundRecipient {
                    kind: FoundKind::Collected,
                    key: address.to_string(),
                    name: name.to_string(),
                    address: address.to_string(),
                    label: String::new(),
                    members: 0,
                },
            });
            if best.len() > limit * 4 + 64 {
                best.sort_by(|a, b| a.rank.cmp(&b.rank));
                best.truncate(limit.max(1));
                worst = best
                    .last()
                    .map(|f| (f.rank.0, f.rank.1, f.rank.2, f.rank.3));
            }
        }
        all.append(&mut best);

        let mut st = conn.prepare(
            "SELECT g.id, g.name, count(m.contact_id) FROM contact_groups g
             JOIN contact_group_members m ON m.group_id = g.id GROUP BY g.id",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let name: String = r.get(1)?;
            if let Some(fit) = fit(&words, &[&name.to_lowercase()]) {
                let id: String = r.get(0)?;
                all.push(Found {
                    rank: (
                        fit,
                        1,
                        Reverse(0),
                        Reverse(0),
                        name.to_lowercase(),
                        id.clone(),
                        0,
                    ),
                    found: FoundRecipient {
                        kind: FoundKind::Group,
                        key: id,
                        name,
                        address: String::new(),
                        label: String::new(),
                        members: r.get::<_, i64>(2)? as u64,
                    },
                });
            }
        }

        all.sort_by(|a, b| a.rank.cmp(&b.rank));
        let mut out: Vec<FoundRecipient> = Vec::new();
        let mut group_left: Option<FoundRecipient> = None;
        for Found { found, .. } in all {
            if !skip.insert(found.key.clone()) {
                continue;
            }
            if out.len() < limit {
                out.push(found);
            } else if found.kind == FoundKind::Group {
                group_left = Some(found);
                break;
            }
        }
        // Groups are few and named by the user: one that fits is always
        // there, however many people do.
        if let Some(g) = group_left
            && !out.iter().any(|f| f.kind == FoundKind::Group)
            && let Some(last) = out.last_mut()
        {
            *last = g;
        }
        Ok(out)
    }

    // ------------------------------------------------ a selection of people

    /// Turn a selection into recipients: contacts at their preferred
    /// address, groups as their members, everyone once, in the order given.
    /// `recipients`, with names of their own, come after them as they are.
    pub fn recipients_of(
        &self,
        people: &[String],
        recipients: &[Recipient],
    ) -> Result<PeopleRecipients> {
        let conn = self.db().conn();
        let mut out = PeopleRecipients::default();
        let mut seen = HashSet::new();
        for p in people {
            if p.contains('@') {
                match check_address(p) {
                    Ok(address) => {
                        if seen.insert(address.to_lowercase()) {
                            out.recipients.push(Recipient {
                                name: name_of_address(&conn, &address)?,
                                address,
                            });
                        }
                    }
                    Err(_) => out.without_address += 1,
                }
                continue;
            }
            for contact in contacts_of(&conn, p)? {
                let preferred: Option<(String, String)> = conn
                    .prepare_cached(
                        "SELECT c.display_name, a.address FROM contacts c JOIN contact_addresses a ON a.contact_id = c.id
                         WHERE c.id = ?1 ORDER BY a.position, a.address LIMIT 1",
                    )?
                    .query_row([&contact], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?;
                match preferred {
                    Some((name, address)) => {
                        if seen.insert(address.clone()) {
                            out.recipients.push(Recipient { name, address });
                        }
                    }
                    None => out.without_address += 1,
                }
            }
        }
        for r in recipients {
            if seen.insert(r.address.trim().to_lowercase()) {
                out.recipients.push(r.clone());
            }
        }
        out.text = format_recipients(&out.recipients);
        out.addresses = out
            .recipients
            .iter()
            .map(|r| r.address.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        Ok(out)
    }

    /// A query for the mail from a selection of people, to make a filter
    /// from. A group is named, so that the filter follows its members.
    pub fn people_query(&self, people: &[String]) -> Result<String> {
        let conn = self.db().conn();
        let mut terms: Vec<Expr> = Vec::new();
        let mut add = |field: Field, value: String| {
            let t = Expr::term(field, value);
            if !terms.contains(&t) {
                terms.push(t);
            }
        };
        for p in people {
            if p.contains('@') {
                add(Field::From, check_address(p)?.to_lowercase());
                continue;
            }
            let group: Option<String> = conn
                .query_row(
                    "SELECT name FROM contact_groups WHERE id = ?1 OR ulower(name) = ulower(?1)",
                    [p],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(name) = group {
                add(Field::ContactGroup, name);
                continue;
            }
            for contact in contacts_of(&conn, p)? {
                for a in conn
                    .prepare_cached("SELECT address FROM contact_addresses WHERE contact_id = ?1 ORDER BY position, address")?
                    .query_map([contact], |r| r.get::<_, String>(0))?
                {
                    add(Field::From, a?);
                }
            }
        }
        let filter = match terms.len() {
            0 => None,
            1 => terms.pop(),
            _ => Some(Expr::Or(terms)),
        };
        Ok(print(&Query {
            filter,
            ..Query::default()
        }))
    }

    /// Who to write to about some messages: their senders, as a reply would
    /// go to, or `everyone` in From, To and Cc. Never the user.
    pub fn people_in_mail(&self, messages: &[i64], everyone: bool) -> Result<Vec<Recipient>> {
        let conn = self.db().conn();
        let own: HashSet<String> = own_addresses(&conn)?.into_iter().collect();
        let mut st = conn.prepare(
            "SELECT kind, name, address FROM message_addresses WHERE message_id = ?1 ORDER BY kind, position",
        )?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for id in messages {
            let mut by_kind: HashMap<String, Vec<Recipient>> = HashMap::new();
            for row in st.query_map([id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    Recipient {
                        name: r.get(1)?,
                        address: r.get(2)?,
                    },
                ))
            })? {
                let (kind, r) = row?;
                by_kind.entry(kind).or_default().push(r);
            }
            let mut take = |kind: &str| by_kind.remove(kind).unwrap_or_default();
            let (from, reply_to, to) = (take("from"), take("reply-to"), take("to"));
            let mine = from.iter().any(|r| own.contains(&r.address));
            let sender = if reply_to.is_empty() || mine {
                from
            } else {
                reply_to
            };
            let mut list = sender;
            if everyone || mine {
                list.extend(to);
            }
            if everyone {
                list.extend(take("cc"));
            }
            for r in list {
                if !own.contains(&r.address)
                    && check_address(&r.address).is_ok()
                    && seen.insert(r.address.clone())
                {
                    out.push(r);
                }
            }
        }
        Ok(out)
    }

    /// Put a selection of people, and recipients as written in a message,
    /// in a group (its name or id; a new name makes a group). An address
    /// without a contact gets one.
    pub fn add_to_group(
        &self,
        group: &str,
        people: &[String],
        recipients: &[Recipient],
    ) -> Result<GroupAddition> {
        let (id, added, contacts_made) = {
            let mut conn = self.db().conn();
            let tx = conn.transaction()?;
            let now = crate::time::now();
            let mut contacts: Vec<String> = Vec::new();
            let mut contacts_made = 0;
            let mut addresses: Vec<Recipient> = Vec::new();
            for p in people {
                if p.contains('@') {
                    addresses.push(Recipient {
                        name: String::new(),
                        address: p.clone(),
                    });
                } else {
                    contacts.extend(contacts_of(&tx, p)?);
                }
            }
            addresses.extend(recipients.iter().cloned());
            for r in addresses {
                let address = check_address(&r.address)?.to_lowercase();
                let known: Option<String> = tx
                    .query_row(
                        "SELECT contact_id FROM contact_addresses WHERE address = ?1 ORDER BY contact_id LIMIT 1",
                        [&address],
                        |r| r.get(0),
                    )
                    .optional()?;
                contacts.push(match known {
                    Some(id) => id,
                    None => {
                        contacts_made += 1;
                        let name = if r.name.trim().is_empty() {
                            name_of_address(&tx, &address)?
                        } else {
                            r.name.clone()
                        };
                        store_contact(
                            &tx,
                            None,
                            &ContactInput {
                                id: None,
                                display_name: name,
                                notes: String::new(),
                                addresses: vec![ContactAddress {
                                    address,
                                    label: String::new(),
                                }],
                                groups: Vec::new(),
                                extra: Vec::new(),
                            },
                            &mut 0,
                        )?
                    }
                });
            }
            if contacts.is_empty() {
                return Err(Error::invalid("there is nobody to put in the group"));
            }
            let gid = group_id(&tx, group, true, &mut 0)?;
            let mut added = 0;
            for c in &contacts {
                let n = tx.execute(
                    "INSERT OR IGNORE INTO contact_group_members (group_id, contact_id) VALUES (?1, ?2)",
                    params![gid, c],
                )? as u64;
                if n > 0 {
                    // Sync between devices goes by this time.
                    tx.execute(
                        "UPDATE contacts SET updated_at = ?2 WHERE id = ?1",
                        params![c, now],
                    )?;
                }
                added += n;
            }
            tx.commit()?;
            (gid, added, contacts_made)
        };
        let group = self
            .list_contact_groups()?
            .into_iter()
            .find(|g| g.id == id)
            .ok_or_else(|| Error::not_found("no such group"))?;
        Ok(GroupAddition {
            group,
            added,
            contacts_made,
        })
    }

    /// The account the user last wrote to any of these addresses from, if
    /// it can still send.
    pub fn account_for(&self, addresses: &[String]) -> Result<Option<String>> {
        let list: Vec<String> = addresses.iter().map(|a| a.trim().to_lowercase()).collect();
        let conn = self.db().conn();
        // By the address it was sent from; for the user's other addresses,
        // by the account that has the message.
        Ok(conn
            .query_row(
                "SELECT ac.id FROM message_addresses a
                 JOIN messages m ON m.id = a.message_id
                 JOIN accounts ac ON ulower(ac.email) = m.from_addr
                   OR (m.from_addr IN (SELECT value FROM json_each(?2))
                       AND EXISTS (SELECT 1 FROM message_accounts ma WHERE ma.message_id = m.id AND ma.account_id = ac.id))
                 WHERE a.address IN (SELECT value FROM json_each(?1)) AND a.kind IN ('to', 'cc', 'bcc')
                   AND m.trashed_at IS NULL AND m.is_draft = 0 AND ac.smtp_host IS NOT NULL
                 ORDER BY m.date DESC, m.id DESC, ulower(ac.email) = m.from_addr DESC,
                          EXISTS (SELECT 1 FROM message_accounts ma WHERE ma.message_id = m.id AND ma.account_id = ac.id) DESC, ac.created_at, ac.id
                 LIMIT 1",
                params![
                    serde_json::to_string(&list).expect("list encodes"),
                    serde_json::to_string(&own_addresses(&conn)?).expect("list encodes")
                ],
                |r| r.get(0),
            )
            .optional()?)
    }
}

/// The contacts an id stands for: the contact, or the members of a group.
fn contacts_of(conn: &Connection, id: &str) -> Result<Vec<String>> {
    let contact: bool = conn
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM contacts WHERE id = ?1)")?
        .query_row([id], |r| r.get(0))?;
    if contact {
        return Ok(vec![id.to_string()]);
    }
    let gid = group_id(conn, id, false, &mut 0)
        .map_err(|_| Error::not_found(format!("no contact or group {id}")))?;
    Ok(conn
        .prepare_cached(
            "SELECT c.id FROM contact_group_members m JOIN contacts c ON c.id = m.contact_id WHERE m.group_id = ?1
             ORDER BY ulower(CASE WHEN c.display_name = '' THEN
               (SELECT address FROM contact_addresses a WHERE a.contact_id = c.id ORDER BY position LIMIT 1)
               ELSE c.display_name END), c.id",
        )?
        .query_map([gid], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?)
}

/// The name for an address: the contact's, or the one last seen in mail.
fn name_of_address(conn: &Connection, address: &str) -> Result<String> {
    Ok(conn
        .prepare_cached(
            "SELECT coalesce(
                (SELECT c.display_name FROM contact_addresses a JOIN contacts c ON c.id = a.contact_id
                  WHERE a.address = ?1 AND c.display_name != '' ORDER BY c.id LIMIT 1),
                (SELECT name FROM harvested_addresses WHERE address = ?1 AND name != ''),
                (SELECT a.name FROM message_addresses a JOIN messages m ON m.id = a.message_id
                  WHERE a.address = ?1 AND a.name != '' ORDER BY m.date DESC LIMIT 1),
                '')",
        )?
        .query_row([address.to_lowercase()], |r| r.get(0))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(name: &str, address: &str) -> Recipient {
        Recipient {
            name: name.into(),
            address: address.into(),
        }
    }

    fn read(text: &str) -> Vec<(String, String, bool)> {
        parse_recipients(text)
            .into_iter()
            .map(|p| (p.name, p.address, p.problem.is_none()))
            .collect()
    }

    fn ok(name: &str, address: &str) -> (String, String, bool) {
        (name.into(), address.into(), true)
    }

    fn bad(address: &str) -> (String, String, bool) {
        (String::new(), address.into(), false)
    }

    #[test]
    fn lists_are_read_as_people_write_them() {
        let (anna, bo) = ("anna@example.org", "bo@example.net");
        assert_eq!(read(""), []);
        assert_eq!(read(" , ;\n"), []);
        assert_eq!(read(anna), [ok("", anna)]);
        assert_eq!(
            read("Anna Berg <anna@example.org>, bo@example.net"),
            [ok("Anna Berg", anna), ok("", bo)]
        );
        assert_eq!(
            read("anna@example.org; bo@example.net\r\nMe@Example.org"),
            [ok("", anna), ok("", bo), ok("", "Me@Example.org")]
        );
        // Quoted names, with what would otherwise separate or end them.
        assert_eq!(
            read(r#""Berg, Anna \"A\" \\ <x>" <anna@example.org>;"Bo; Øst"<bo@example.net>"#),
            [ok(r#"Berg, Anna "A" \ <x>"#, anna), ok("Bo; Øst", bo)]
        );
        // A quote that is never closed hides nothing after it.
        assert_eq!(
            read("An\"na <anna@example.org>, bo@example.net"),
            [ok("An\"na", anna), ok("", bo)]
        );
        // Outlook: last name first, without quotes.
        assert_eq!(
            read("Berg, Anna <anna@example.org>; Øst, Bo <bo@example.net>"),
            [ok("Berg, Anna", anna), ok("Øst, Bo", bo)]
        );
        // Columns of a spreadsheet.
        assert_eq!(
            read(
                "Anna Berg\tanna@example.org\nBo\tØst\tbo@example.net\t123\nanna@example.org\tAnna\t5"
            ),
            [ok("Anna Berg", anna), ok("Bo Øst", bo), ok("Anna", anna)]
        );
        // Other ways.
        assert_eq!(
            read("anna@example.org bo@example.net"),
            [ok("", anna), ok("", bo)]
        );
        assert_eq!(
            read("Anna Berg anna@example.org\nbo@example.net (Bo Øst)"),
            [ok("Anna Berg", anna), ok("Bo Øst", bo)]
        );
        assert_eq!(
            read("mailto:anna@example.org?subject=x, <MAILTO:bo%40example.net>"),
            [ok("", anna), ok("", bo)]
        );
        assert_eq!(
            read("anna@example.org <anna@example.org>"),
            [ok("", anna)],
            "the address is no name"
        );
        // What is no address is given back, with the reason.
        assert_eq!(
            read("Anna, bo@example.net, a@b@, @x"),
            [bad("Anna"), ok("", bo), bad("a@b@"), bad("@x")]
        );
        let p = parse_recipients("Anna Berg <anna at example.org>");
        assert_eq!(p[0].address, "anna at example.org");
        assert!(
            p[0].problem
                .as_ref()
                .unwrap()
                .contains("anna at example.org")
        );
    }

    #[test]
    fn lists_written_are_read_back() {
        let names = [
            "",
            "Anna Berg",
            "Berg, Anna",
            "Øst; Bo",
            r#"Bo "Bobo" Øst"#,
            r"back\slash",
            "a <b> c",
            "x@y",
            "(paren)",
            "'single'",
            "Team: A [1]",
            "O'Neil",
        ];
        let list: Vec<Recipient> = names
            .iter()
            .enumerate()
            .map(|(i, n)| r(n, &format!("p{i}@example.org")))
            .collect();
        let text = format_recipients(&list);
        let back: Vec<Recipient> = parse_recipients(&text)
            .into_iter()
            .map(|p| {
                assert_eq!(p.problem, None, "{text}");
                r(&p.name, &p.address)
            })
            .collect();
        assert_eq!(back, list, "{text}");
        assert_eq!(
            format_recipients(&[r("Anna Berg", "a@b.c"), r("A@b.c", "a@b.c"), r("", "d@e.f")]),
            "Anna Berg <a@b.c>, a@b.c, d@e.f"
        );
        assert_eq!(
            format_recipients(&[r(" Two\n lines ", "a@b.c")]),
            "Two lines <a@b.c>"
        );
    }

    #[test]
    fn mail_links() {
        let d = parse_mailto("mailto:anna@example.org").unwrap();
        assert_eq!(d.to, [r("", "anna@example.org")]);
        let d = parse_mailto(
            "MAILTO:anna@example.org,Bo%20%C3%98st%20%3Cbo@example.net%3E?to=c%2Bd@example.org&CC=e@example.org&amp;bcc=f@example.org\
             &subject=Bl%C3%A5b%C3%A6r%20+%0D%0ABcc:%20x&body=One%0D%0Atwo%00%26&attach=/etc/passwd&attachment=x&from=x@y.z&in-reply-to=1",
        )
        .unwrap();
        assert_eq!(
            d.to,
            [
                r("", "anna@example.org"),
                r("Bo Øst", "bo@example.net"),
                r("", "c+d@example.org")
            ]
        );
        assert_eq!(d.cc, [r("", "e@example.org")]);
        assert_eq!(d.bcc, [r("", "f@example.org")]);
        assert_eq!(d.subject, "Blåbær + Bcc: x");
        assert_eq!(d.text, "One\ntwo&");
        assert!(d.attachments.is_empty() && d.in_reply_to.is_none() && d.account.is_empty());
        // Nobody in it, broken escapes, something that is no address.
        assert_eq!(
            parse_mailto("mailto:?subject=100%").unwrap().subject,
            "100%"
        );
        assert_eq!(parse_mailto("mailto:anna").unwrap().to, [r("", "anna")]);
        for wrong in [
            "",
            "anna@example.org",
            "https://example.org",
            "mailt",
            "æøåæøå:",
        ] {
            assert!(parse_mailto(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn words_fit_at_starts_and_inside() {
        let w = |t: &str| t.split(' ').map(String::from).collect::<Vec<_>>();
        let texts = ["anna-lise berg", "alb@fjell.example.org"];
        assert_eq!(fit(&w("anna"), &texts), Some(0));
        assert_eq!(fit(&w("berg lise"), &texts), Some(0));
        assert_eq!(fit(&w("fjell anna"), &texts), Some(0));
        assert_eq!(fit(&w("nna"), &texts), Some(1));
        assert_eq!(fit(&w("berg jell"), &texts), Some(1));
        assert_eq!(fit(&w("berg xyz"), &texts), None);
        // Found inside first, and later at the start of a word.
        assert_eq!(fit(&w("er"), &["berg erik"]), Some(0));
    }

    #[test]
    fn use_counts_for_less_with_time() {
        let now = 1_800_000_000;
        let ago = |days: i64| Some(now - days * 86_400);
        assert!(use_score(3, ago(2), now) > use_score(10, ago(200), now));
        assert!(use_score(20, ago(200), now) > use_score(3, ago(2), now));
        assert!(use_score(1, ago(5000), now) > 0);
        assert_eq!(use_score(0, None, now), 0);
        assert!(use_score(1, Some(now + 9_999_999), now) > 0);
    }
}
