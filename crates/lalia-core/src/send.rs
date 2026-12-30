// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Composing and sending: drafts, replies and forwards built from stored
//! messages, the message itself (mail-builder), delivery over SMTP, and the
//! sent copy (kept here, and uploaded to the Sent folder at the next sync).

use base64::Engine as _;
use mail_builder::MessageBuilder;
use mail_builder::headers::Header;
use mail_builder::headers::address::Address as MbAddress;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::accounts::load_account;
use crate::mail::{Flags, NewMessage, add_message, canonicalize, parse::parse};
use crate::store::hash_bytes;
use crate::sync::{OpPayload, queue_flags};
use crate::{Core, Error, Result};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Recipient {
    #[serde(default)]
    pub name: String,
    pub address: String,
}

/// A file to attach: from disk, an attachment of a stored message, or the
/// content itself in base64, for what has no path (a pasted picture, a file
/// chosen on Android).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum DraftAttachment {
    File {
        path: String,
    },
    Stored {
        #[cfg_attr(feature = "ts", ts(type = "number"))]
        id: i64,
    },
    Data {
        name: String,
        data: String,
    },
}

/// What a file to attach is, for the list in the message being written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DraftAttachmentInfo {
    pub name: String,
    pub mime_type: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub size: u64,
    /// Why it cannot be attached.
    #[cfg_attr(feature = "ts", ts(optional))]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Draft {
    /// The account to send from.
    pub account: String,
    #[serde(default)]
    pub to: Vec<Recipient>,
    #[serde(default)]
    pub cc: Vec<Recipient>,
    /// Receive the message without being named in it.
    #[serde(default)]
    pub bcc: Vec<Recipient>,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub html: Option<String>,
    /// The message this answers (its id here): sets In-Reply-To and
    /// References, and marks it answered once sent.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub in_reply_to: Option<i64>,
    #[serde(default)]
    pub attachments: Vec<DraftAttachment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ReplyKind {
    Reply,
    ReplyAll,
    Forward,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SendReport {
    /// Nothing was sent (dry run): the counts say what would be.
    pub dry_run: bool,
    /// The sent copy here (none for a dry run).
    #[cfg_attr(feature = "ts", ts(optional))]
    pub message: Option<i64>,
    /// The Message-ID header, without angle brackets.
    pub message_id: String,
    pub recipients: u64,
    pub bytes: u64,
    /// The server folder the sent copy will be uploaded to.
    #[cfg_attr(feature = "ts", ts(optional))]
    pub sent_folder: Option<String>,
    /// How many recipients see each other's addresses (To and Cc).
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub visible: u64,
    /// So many that the user should be asked about Bcc first. Never for a
    /// reply that goes only to those who were in the mail it answers.
    pub ask_bcc: bool,
}

/// From this many recipients who see each other, ask about Bcc.
const MANY_VISIBLE: usize = 11;

/// A built message, ready for SMTP.
struct Built {
    raw: Vec<u8>,
    /// The user's own copy, which also says who got it as Bcc.
    copy: Vec<u8>,
    from: String,
    recipients: Vec<String>,
    message_id: String,
}

pub(crate) fn check_address(a: &str) -> Result<String> {
    let a = a.trim();
    let ok = a.contains('@')
        && !a.starts_with('@')
        && !a.ends_with('@')
        && !a.contains(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | ',' | ';' | '"'));
    if !ok {
        return Err(Error::invalid(format!("not a mail address: {a}")));
    }
    Ok(a.to_string())
}

