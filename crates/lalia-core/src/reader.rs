// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Reading one message: its headers, text, sanitized HTML, attachments,
//! box and tags and where it is. Also quiet flag changes for the reader
//! (opening a message marks it read without filling the undo history).

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use mail_parser::{MessageParser, PartKind};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::Core;
use crate::boxes::Placement;
use crate::error::{Error, Result};
use crate::restyle::{LEFT_OUT, restyle};
use crate::sync::queue_flags;
use crate::tags::TagMark;

/// One address in a header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct HeaderAddress {
    pub name: String,
    pub address: String,
}

/// A server folder that holds the message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MessagePlace {
    pub account_id: String,
    pub account_name: String,
    pub folder: String,
}

/// An attachment of the message being read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MessageAttachment {
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub id: i64,
    pub filename: String,
    pub mime_type: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub size: i64,
    /// A picture sent as part of the text.
    pub is_inline: bool,
    /// The HTML body shows it, so it need not be listed with the files.
    pub in_body: bool,
    pub thumbnail: Option<String>,
    /// Attachments with the same content outside the trash, this one
    /// included.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub copies: u64,
}

/// Everything the reader shows. Dates are Unix seconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MessageDetail {
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub id: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub thread_id: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub date: i64,
    pub subject: String,
    pub from: Vec<HeaderAddress>,
    pub to: Vec<HeaderAddress>,
    pub cc: Vec<HeaderAddress>,
    pub bcc: Vec<HeaderAddress>,
    pub reply_to: Vec<HeaderAddress>,
    pub message_id: Option<String>,
    pub list_id: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub size: i64,
    pub is_read: bool,
    pub is_flagged: bool,
    pub is_answered: bool,
    pub is_draft: bool,
    /// A copy is kept on this device.
    pub kept: bool,
    /// Server folders that hold it.
    pub places: Vec<MessagePlace>,
    pub trashed: bool,
    /// The body has been downloaded; without it only the headers known
    /// from the server are shown.
    pub available: bool,
    pub keywords: Vec<String>,
    /// All header fields in order, unfolded but not decoded.
    pub headers: Vec<(String, String)>,
    /// The plain text body (converted from HTML when there is no text part).
    pub text: String,
    /// The HTML body, sanitized: no scripts, forms or event handlers.
    /// Pictures in the message are `lalia-att:<attachment id>`; remote
    /// pictures are left out unless allowed.
    pub html: Option<String>,
    /// `html` is in the skin's style: without the sender's colours, fonts
    /// and backgrounds, and without the text the sender has hidden.
    pub restyled: bool,
    /// Remote pictures and styles left out of `html`.
    pub remote_blocked: u32,
    /// Remote content was allowed for this message or its sender.
    pub remote_allowed: bool,
    pub attachments: Vec<MessageAttachment>,
    /// The box it is in; None when it is in none.
    #[serde(rename = "box")]
    pub placement: Option<Placement>,
    pub tags: Vec<TagMark>,
}

/// Flag changes from the reader. Unset fields stay as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FlagChange {
    #[cfg_attr(feature = "ts", ts(type = "Array<number>"))]
    pub ids: Vec<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub read: Option<bool>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub flagged: Option<bool>,
}

fn is_remote(url: &str) -> bool {
    let u = url.trim_start().to_ascii_lowercase();
    u.starts_with("http:") || u.starts_with("https:") || u.starts_with("//")
}

fn strip_angle(s: &str) -> &str {
    s.trim().trim_start_matches('<').trim_end_matches('>')
}

/// Sanitize HTML mail. `cids` maps Content-IDs to attachment ids.
pub fn sanitize_html(html: &str, cids: &HashMap<String, i64>, allow_remote: bool) -> (String, u32) {
    sanitize(html, cids, allow_remote, false)
}

