// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Extract the indexed fields of a message from its raw bytes.

use std::collections::HashSet;

use mail_parser::{MessageParser, PartRole};

use crate::store::hash_bytes;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddrKind {
    From,
    To,
    Cc,
    Bcc,
    ReplyTo,
    Sender,
}

impl AddrKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AddrKind::From => "from",
            AddrKind::To => "to",
            AddrKind::Cc => "cc",
            AddrKind::Bcc => "bcc",
            AddrKind::ReplyTo => "reply-to",
            AddrKind::Sender => "sender",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub kind: AddrKind,
    pub name: String,
    /// Lowercased.
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAttachment {
    /// mail-parser part id (document order), as text.
    pub part: String,
    pub filename: String,
    pub mime_type: String,
    pub size: u64,
    pub content_hash: String,
    pub inline: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Parsed {
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub date: Option<i64>,
    /// The Date header as written (unfolded, spaces collapsed) when `date`
    /// is None: empty when there is no Date header.
    pub bad_date: Option<String>,
    pub subject: String,
    pub base_subject: String,
    pub from_name: String,
    pub from_addr: String,
    pub addresses: Vec<Address>,
    pub list_id: Option<String>,
    /// Plain text of the body, for the full-text index.
    pub body_text: String,
    /// Hash of the whitespace-normalized body text, for duplicate detection.
    pub body_hash: Option<String>,
    pub attachments: Vec<ParsedAttachment>,
}

/// The first header named `name` (any case) in the header block of `raw`,
/// unfolded and with runs of whitespace collapsed.
pub fn raw_header(raw: &[u8], name: &str) -> Option<String> {
    let mut value: Option<Vec<u8>> = None;
    for line in raw.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break;
        }
        if line[0] == b' ' || line[0] == b'\t' {
            if let Some(v) = value.as_mut() {
                v.push(b' ');
                v.extend_from_slice(line);
            }
            continue;
        }
        if value.is_some() {
            break;
        }
        if let Some(colon) = line.iter().position(|&b| b == b':')
            && line[..colon].eq_ignore_ascii_case(name.as_bytes())
        {
            value = Some(line[colon + 1..].to_vec());
        }
    }
    value.map(|v| {
        String::from_utf8_lossy(&v)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    })
}

/// Strip reply and forward prefixes (in several languages) and list tags
/// such as `[rust-users]` from the start of a subject.
pub fn base_subject(subject: &str) -> String {
    const PREFIXES: &[&str] = &[
        "re", "fwd", "fw", "sv", "vs", "aw", "wg", "antw", "tr", "rv", "ref", "odp", "fyi",
    ];
    let mut s = subject.trim();
    loop {
        let before = s;
        if s.starts_with('[')
            && let Some(end) = s.find(']')
        {
            s = s[end + 1..].trim_start();
        }
        if let Some(colon) = s.find(':') {
            let head = s[..colon].trim();
            // "Re", "RE", "Re[2]", "Re(2)"
            let wlen: usize = head
                .chars()
                .take_while(|c| c.is_alphabetic())
                .map(char::len_utf8)
                .sum();
            let word = head[..wlen].to_lowercase();
            let tail = &head[wlen..];
            let tail_ok = tail.is_empty()
                || (tail.starts_with(['[', '('])
                    && tail[1..]
                        .trim_end_matches([']', ')'])
                        .chars()
                        .all(|c| c.is_ascii_digit()));
            if !word.is_empty() && PREFIXES.contains(&word.as_str()) && tail_ok {
                s = s[colon + 1..].trim_start();
            }
        }
        if s == before {
            break;
        }
    }
    s.to_string()
}

fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parse a message. Never fails: unparsable input yields empty fields, so
/// that every message can still be stored and found by its hash. A panic in
/// the parser (none is known; the malformed-mail tests look for them) is
/// caught, and the message keeps its raw Subject and Date.
pub fn parse(raw: &[u8]) -> Parsed {
    std::panic::catch_unwind(|| parse_unguarded(raw)).unwrap_or_else(|_| Parsed {
        subject: raw_header(raw, "subject").unwrap_or_default(),
        bad_date: Some(raw_header(raw, "date").unwrap_or_default()),
        ..Parsed::default()
    })
}