fn mb_list(list: &[Recipient]) -> Result<MbAddress<'static>> {
    let items = list
        .iter()
        .map(|r| {
            let addr = check_address(&r.address)?;
            Ok(if r.name.trim().is_empty() {
                MbAddress::from(addr)
            } else {
                MbAddress::from((r.name.trim().to_string(), addr))
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(MbAddress::new_list(items))
}

/// "On 2026-12-05 14:03, Anna <anna@example.org> wrote:" style date.
fn short_date(t: i64) -> String {
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let (y, m, d) = crate::time::civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        secs / 3600,
        (secs / 60) % 60
    )
}

fn with_prefix(prefix: &str, base: &str) -> String {
    if base.is_empty() {
        prefix
            .trim_end_matches(' ')
            .trim_end_matches(':')
            .to_string()
            + ":"
    } else {
        format!("{prefix}{base}")
    }
}

fn person(name: &str, addr: &str) -> String {
    if name.is_empty() {
        addr.to_string()
    } else {
        format!("{name} <{addr}>")
    }
}

/// The name of a file on disk, as the recipient will see it.
fn name_of(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "attachment".into())
}

/// The size of a file to attach, which must be one that can be read. The
/// messages name the file: there may be many.
fn check_file(path: &str) -> Result<u64> {
    let name = name_of(path);
    let unreadable = |e| Error::io(format!("cannot read {name}"), e);
    let meta = std::fs::metadata(path).map_err(unreadable)?;
    if meta.is_dir() {
        return Err(Error::invalid(format!(
            "{name} is a folder; only files can be attached"
        )));
    }
    if !meta.is_file() {
        return Err(Error::invalid(format!("{name} is not a file")));
    }
    std::fs::File::open(path).map_err(unreadable)?;
    Ok(meta.len())
}

fn decode(name: &str, data: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| Error::invalid(format!("the content of {name} is not base64")))
}

impl Core {
    /// Name, type, content of a file to attach.
    fn draft_attachment(&self, a: &DraftAttachment) -> Result<(String, String, Vec<u8>)> {
        Ok(match a {
            DraftAttachment::File { path } => {
                let name = name_of(path);
                check_file(path)?;
                let data =
                    std::fs::read(path).map_err(|e| Error::io(format!("cannot read {name}"), e))?;
                (name.clone(), mime_for(&name).to_string(), data)
            }
            DraftAttachment::Stored { id } => {
                let c = self.attachment_content(*id)?;
                let name = if c.filename.trim().is_empty() {
                    self.attachment_file_name(*id)?
                } else {
                    c.filename
                };
                (name, c.mime_type, c.data)
            }
            DraftAttachment::Data { name, data } => (
                name.clone(),
                mime_for(name).to_string(),
                decode(name, data)?,
            ),
        })
    }

    /// Name, type and size of files to attach, in the order given, and what
    /// is wrong with those that cannot be attached.
    pub fn draft_attachments(&self, list: &[DraftAttachment]) -> Vec<DraftAttachmentInfo> {
        list.iter()
            .map(|a| {
                let read = match a {
                    // Not read through here: it may be large.
                    DraftAttachment::File { path } => check_file(path).map(|size| {
                        let name = name_of(path);
                        let mime = mime_for(&name).to_string();
                        (name, mime, size)
                    }),
                    _ => self
                        .draft_attachment(a)
                        .map(|(name, mime, data)| (name, mime, data.len() as u64)),
                };
                match read {
                    Ok((name, mime_type, size)) => DraftAttachmentInfo {
                        name,
                        mime_type,
                        size,
                        problem: None,
                    },
                    Err(e) => DraftAttachmentInfo {
                        name: match a {
                            DraftAttachment::File { path } => name_of(path),
                            DraftAttachment::Stored { id } => format!("attachment {id}"),
                            DraftAttachment::Data { name, .. } => name.clone(),
                        },
                        mime_type: String::new(),
                        size: 0,
                        problem: Some(e.message),
                    },
                }
            })
            .collect()
    }