/// See [`sanitize_html`]. With `mark`, a mark stands where a style was left
/// out, for [`restyle`].
pub(crate) fn sanitize(
    html: &str,
    cids: &HashMap<String, i64>,
    allow_remote: bool,
    mark: bool,
) -> (String, u32) {
    let blocked = Arc::new(AtomicU32::new(0));
    let counter = blocked.clone();
    let cids = cids.clone();
    let mut b = ammonia::Builder::default();
    b.add_generic_attributes(["style", "align", "valign", "bgcolor", "width", "height"])
        .add_tag_attributes("img", ["src", "alt", "title", "width", "height"])
        .add_tag_attributes("table", ["cellpadding", "cellspacing", "border"])
        .add_tag_attributes("font", ["color", "face", "size"])
        .add_tags(["font", "center"])
        .url_schemes(["http", "https", "mailto", "cid", "data", "lalia-att"].into())
        .link_rel(Some("noopener noreferrer"))
        .attribute_filter(
            move |element, attribute, value| match (element, attribute) {
                ("img", "src") => {
                    let v = value.trim();
                    if let Some(cid) = v.strip_prefix("cid:") {
                        let key = strip_angle(cid).to_ascii_lowercase();
                        return cids
                            .get(&key)
                            .map(|id| Cow::Owned(format!("lalia-att:{id}")));
                    }
                    if v.to_ascii_lowercase().starts_with("data:image/") {
                        return Some(value.into());
                    }
                    if is_remote(v) {
                        if allow_remote {
                            return Some(value.into());
                        }
                        counter.fetch_add(1, Ordering::Relaxed);
                    }
                    None
                }
                (_, "style") => {
                    let lower = value.to_ascii_lowercase();
                    let script = lower.contains("expression(");
                    let remote = lower.contains("url(") || lower.contains("@import");
                    if script || (remote && !allow_remote) {
                        counter.fetch_add(1, Ordering::Relaxed);
                        return mark.then_some(LEFT_OUT.into());
                    }
                    Some(value.into())
                }
                _ => Some(value.into()),
            },
        );
    let out = b.clean(html).to_string();
    (out, blocked.load(Ordering::Relaxed))
}

fn unfold_headers(raw: &[u8]) -> Vec<(String, String)> {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| p + 2)
        .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|p| p + 1))
        .unwrap_or(raw.len());
    let text = String::from_utf8_lossy(&raw[..end]);
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if line.starts_with([' ', '\t']) {
            if let Some(last) = out.last_mut() {
                last.1.push(' ');
                last.1.push_str(line.trim());
            }
        } else if let Some((name, value)) = line.split_once(':') {
            out.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    out
}

impl Core {
    /// Everything needed to show one message, with HTML as it was sent. With
    /// `allow_remote`, remote pictures stay in the HTML; they are also
    /// allowed for senders listed in the settings.
    pub fn read_message(&self, id: i64, allow_remote: bool) -> Result<MessageDetail> {
        self.read_message_as(id, allow_remote, Some(false))
    }