/// [`parse`] without the guard: the import's dry run counts panics.
pub(crate) fn parse_unguarded(raw: &[u8]) -> Parsed {
    let Some(msg) = MessageParser::default().parse(raw) else {
        return Parsed::default();
    };
    let mut p = Parsed {
        message_id: msg
            .message_id()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        ..Parsed::default()
    };
    if let Some(list) = msg.in_reply_to() {
        p.in_reply_to = list.iter().last().map(str::to_string);
    }
    if let Some(list) = msg.references() {
        p.references = list.iter().map(str::to_string).collect();
    }
    p.date = msg
        .date()
        .filter(|d| d.is_valid())
        .map(|d| d.to_timestamp())
        .filter(|&t| t > 0);
    if p.date.is_none() {
        p.bad_date = Some(raw_header(raw, "date").unwrap_or_default());
    }
    p.subject = msg.subject().unwrap_or_default().trim().to_string();
    p.base_subject = base_subject(&p.subject);

    let lists = [
        (AddrKind::From, msg.from()),
        (AddrKind::To, msg.to()),
        (AddrKind::Cc, msg.cc()),
        (AddrKind::Bcc, msg.bcc()),
        (AddrKind::ReplyTo, msg.reply_to()),
        (AddrKind::Sender, msg.sender()),
    ];
    for (kind, list) in lists {
        if let Some(list) = list {
            for mb in list.mailboxes() {
                let address = mb.address().unwrap_or_default().trim().to_lowercase();
                if address.is_empty() {
                    continue;
                }
                p.addresses.push(Address {
                    kind,
                    name: mb.name().unwrap_or_default().trim().to_string(),
                    address,
                });
            }
        }
    }
    if let Some(f) = p.addresses.iter().find(|a| a.kind == AddrKind::From) {
        p.from_name = f.name.clone();
        p.from_addr = f.address.clone();
    }
    p.list_id = msg
        .list_id()
        .and_then(|l| l.first())
        .and_then(|m| m.address().map(|a| a.trim().to_lowercase()))
        .filter(|s| !s.is_empty());

    let mut text = msg.text_bodies().collect::<Vec<_>>().join("\n");
    if text.trim().is_empty() {
        text = msg
            .html_bodies()
            .map(|h| mail_parser::decoders::html::html_to_text(&h))
            .collect::<Vec<_>>()
            .join("\n");
    }
    let norm = normalize_ws(&text);
    p.body_hash = (!norm.is_empty()).then(|| hash_bytes(norm.as_bytes()));
    p.body_text = text;

    // Attachments: parts offered as attachments, and images shown in the
    // body, once each.
    let mut ids = HashSet::new();
    for part in msg.attachments().chain(
        msg.text_body()
            .chain(msg.html_body())
            .filter(|p| p.role() == PartRole::MediaBody),
    ) {
        if !ids.insert(part.id()) {
            continue;
        }
        let data = part.decoded();
        let mime_type = part
            .content_type()
            .map(|ct| match ct.subtype() {
                Some(sub) => format!("{}/{}", ct.ctype(), sub),
                None => ct.ctype().to_string(),
            })
            .unwrap_or_else(|| "application/octet-stream".into())
            .to_lowercase();
        p.attachments.push(ParsedAttachment {
            part: part.id().to_string(),
            filename: part.attachment_name().unwrap_or_default().to_string(),
            size: data.len() as u64,
            content_hash: hash_bytes(&data),
            // Only a picture can be part of the text. Other files marked
            // "inline" (Apple Mail does that to PDFs) are files.
            inline: mime_type.starts_with("image/")
                && (part.role() == PartRole::MediaBody || part.is_inline()),
            mime_type,
        });
    }
    p
}

/// The decoded content of one part (by the id stored for an attachment).
pub fn part_data(raw: &[u8], part: &str) -> Option<Vec<u8>> {
    let id: u32 = part.parse().ok()?;
    let msg = MessageParser::default().parse(raw)?;
    let p = msg.part(id)?;
    Some(p.decoded().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_subjects() {
        for (s, want) in [
            ("Re: Hello", "Hello"),
            ("RE: Re: SV: AW: Hello", "Hello"),
            ("Fwd: [rust-users] Re: Borrow", "Borrow"),
            ("Re[2]: x", "x"),
            ("Hello: world", "Hello: world"),
            ("Résumé: final", "Résumé: final"),
            ("", ""),
        ] {
            assert_eq!(base_subject(s), want, "{s}");
        }
    }

    #[test]
    fn parses_basic_fields() {
        let raw = b"Date: Sat, 05 Dec 2026 11:40:38 +0100\r\nFrom: =?utf-8?Q?P=C3=A5l?= <Pal@Example.org>\r\nTo: a@example.com, \"B, C\" <b@example.net>\r\nSubject: Re: =?utf-8?B?SMOlbmQ=?=\r\nMessage-ID: <x1@example.org>\r\nIn-Reply-To: <x0@example.org>\r\nReferences: <r@example.org> <x0@example.org>\r\nList-Id: Test <test.lists.example.org>\r\n\r\nHello there\r\n";
        let p = parse(raw);
        assert_eq!(p.message_id.as_deref(), Some("x1@example.org"));
        assert_eq!(p.in_reply_to.as_deref(), Some("x0@example.org"));
        assert_eq!(p.references, vec!["r@example.org", "x0@example.org"]);
        assert_eq!(p.date, Some(1_796_467_238));
        assert_eq!(p.subject, "Re: Hånd");
        assert_eq!(p.base_subject, "Hånd");
        assert_eq!(p.from_name, "Pål");
        assert_eq!(p.from_addr, "pal@example.org");
        assert_eq!(p.addresses.len(), 3);
        assert_eq!(p.list_id.as_deref(), Some("test.lists.example.org"));
        assert!(p.body_text.contains("Hello there"));
        assert!(p.body_hash.is_some());
    }

    #[test]
    fn raw_header_unfolds() {
        let raw =
            b"Subject: x\r\nDATE: Mon, 32 Foo\r\n  2026  99:99\r\nTo: y\r\n\r\nDate: body\r\n";
        assert_eq!(
            raw_header(raw, "date").as_deref(),
            Some("Mon, 32 Foo 2026 99:99")
        );
        assert_eq!(raw_header(raw, "cc"), None);
        assert_eq!(raw_header(b"To: y\r\n\r\nDate: in body\r\n", "date"), None);
        let p = parse(raw);
        assert_eq!(p.date, None);
        assert_eq!(p.bad_date.as_deref(), Some("Mon, 32 Foo 2026 99:99"));
        let p = parse(b"Subject: x\r\n\r\nbody\r\n");
        assert_eq!(p.bad_date.as_deref(), Some(""));
    }

    #[test]
    fn garbage_does_not_panic() {
        for raw in [&b""[..], b"\r\n\r\n", b"\xff\xfe\x00garbage", b"Subject"] {
            let _ = parse(raw);
        }
    }
}