    fn build(&self, draft: &Draft) -> Result<Built> {
        let account = load_account(&self.db().conn(), &draft.account)?;
        let from = check_address(&account.email)?;
        if draft.to.is_empty() && draft.cc.is_empty() && draft.bcc.is_empty() {
            return Err(Error::invalid("the message has no recipients"));
        }
        let domain = from.rsplit('@').next().unwrap_or("localhost").to_string();
        let message_id = format!("{}@{domain}", uuid::Uuid::new_v4().simple());
        let mut b = MessageBuilder::new()
            .from((account.name.clone(), from.clone()))
            .subject(draft.subject.clone())
            .message_id(message_id.clone())
            .date(crate::time::now())
            .header("User-Agent", mail_builder::headers::raw::Raw::new("Lalia"));
        if !draft.to.is_empty() {
            b = b.to(mb_list(&draft.to)?);
        }
        if !draft.cc.is_empty() {
            b = b.cc(mb_list(&draft.cc)?);
        }
        if draft.to.is_empty() && draft.cc.is_empty() {
            b = b.header(
                "To",
                mail_builder::headers::raw::Raw::new("undisclosed-recipients:;"),
            );
        }
        // Bcc goes in the envelope and in the user's own copy, never in
        // what is sent.
        let bcc = mb_list(&draft.bcc)?;
        if let Some(parent) = draft.in_reply_to {
            let conn = self.db().conn();
            let mid: Option<String> = conn
                .query_row(
                    "SELECT message_id FROM messages WHERE id = ?1",
                    [parent],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or_else(|| Error::not_found(format!("message {parent}")))?;
            if let Some(mid) = mid {
                let mut refs: Vec<String> = conn
                    .prepare("SELECT reference FROM message_references WHERE message_id = ?1 ORDER BY position")?
                    .query_map([parent], |r| r.get(0))?
                    .collect::<std::result::Result<_, _>>()?;
                refs.retain(|r| r != &mid);
                refs.push(mid.clone());
                let start = refs.len().saturating_sub(20);
                b = b.in_reply_to(mid).references(refs[start..].to_vec());
            }
        }
        b = b.text_body(draft.text.clone());
        if let Some(html) = &draft.html {
            b = b.html_body(html.clone());
        }
        for a in &draft.attachments {
            let (name, mime, data) = self.draft_attachment(a)?;
            b = b.attachment(mime, name, data);
        }
        let raw = canonicalize(
            &b.write_to_vec()
                .map_err(|e| Error::io("build the message", e))?,
        );
        let copy = if draft.bcc.is_empty() {
            raw.clone()
        } else {
            let mut copy = b"Bcc: ".to_vec();
            bcc.write_header(&mut copy, 5);
            copy.extend_from_slice(&raw);
            canonicalize(&copy)
        };
        let mut recipients: Vec<String> = draft
            .to
            .iter()
            .chain(&draft.cc)
            .chain(&draft.bcc)
            .map(|r| r.address.trim().to_string())
            .collect();
        let mut seen = std::collections::HashSet::new();
        recipients.retain(|r| seen.insert(r.to_lowercase()));
        Ok(Built {
            raw,
            copy,
            from,
            recipients,
            message_id,
        })
    }

    /// The message a draft would produce, as bytes (for previews and
    /// tests).
    pub fn build_message(&self, draft: &Draft) -> Result<Vec<u8>> {
        Ok(self.build(draft)?.raw)
    }

    /// How many of a draft's recipients see each other, and whether to ask
    /// the user about Bcc before it is sent.
    fn visible_recipients(&self, draft: &Draft) -> Result<(u64, bool)> {
        let visible: std::collections::HashSet<String> = draft
            .to
            .iter()
            .chain(&draft.cc)
            .map(|r| r.address.trim().to_lowercase())
            .collect();
        let n = visible.len();
        if n < MANY_VISIBLE {
            return Ok((n as u64, false));
        }
        let Some(parent) = draft.in_reply_to else {
            return Ok((n as u64, true));
        };
        // Those in the mail that is answered have seen each other already.
        let there: std::collections::HashSet<String> = self
            .db()
            .conn()
            .prepare(
                "SELECT address FROM message_addresses WHERE message_id = ?1 AND kind != 'bcc'",
            )?
            .query_map([parent], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        Ok((n as u64, !visible.is_subset(&there)))
    }

    /// Send a draft, unless the user should be asked about it first: then
    /// nothing is sent, and the report is that of a dry run and says what
    /// to ask (`ask_bcc`).
    pub async fn send_with_care(&self, draft: &Draft) -> Result<SendReport> {
        let ask = self.visible_recipients(draft)?.1;
        self.send(draft, ask).await
    }

    /// Send a draft. The sent copy is kept here and, if the account has a
    /// Sent folder, queued for upload there.
    pub async fn send(&self, draft: &Draft, dry_run: bool) -> Result<SendReport> {
        let built = self.build(draft)?;
        let account = self.get_account(&draft.account)?;
        let server = account.smtp.clone().ok_or_else(|| {
            Error::invalid(format!("account {} has no SMTP server", account.name))
        })?;
        let sent_folder: Option<String> = self
            .db()
            .conn()
            .query_row(
                "SELECT path FROM folders WHERE account_id = ?1 AND role = 'sent' AND selectable = 1 ORDER BY id LIMIT 1",
                [&account.id],
                |r| r.get(0),
            )
            .optional()?;
        let (visible, ask_bcc) = self.visible_recipients(draft)?;
        let mut report = SendReport {
            dry_run,
            message: None,
            message_id: built.message_id.clone(),
            recipients: built.recipients.len() as u64,
            bytes: built.raw.len() as u64,
            sent_folder: sent_folder.clone(),
            visible,
            ask_bcc,
        };
        if dry_run {
            return Ok(report);
        }
        let creds = self.credentials(&account)?;
        crate::smtp::send(
            &server,
            account.tls_pin.as_deref(),
            &creds,
            &built.from,
            &built.recipients,
            &built.raw,
        )
        .await?;

        // Sent: keep the copy, mark the parent answered.
        let id = {
            let mut conn = self.db().conn();
            let tx = conn.transaction()?;
            let mut pending = crate::store::PendingSync::default();
            let added = add_message(
                &tx,
                self.store(),
                &mut pending,
                NewMessage {
                    raw: &built.copy,
                    flags: Flags {
                        seen: true,
                        ..Default::default()
                    },
                    keywords: &[],
                    received: Some(crate::time::now()),
                    kept: true,
                },
            )?;
            let id = added.id();
            // Whose mail it is, also before (or without) a copy on the server.
            tx.execute(
                "INSERT OR IGNORE INTO message_accounts (message_id, account_id) VALUES (?1, ?2)",
                params![id, account.id],
            )?;
            crate::rules::apply(&tx, Some(&[id]), None)?;
            if let Some(folder) = &sent_folder {
                let now = crate::time::now();
                tx.execute(
                    "INSERT INTO pending_ops (account_id, kind, payload, state, created_at, updated_at)
                     VALUES (?1, 'upload', ?2, 'queued', ?3, ?3)",
                    params![
                        account.id,
                        serde_json::to_string(&OpPayload::Upload {
                            message: id,
                            hash: hash_bytes(&built.copy),
                            folder: folder.clone(),
                            unkeep: true,
                            uid_next: None,
                        })
                        .expect("payload encodes"),
                        now
                    ],
                )?;
            }
            if let Some(parent) = draft.in_reply_to {
                let changed = tx.execute(
                    "UPDATE messages SET is_answered = 1 WHERE id = ?1 AND is_answered = 0",
                    [parent],
                )?;
                if changed > 0 {
                    queue_flags(&tx, &[parent], &["\\Answered"], &[])?;
                }
            }
            pending.sync()?;
            tx.commit()?;
            id
        };
        report.message = Some(id);
        self.harvest_addresses()?;
        Ok(report)
    }

    /// A draft that replies to, or forwards, a stored message.
    pub fn reply_draft(
        &self,
        message: i64,
        kind: ReplyKind,
        account: Option<&str>,
    ) -> Result<Draft> {
        let conn = self.db().conn();
        let (hash, base_subject, date, from_name, from_addr): (
            Option<String>,
            String,
            i64,
            String,
            String,
        ) = conn
            .query_row(
                "SELECT hash, base_subject, date, from_name, from_addr FROM messages WHERE id = ?1",
                [message],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?
            .ok_or_else(|| Error::not_found(format!("message {message}")))?;
        // The account: given, or the one the message belongs to (where it is
        // now, if it has been on several), or the first.
        let account = match account {
            Some(a) => {
                load_account(&conn, a)?;
                a.to_string()
            }
            None => conn
                .query_row(
                    "SELECT ma.account_id FROM message_accounts ma WHERE ma.message_id = ?1
                     ORDER BY EXISTS (SELECT 1 FROM locations l JOIN folders f ON f.id = l.folder_id
                                      WHERE l.message_id = ?1 AND f.account_id = ma.account_id) DESC
                     LIMIT 1",
                    [message],
                    |r| r.get(0),
                )
                .optional()?
                .or(conn
                    .query_row(
                        "SELECT id FROM accounts ORDER BY created_at, id LIMIT 1",
                        [],
                        |r| r.get(0),
                    )
                    .optional()?)
                .ok_or_else(|| Error::invalid("there is no account to send from"))?,
        };
        drop(conn);
        let raw = match &hash {
            Some(h) if self.store().contains(h) => self.store().get(h)?,
            _ => Vec::new(),
        };
        let p = parse(&raw);
        let own: std::collections::HashSet<String> = self.own_addresses()?.into_iter().collect();
        let addrs = |kind: crate::mail::parse::AddrKind| -> Vec<Recipient> {
            p.addresses
                .iter()
                .filter(|a| a.kind == kind)
                .map(|a| Recipient {
                    name: a.name.clone(),
                    address: a.address.clone(),
                })
                .collect()
        };
        use crate::mail::parse::AddrKind;
        let from = Recipient {
            name: from_name.clone(),
            address: from_addr.clone(),
        };
        let mut draft = Draft {
            account,
            ..Default::default()
        };
        let quoted_header;
        match kind {
            ReplyKind::Reply | ReplyKind::ReplyAll => {
                let reply_to = addrs(AddrKind::ReplyTo);
                let to_list = addrs(AddrKind::To);
                // Replying to one's own message goes to its recipients.
                draft.to = if own.contains(&from_addr) {
                    to_list.clone()
                } else if !reply_to.is_empty() {
                    reply_to
                } else {
                    vec![from.clone()]
                };
                if kind == ReplyKind::ReplyAll {
                    let mut seen: std::collections::HashSet<String> =
                        draft.to.iter().map(|r| r.address.clone()).collect();
                    for r in to_list.into_iter().chain(addrs(AddrKind::Cc)) {
                        if !own.contains(&r.address) && seen.insert(r.address.clone()) {
                            draft.cc.push(r);
                        }
                    }
                }
                draft.subject = with_prefix("Re: ", &base_subject);
                draft.in_reply_to = Some(message);
                quoted_header = format!(
                    "On {}, {} wrote:",
                    short_date(date),
                    person(&from_name, &from_addr)
                );
                let quoted: String = p
                    .body_text
                    .lines()
                    .map(|l| {
                        if l.is_empty() {
                            ">\n".to_string()
                        } else {
                            format!("> {l}\n")
                        }
                    })
                    .collect();
                draft.text = format!("\n\n{quoted_header}\n{quoted}");
            }
            ReplyKind::Forward => {
                draft.subject = with_prefix("Fwd: ", &base_subject);
                let to: Vec<String> = addrs(AddrKind::To)
                    .iter()
                    .map(|r| person(&r.name, &r.address))
                    .collect();
                draft.text = format!(
                    "\n\n---------- Forwarded message ----------\nFrom: {}\nDate: {}\nSubject: {}\nTo: {}\n\n{}",
                    person(&from_name, &from_addr),
                    short_date(date),
                    p.subject,
                    to.join(", "),
                    p.body_text
                );
                // The text goes along without its HTML, so every file does,
                // but not the pictures of the HTML itself (logos and such).
                draft.attachments = self
                    .read_message(message, false)?
                    .attachments
                    .into_iter()
                    .filter(|a| !a.in_body)
                    .map(|a| DraftAttachment::Stored { id: a.id })
                    .collect();
            }
        }
        Ok(draft)
    }
}

/// A MIME type from a file name, for attachments from disk.
fn mime_for(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "txt" => "text/plain",
        "html" | "htm" => "text/html",
        "csv" => "text/csv",
        "zip" => "application/zip",
        "7z" => "application/x-7z-compressed",
        "gz" | "tgz" => "application/gzip",
        "svg" => "image/svg+xml",
        "heic" => "image/heic",
        "tif" | "tiff" => "image/tiff",
        "bmp" => "image/bmp",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "json" => "application/json",
        "rtf" => "application/rtf",
        "epub" => "application/epub+zip",
        "doc" => "application/msword",
        "xls" => "application/vnd.ms-excel",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odp" => "application/vnd.oasis.opendocument.presentation",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "ics" => "text/calendar",
        "vcf" => "text/vcard",
        "eml" => "message/rfc822",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_prefixes() {
        assert_eq!(short_date(0), "1970-01-01 00:00 UTC");
        assert_eq!(short_date(1_796_083_200 + 3661), "2026-12-01 01:01 UTC");
        assert_eq!(with_prefix("Re: ", "Hei"), "Re: Hei");
        assert_eq!(with_prefix("Re: ", ""), "Re:");
        assert!(check_address("a@b.c").is_ok());
        for bad in ["a", "@b", "a@", "a b@c", "<a@b>", "a@b,c@d"] {
            assert!(check_address(bad).is_err(), "{bad}");
        }
    }
}