    /// See [`read_message`](Core::read_message). `restyled`: HTML in the
    /// skin's style or as it was sent; `None` is what the settings say.
    pub fn read_message_as(
        &self,
        id: i64,
        allow_remote: bool,
        restyled: Option<bool>,
    ) -> Result<MessageDetail> {
        let conn = self.db().conn();
        type Row = (
            i64,
            Option<i64>,
            String,
            Option<String>,
            Option<String>,
            i64,
            bool,
            bool,
            bool,
            bool,
            bool,
            Option<i64>,
            Option<String>,
            bool,
            String,
        );
        let row: Row = conn
            .query_row(
                "SELECT thread_id, date, subject, message_id, list_id, size, is_read, is_flagged,
                        is_answered, is_draft, kept, trashed_at, hash, stored, from_addr
                 FROM messages WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?.unwrap_or(id),
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                        r.get(9)?,
                        r.get(10)?,
                        r.get(11)?,
                        r.get(12)?,
                        r.get(13)?,
                        r.get(14)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| Error::not_found(format!("no message {id}")))?;
        let (
            thread_id,
            date,
            subject,
            message_id,
            list_id,
            size,
            is_read,
            is_flagged,
            is_answered,
            is_draft,
            kept,
            trashed_at,
            hash,
            stored,
            from_addr,
        ) = row;

        let mut addrs: HashMap<String, Vec<HeaderAddress>> = HashMap::new();
        {
            let mut st = conn.prepare(
                "SELECT kind, name, address FROM message_addresses WHERE message_id = ?1 ORDER BY kind, position",
            )?;
            for r in st.query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)))? {
                let (kind, name, address) = r?;
                addrs
                    .entry(kind)
                    .or_default()
                    .push(HeaderAddress { name, address });
            }
        }
        let mut take = |k: &str| addrs.remove(k).unwrap_or_default();

        let places = conn
            .prepare(
                "SELECT a.id, a.name, f.path FROM locations l JOIN folders f ON f.id = l.folder_id
                 JOIN accounts a ON a.id = f.account_id WHERE l.message_id = ?1 ORDER BY a.name, f.path",
            )?
            .query_map([id], |r| {
                Ok(MessagePlace {
                    account_id: r.get(0)?,
                    account_name: r.get(1)?,
                    folder: r.get(2)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let keywords = conn
            .prepare("SELECT keyword FROM message_keywords WHERE message_id = ?1 ORDER BY keyword")?
            .query_map([id], |r| r.get(0))?
            .collect::<std::result::Result<Vec<String>, _>>()?;
        let mut parts: Vec<(String, MessageAttachment)> = Vec::new();
        {
            let mut st = conn.prepare(
                "SELECT a.id, a.part, a.filename, a.mime_type, a.size, a.is_inline, a.thumbnail,
                        (SELECT count(*) FROM attachments b JOIN messages bm ON bm.id = b.message_id
                         WHERE b.content_hash = a.content_hash AND bm.trashed_at IS NULL)
                 FROM attachments a WHERE a.message_id = ?1 ORDER BY a.id",
            )?;
            for r in st.query_map([id], |r| {
                Ok((
                    r.get::<_, String>(1)?,
                    MessageAttachment {
                        id: r.get(0)?,
                        filename: r.get(2)?,
                        mime_type: r.get(3)?,
                        size: r.get(4)?,
                        is_inline: r.get(5)?,
                        in_body: false,
                        thumbnail: r.get(6)?,
                        copies: r.get::<_, i64>(7)?.max(1) as u64,
                    },
                ))
            })? {
                parts.push(r?);
            }
        }
        drop(conn);
        let settings = self.settings()?;
        let restyled = restyled.unwrap_or_else(|| settings.restyles());
        let remote_ok = allow_remote
            || settings
                .remote_content_senders
                .iter()
                .any(|s| s.eq_ignore_ascii_case(&from_addr));
        let placement = self.message_box(id)?;
        let tags = self.message_tags(id)?;

        let mut detail = MessageDetail {
            id,
            thread_id,
            date: date.unwrap_or(0),
            subject,
            from: take("from"),
            to: take("to"),
            cc: take("cc"),
            bcc: take("bcc"),
            reply_to: take("reply-to"),
            message_id,
            list_id,
            size,
            is_read,
            is_flagged,
            is_answered,
            is_draft,
            kept,
            places,
            trashed: trashed_at.is_some(),
            available: false,
            keywords,
            headers: Vec::new(),
            text: String::new(),
            html: None,
            restyled: false,
            remote_blocked: 0,
            remote_allowed: remote_ok,
            attachments: Vec::new(),
            placement,
            tags,
        };

        if let (Some(hash), true) = (hash, stored) {
            let raw = self.store().get(&hash)?;
            detail.available = true;
            detail.headers = unfold_headers(&raw);
            if let Some(msg) = MessageParser::default().parse(&raw[..]) {
                let mut text = msg
                    .text_body()
                    .filter(|p| matches!(p.kind(), PartKind::Text))
                    .filter_map(|p| p.text().map(|t| t.into_owned()))
                    .collect::<Vec<_>>()
                    .join("\n");
                let html: Vec<String> = msg
                    .html_body()
                    .filter(|p| matches!(p.kind(), PartKind::Html))
                    .filter_map(|p| p.text().map(|t| t.into_owned()))
                    .collect();
                if text.trim().is_empty() && !html.is_empty() {
                    text = html
                        .iter()
                        .map(|h| mail_parser::decoders::html::html_to_text(h))
                        .collect::<Vec<_>>()
                        .join("\n");
                }
                detail.text = text;
                if !html.is_empty() {
                    let mut cids = HashMap::new();
                    for (part, a) in &parts {
                        if let Some(p) = part.parse::<u32>().ok().and_then(|n| msg.part(n))
                            && let Some(cid) = p.content_id()
                        {
                            cids.insert(strip_angle(cid).to_ascii_lowercase(), a.id);
                        }
                    }
                    let html = html.join("\n<hr>\n");
                    let (clean, blocked) = sanitize(&html, &cids, remote_ok, restyled);
                    for (_, a) in &mut parts {
                        a.in_body = clean.contains(&format!("\"lalia-att:{}\"", a.id));
                    }
                    detail.html = Some(if restyled {
                        restyle(&clean, &html)
                    } else {
                        clean
                    });
                    detail.restyled = restyled;
                    detail.remote_blocked = blocked;
                }
            }
        }
        detail.attachments = parts.into_iter().map(|(_, a)| a).collect();
        Ok(detail)
    }

    /// Set read and flagged state on messages without recording a bulk
    /// action. Server copies get the change through the pending queue.
    /// Returns how many messages changed.
    pub fn set_flags(&self, change: &FlagChange) -> Result<u64> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let ids = serde_json::to_string(&change.ids).expect("ids encode");
        let mut changed = 0u64;
        for (col, flag, value) in [
            ("is_read", "\\Seen", change.read),
            ("is_flagged", "\\Flagged", change.flagged),
        ] {
            let Some(v) = value else { continue };
            let hit: Vec<i64> = tx
                .prepare(&format!(
                    "SELECT id FROM messages WHERE id IN (SELECT value FROM json_each(?1)) AND {col} != ?2 ORDER BY id"
                ))?
                .query_map(params![ids, v], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
            if hit.is_empty() {
                continue;
            }
            tx.execute(
                &format!(
                    "UPDATE messages SET {col} = ?2 WHERE id IN (SELECT value FROM json_each(?1))"
                ),
                params![serde_json::to_string(&hit).expect("ids encode"), v],
            )?;
            if v {
                queue_flags(&tx, &hit, &[flag], &[])?;
            } else {
                queue_flags(&tx, &hit, &[], &[flag])?;
            }
            changed += hit.len() as u64;
        }
        tx.commit()?;
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_and_handlers_are_removed() {
        let (out, blocked) = sanitize_html(
            r#"<p onclick="x()">Hi<script>alert(1)</script></p><form><input></form><a href="javascript:x()">j</a><iframe src="https://x.example"></iframe>"#,
            &HashMap::new(),
            false,
        );
        assert!(!out.contains("script"), "{out}");
        assert!(!out.contains("onclick"), "{out}");
        assert!(!out.contains("javascript"), "{out}");
        assert!(!out.contains("<form"), "{out}");
        assert!(!out.contains("iframe"), "{out}");
        assert!(out.contains("Hi"));
        assert_eq!(blocked, 0);
    }

    #[test]
    fn remote_pictures_wait_for_permission() {
        let html = r#"<img src="https://tracker.example/p.gif"><div style="background:url(http://x.example/b.png)">t</div><img src="cid:Logo@x"><img src="data:image/png;base64,AAAA">"#;
        let cids = HashMap::from([("logo@x".to_string(), 7)]);
        let (out, blocked) = sanitize_html(html, &cids, false);
        assert_eq!(blocked, 2, "{out}");
        assert!(!out.contains("tracker.example"));
        assert!(!out.contains("x.example/b.png"));
        assert!(out.contains(r#"src="lalia-att:7""#), "{out}");
        assert!(out.contains("data:image/png"));
        let (out, blocked) = sanitize_html(html, &cids, true);
        assert_eq!(blocked, 0);
        assert!(out.contains("tracker.example"));
        assert!(out.contains("x.example/b.png"));
    }

    #[test]
    fn links_open_safely() {
        let (out, _) = sanitize_html(
            r#"<a href="https://example.org/">x</a>"#,
            &HashMap::new(),
            false,
        );
        assert!(out.contains("noopener"), "{out}");
    }

    #[test]
    fn headers_are_unfolded() {
        let h = unfold_headers(b"Subject: a\r\n  long one\r\nFrom: x@y\r\n\r\nBody: no\r\n");
        assert_eq!(
            h,
            vec![
                ("Subject".into(), "a long one".into()),
                ("From".into(), "x@y".into())
            ]
        );
    }
}
