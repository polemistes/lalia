// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Deterministic generator of synthetic mail for tests.
//!
//! [`generate`] builds a [`Fixture`]: the raw messages (CRLF line endings,
//! the canonical form of PLAN.md section 4), their folder, flags and tags, and
//! a [`Manifest`] that records what each message contains: the ground truth
//! that import, duplicate detection, threading, search and attachment tests
//! check against. Writers put a fixture into an mbox file, a Thunderbird
//! folder tree, a Maildir++ tree or an IMAP server.

pub mod content;
pub mod encode;
pub mod files;
pub mod maildir;
pub mod malformed;
pub mod mbox;

use std::collections::{BTreeSet, HashSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::rng::Rng;
use content::{MailingList, Person};
use encode::*;

/// 2005-01-01T00:00:00Z: the earliest fixture date.
pub const START: i64 = 1_104_537_600;
/// 2026-12-01T00:00:00Z: the latest fixture date (before replies).
pub const END: i64 = 1_796_083_200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Number of messages, duplicates included.
    pub count: usize,
    pub seed: u64,
    /// Every n-th message gets an attachment of about 5.5 MB. 0 turns
    /// large attachments off.
    pub large_every: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            count: 1000,
            seed: 1,
            large_every: 2000,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flags {
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub draft: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DupLevel {
    /// Byte-for-byte the same message.
    Identical,
    /// Same Message-ID, different bytes (an extra Received header).
    MessageId,
    /// Same sender, date and body, but a different Message-ID.
    Content,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Duplicate {
    pub of: usize,
    pub level: DupLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentInfo {
    pub filename: String,
    pub mime_type: String,
    pub size: usize,
    pub sha256: String,
    pub inline: bool,
    /// The same file is attached to other messages too.
    pub shared: bool,
}

/// What one generated message contains.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub index: usize,
    pub sha256: String,
    pub size: usize,
    /// Message-ID without angle brackets, if the message has one.
    pub message_id: Option<String>,
    pub folder: String,
    pub flags: Flags,
    pub keywords: Vec<String>,
    /// Date header as Unix time, if present and valid.
    pub date: Option<i64>,
    /// When the message arrived; the date to fall back on.
    pub received: i64,
    /// Lowercased sender address.
    pub from: String,
    pub from_name: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    /// Decoded subject.
    pub subject: String,
    pub list_id: Option<String>,
    /// Index of the message this one replies to.
    pub parent: Option<usize>,
    /// Index of the first message of the thread.
    pub thread_root: usize,
    pub attachments: Vec<AttachmentInfo>,
    /// A word that occurs only in this message's body (and its duplicates).
    pub marker: String,
    /// Odd or notable things about this message, such as `missing_date`.
    pub features: Vec<String>,
    pub duplicate: Option<Duplicate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub config: Config,
    /// Folder paths, with `/` as separator.
    pub folders: Vec<String>,
    pub entries: Vec<Entry>,
    /// Messages written to mbox output only, marked as expunged the way
    /// Thunderbird leaves them until a folder is compacted. An importer must
    /// skip them.
    pub expunged_count: usize,
}

/// A generated message with its mailbox state.
#[derive(Debug, Clone)]
pub struct Message {
    pub raw: Vec<u8>,
    pub folder: String,
    pub flags: Flags,
    pub keywords: Vec<String>,
    pub received: i64,
}

pub struct Fixture {
    pub messages: Vec<Message>,
    pub expunged: Vec<Message>,
    pub manifest: Manifest,
}

pub fn sha256_hex(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

pub fn generate(config: &Config) -> Fixture {
    Gen::new(config.clone()).run()
}

#[derive(Clone)]
struct Attachment {
    filename: String,
    mime: String,
    data: Vec<u8>,
    shared: bool,
}

/// MIME part under construction: its own header lines (CRLF-terminated) and
/// its body.
struct Part {
    head: String,
    body: Vec<u8>,
}

/// Per-message facts kept for threading.
struct ThreadInfo {
    message_id: Option<String>,
    references: Vec<String>,
    base_subject: String,
    from: Person,
    to: Vec<Person>,
    list: Option<usize>,
    date: i64,
    root: usize,
}

const KEYWORDS: &[&str] = &[
    "$label1", "$label2", "$label3", "$label4", "$label5", "work", "family", "receipts",
];

struct Gen {
    config: Config,
    rng: Rng,
    people: Vec<Person>,
    me: Person,
    pool: Vec<Attachment>,
    messages: Vec<Message>,
    entries: Vec<Entry>,
    threads: Vec<ThreadInfo>,
    boundary_n: u64,
}

impl Gen {
    fn new(config: Config) -> Self {
        let mut rng = Rng::new(config.seed);
        let mut prng = rng.fork();
        let people = content::people(&mut prng, 300);
        let mut arng = rng.fork();
        let pool = shared_pool(&mut arng);
        Self {
            config,
            rng,
            people,
            me: content::me(),
            pool,
            messages: Vec::new(),
            entries: Vec::new(),
            threads: Vec::new(),
            boundary_n: 0,
        }
    }

    fn run(mut self) -> Fixture {
        let count = self.config.count;
        let n_ident = count / 50;
        let n_mid = count / 100;
        let n_content = count / 100;
        let base = count - n_ident - n_mid - n_content;
        for i in 0..base {
            let mut r = self.rng.fork();
            self.generate_one(&mut r, i, base);
        }
        let mut drng = self.rng.fork();
        self.plant_duplicates(&mut drng, base, n_ident, n_mid, n_content);
        let mut xrng = self.rng.fork();
        let expunged = (0..count / 200)
            .map(|k| self.expunged_message(&mut xrng, k))
            .collect();
        // Flags may have changed after a message was built (answered when a
        // reply was generated); copy them into the manifest.
        for (e, m) in self.entries.iter_mut().zip(&self.messages) {
            e.flags = m.flags;
        }
        let folders: BTreeSet<String> = self.messages.iter().map(|m| m.folder.clone()).collect();
        Fixture {
            messages: self.messages,
            expunged,
            manifest: Manifest {
                config: self.config,
                folders: folders.into_iter().collect(),
                entries: self.entries,
                expunged_count: count / 200,
            },
        }
    }

    fn boundary(&mut self) -> String {
        self.boundary_n += 1;
        format!("----=_Part_{:x}_{}", self.config.seed, self.boundary_n)
    }

    fn person(&self, r: &mut Rng) -> Person {
        r.pick(&self.people).clone()
    }

    fn generate_one(&mut self, r: &mut Rng, i: usize, base: usize) {
        let mut features: Vec<String> = Vec::new();
        let span = END - START;
        let mut date = START
            + (span as i128 * i as i128 / base.max(1) as i128) as i64
            + r.range(-86_400, 86_400);

        // Threading: reply to a recent message.
        let mut parent = None;
        if i > 10 && r.chance(0.25) {
            let lo = i.saturating_sub(300);
            for _ in 0..5 {
                let p = lo + r.below((i - lo) as u64) as usize;
                if self.threads[p].message_id.is_some() {
                    parent = Some(p);
                    break;
                }
            }
        }

        let me = self.me.clone();
        let (from, to, mut cc, list, subject, base_subject, refs, root);
        let mut is_draft = false;
        if let Some(p) = parent {
            let pt = &self.threads[p];
            date = date.max(pt.date + r.range(600, 3 * 86_400));
            list = pt.list;
            let replier = if pt.from == me {
                pt.to.first().cloned().unwrap_or_else(|| self.person(r))
            } else if list.is_some() {
                if r.chance(0.2) {
                    me.clone()
                } else {
                    self.person(r)
                }
            } else if r.chance(0.6) {
                me.clone()
            } else {
                self.person(r)
            };
            let mut t = vec![pt.from.clone()];
            if let Some(l) = list {
                t = vec![list_person(&content::LISTS[l])];
            }
            from = replier;
            to = t;
            cc = Vec::new();
            let prefix = *r.pick(&["Re: ", "Re: ", "Re: ", "RE: ", "SV: ", "AW: ", "Re: Re: "]);
            let forward = r.chance(0.08);
            subject = if forward {
                format!("Fwd: {}", pt.base_subject)
            } else {
                format!("{prefix}{}", pt.base_subject)
            };
            base_subject = pt.base_subject.clone();
            let mut rf = pt.references.clone();
            if let Some(id) = &pt.message_id {
                rf.push(id.clone());
            }
            refs = rf;
            root = pt.root;
            if from == me {
                self.messages[p].flags.answered = true;
            }
        } else {
            base_subject = content::subject(r);
            subject = base_subject.clone();
            refs = Vec::new();
            root = i;
            let kind = r.weighted(&[15, 10, 1, 74]);
            match kind {
                0 => {
                    let l = r.below(content::LISTS.len() as u64) as usize;
                    from = self.person(r);
                    to = vec![list_person(&content::LISTS[l])];
                    cc = Vec::new();
                    list = Some(l);
                }
                1 | 2 => {
                    from = me.clone();
                    to = (0..r.range(1, 3)).map(|_| self.person(r)).collect();
                    cc = Vec::new();
                    list = None;
                    is_draft = kind == 2;
                }
                _ => {
                    from = self.person(r);
                    let mut t = vec![me.clone()];
                    for _ in 0..r.below(3) {
                        t.push(self.person(r));
                    }
                    to = t;
                    cc = Vec::new();
                    list = None;
                }
            }
        }
        if list.is_none() && r.chance(0.2) {
            cc = (0..r.range(1, 3)).map(|_| self.person(r)).collect();
        }
        let bcc: Vec<Person> = if from == me && list.is_none() && r.chance(0.05) {
            vec![self.person(r)]
        } else {
            Vec::new()
        };

        let message_id = if r.chance(0.015) {
            features.push("missing_message_id".into());
            None
        } else {
            let domain = from
                .address
                .rsplit('@')
                .next()
                .unwrap_or("example.org")
                .to_lowercase();
            Some(format!("{:016x}.{i}@{domain}", r.next_u64()))
        };

        // Folder and flags.
        let year = civil_from_days(date.div_euclid(86_400)).0;
        let folder = if is_draft {
            "Drafts".to_string()
        } else if from == me {
            "Sent".to_string()
        } else if let Some(l) = list {
            format!("Lists/{}", content::LISTS[l].name)
        } else if date < END - 2 * 365 * 86_400 && r.chance(0.6) {
            format!("Archive/{year}")
        } else {
            match r.weighted(&[90, 5, 3, 2]) {
                0 => "INBOX".to_string(),
                1 => "Work/Projects".to_string(),
                2 => "Ærlig talt".to_string(),
                _ => "Work".to_string(),
            }
        };
        let flags = Flags {
            seen: from == me || r.chance(if date < END - 365 * 86_400 { 0.95 } else { 0.5 }),
            flagged: r.chance(0.04),
            answered: false,
            draft: is_draft,
        };
        let mut keywords = Vec::new();
        if r.chance(0.07) {
            keywords.push(r.pick(KEYWORDS).to_string());
            if r.chance(0.3) {
                let k = r.pick(KEYWORDS).to_string();
                if !keywords.contains(&k) {
                    keywords.push(k);
                }
            }
        }

        // Body text.
        let marker = content::marker(i);
        let paragraphs = r.range(1, 4) as usize;
        let mut text = content::body_text(r, paragraphs);
        if r.chance(0.015) {
            features.push("from_lines".into());
            text.push_str("\n\nFrom the archive, as promised:\nFrom here on it gets odd.\n>From quoted already.");
        }
        if let Some(p) = parent {
            let pt = &self.threads[p];
            let who = if pt.from.name.is_empty() {
                &pt.from.address
            } else {
                &pt.from.name
            };
            text.push_str(&format!(
                "\n\nOn {}, {who} wrote:\n",
                rfc5322_date(pt.date, 0)
            ));
            let q = content::sentence(r);
            text.push_str(&format!("> {q}\n> {}", content::sentence(r)));
        }
        text.push_str(&format!(
            "\n\nReference {marker}.\n\n-- \n{}",
            if from.name.is_empty() {
                &from.address
            } else {
                &from.name
            }
        ));

        // Header oddities.
        let utf8_headers = r.chance(0.01);
        if utf8_headers {
            features.push("utf8_headers".into());
        }
        let date_header = if r.chance(0.01) {
            features.push("missing_date".into());
            None
        } else if r.chance(0.005) {
            features.push("bad_date".into());
            Some(
                r.pick(&[
                    "yesterday afternoon",
                    "32 Foo 2009 25:61:00 +9999",
                    "Mon, 00 Jan 0000",
                ])
                .to_string(),
            )
        } else {
            let off = *r.pick(&[0, 60, 120, -300, -480, 330, 540, 60, 60, 0]);
            Some(rfc5322_date(date, off))
        };
        let subject_mode = if r.chance(0.005) {
            features.push("no_subject".into());
            0
        } else if r.chance(0.005) {
            features.push("empty_subject".into());
            1
        } else if r.chance(0.005) {
            features.push("long_subject".into());
            2
        } else {
            3
        };
        let subject = match subject_mode {
            0 | 1 => String::new(),
            2 => format!(
                "{subject} – {}",
                (0..30)
                    .map(|_| content::sentence(r))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            _ => subject,
        };
        let lowercase_names = r.chance(0.005);
        if lowercase_names {
            features.push("lowercase_header_names".into());
        }
        let undisclosed = from == me && list.is_none() && r.chance(0.01);
        if undisclosed {
            features.push("undisclosed_recipients".into());
        }

        // Body structure.
        let kind = r.weighted(&[30, 10, 20, 5, 15, 6, 4, 3, 4, 2, 1]);
        let mut attachments: Vec<Attachment> = Vec::new();
        let mut inline: Vec<Attachment> = Vec::new();
        let body_part = match kind {
            0 => self.text_part(r, &text, &mut features),
            1 => self.legacy_part(r, &text, &mut features),
            2 => self.alternative(r, &text, &mut features),
            3 => {
                features.push("html_only".into());
                self.html_part(r, &text, &mut features, None)
            }
            4 | 5 => {
                let body = if kind == 4 {
                    self.text_part(r, &text, &mut features)
                } else {
                    self.alternative(r, &text, &mut features)
                };
                for _ in 0..r.range(1, 3) {
                    attachments.push(self.attachment(r));
                }
                let mut parts = vec![body];
                for a in &attachments {
                    parts.push(attachment_part(r, a, false, &mut features));
                }
                let b = self.boundary();
                multipart("mixed", &b, parts)
            }
            6 => {
                features.push("inline_image".into());
                let img = Attachment {
                    filename: "image001.png".into(),
                    mime: "image/png".into(),
                    data: files::png(
                        r.range(16, 64) as u32,
                        r.range(16, 64) as u32,
                        rgb(r),
                        rgb(r),
                    ),
                    shared: false,
                };
                let plain = self.text_part(r, &text, &mut features);
                let html = self.html_part(r, &text, &mut features, Some("img1@lalia.example.org"));
                let mut imgp = attachment_part(r, &img, true, &mut features);
                imgp.head
                    .push_str("Content-ID: <img1@lalia.example.org>\r\n");
                inline.push(img);
                let b1 = self.boundary();
                let related =
                    multipart_with("related", &b1, vec![html, imgp], "; type=\"text/html\"");
                let b2 = self.boundary();
                multipart("alternative", &b2, vec![plain, related])
            }
            7 => {
                features.push("forwarded_rfc822".into());
                let inner = self.inner_message(r);
                let a = Attachment {
                    filename: "Forwarded message.eml".into(),
                    mime: "message/rfc822".into(),
                    data: inner,
                    shared: false,
                };
                let body = self.text_part(r, &text, &mut features);
                let fwd = Part {
                    head: "Content-Type: message/rfc822\r\nContent-Disposition: attachment; filename=\"Forwarded message.eml\"\r\n".into(),
                    body: a.data.clone(),
                };
                attachments.push(a);
                let b = self.boundary();
                multipart("mixed", &b, vec![body, fwd])
            }
            8 => {
                features.push("base64_text".into());
                Part {
                    head: "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n".into(),
                    body: base64_lines(crlf(&text).as_bytes()).into_bytes(),
                }
            }
            9 => {
                features.push("no_mime".into());
                Part {
                    head: String::new(),
                    body: crlf(&ascii_only(&text)).into_bytes(),
                }
            }
            _ => {
                let mislabel = r.chance(0.5);
                features.push(
                    if mislabel {
                        "mislabelled_charset"
                    } else {
                        "unknown_charset"
                    }
                    .into(),
                );
                let cs = if mislabel { "us-ascii" } else { "x-unknown" };
                Part {
                    head: format!(
                        "Content-Type: text/plain; charset={cs}\r\nContent-Transfer-Encoding: 8bit\r\n"
                    ),
                    body: crlf(&text).into_bytes(),
                }
            }
        };
        // A large attachment on every n-th message.
        let body_part = if self.config.large_every > 0
            && i % self.config.large_every == self.config.large_every - 1
        {
            features.push("large_attachment".into());
            let big = Attachment {
                filename: format!("archive-{i}.bin"),
                mime: "application/octet-stream".into(),
                data: r.bytes(5_500_000),
                shared: false,
            };
            let p = attachment_part(r, &big, false, &mut features);
            attachments.push(big);
            let b = self.boundary();
            multipart("mixed", &b, vec![body_part, p])
        } else {
            body_part
        };

        // Top-level headers.
        let mut h = String::new();
        let name = |n: &str| {
            if lowercase_names {
                n.to_lowercase()
            } else {
                n.to_string()
            }
        };
        if r.chance(0.3) {
            h.push_str(&format!(
                "Received: from mx{}.example.net (mx.example.net [192.0.2.{}])\r\n\tby mail.example.org with ESMTPS; {}\r\n",
                r.below(9),
                r.below(250),
                rfc5322_date(date + 5, 0)
            ));
        }
        if let Some(d) = &date_header {
            h.push_str(&format!("{}: {d}\r\n", name("Date")));
        }
        h.push_str(&fold_header(
            &name("From"),
            &fmt_addr(r, &from, utf8_headers),
        ));
        if undisclosed {
            h.push_str(&format!("{}: undisclosed-recipients:;\r\n", name("To")));
        } else {
            h.push_str(&fold_header(&name("To"), &fmt_addrs(r, &to, utf8_headers)));
        }
        if !cc.is_empty() {
            h.push_str(&fold_header("Cc", &fmt_addrs(r, &cc, utf8_headers)));
        }
        if !bcc.is_empty() {
            h.push_str(&fold_header("Bcc", &fmt_addrs(r, &bcc, utf8_headers)));
        }
        match subject_mode {
            0 => {}
            1 => h.push_str(&format!("{}: \r\n", name("Subject"))),
            _ => h.push_str(&fold_header(
                &name("Subject"),
                &enc_text(r, &subject, utf8_headers),
            )),
        }
        if let Some(id) = &message_id {
            h.push_str(&format!("Message-ID: <{id}>\r\n"));
        }
        if let Some(last) = refs.last() {
            h.push_str(&format!("In-Reply-To: <{last}>\r\n"));
            let all: Vec<String> = refs.iter().map(|x| format!("<{x}>")).collect();
            h.push_str(&fold_header("References", &all.join(" ")));
        }
        if let Some(l) = list {
            let ml = &content::LISTS[l];
            h.push_str(&format!("List-Id: {} <{}>\r\n", ml.name, ml.id));
            h.push_str(&format!(
                "List-Unsubscribe: <mailto:{}?subject=unsubscribe>\r\n",
                ml.address.replace('@', "-request@")
            ));
            h.push_str("Precedence: list\r\n");
        }
        if !body_part.head.is_empty() {
            h.push_str("MIME-Version: 1.0\r\n");
        }
        h.push_str(&body_part.head);
        if r.chance(0.3) {
            h.push_str(&format!(
                "X-Mailer: {}\r\n",
                r.pick(&["Lalia Fixture 1.0", "Example Mail 7.2", "Posteverket 3"])
            ));
        }
        let mut raw = h.into_bytes();
        raw.extend_from_slice(b"\r\n");
        raw.extend_from_slice(&body_part.body);

        let received = date + r.range(1, 600);
        let decoded_subject = subject.clone();
        let entry = Entry {
            index: i,
            sha256: sha256_hex(&raw),
            size: raw.len(),
            message_id: message_id.clone(),
            folder: folder.clone(),
            flags,
            keywords: keywords.clone(),
            date: (!features
                .iter()
                .any(|f| f == "missing_date" || f == "bad_date"))
            .then_some(date),
            received,
            from: from.address.to_lowercase(),
            from_name: from.name.clone(),
            to: if undisclosed {
                Vec::new()
            } else {
                to.iter().map(|p| p.address.to_lowercase()).collect()
            },
            cc: cc.iter().map(|p| p.address.to_lowercase()).collect(),
            bcc: bcc.iter().map(|p| p.address.to_lowercase()).collect(),
            subject: decoded_subject,
            list_id: list.map(|l| content::LISTS[l].id.to_string()),
            parent,
            thread_root: root,
            attachments: attachments
                .iter()
                .map(|a| info(a, false))
                .chain(inline.iter().map(|a| info(a, true)))
                .collect(),
            marker,
            features,
            duplicate: None,
        };
        self.threads.push(ThreadInfo {
            message_id,
            references: refs,
            base_subject,
            from,
            to,
            list,
            date,
            root,
        });
        self.messages.push(Message {
            raw,
            folder,
            flags,
            keywords,
            received,
        });
        self.entries.push(entry);
    }

    fn text_part(&mut self, _r: &mut Rng, text: &str, _f: &mut Vec<String>) -> Part {
        Part {
            head: "Content-Type: text/plain; charset=utf-8; format=flowed\r\nContent-Transfer-Encoding: 8bit\r\n".into(),
            body: crlf(text).into_bytes(),
        }
    }

    fn legacy_part(&mut self, r: &mut Rng, text: &str, f: &mut Vec<String>) -> Part {
        let cs = *r.pick(&["iso-8859-1", "iso-8859-15", "windows-1252"]);
        let bytes = to_charset(&crlf(text).replace("\r\n", "\n"), cs);
        if r.chance(0.2) {
            f.push("legacy_8bit".into());
            let mut body = Vec::new();
            for (k, line) in bytes.split(|&b| b == b'\n').enumerate() {
                if k > 0 {
                    body.extend_from_slice(b"\r\n");
                }
                body.extend_from_slice(line);
            }
            body.extend_from_slice(b"\r\n");
            return Part {
                head: format!(
                    "Content-Type: text/plain; charset={cs}\r\nContent-Transfer-Encoding: 8bit\r\n"
                ),
                body,
            };
        }
        f.push("legacy_charset".into());
        let mut body = quoted_printable(&bytes).into_bytes();
        body.extend_from_slice(b"\r\n");
        Part {
            head: format!(
                "Content-Type: text/plain; charset=\"{cs}\"\r\nContent-Transfer-Encoding: quoted-printable\r\n"
            ),
            body,
        }
    }

    fn html_part(
        &mut self,
        r: &mut Rng,
        text: &str,
        f: &mut Vec<String>,
        cid: Option<&str>,
    ) -> Part {
        let mut html = String::from(
            "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><style>p { font-family: sans-serif; }</style></head><body>\n",
        );
        for para in text.split("\n\n") {
            html.push_str("<p>");
            html.push_str(&content::html_escape(para).replace('\n', "<br>\n"));
            html.push_str("</p>\n");
        }
        if let Some(c) = cid {
            html.push_str(&format!("<p><img src=\"cid:{c}\" alt=\"inline\"></p>\n"));
        }
        if r.chance(0.2) {
            f.push("remote_image".into());
            html.push_str("<img src=\"https://tracker.example.com/pixel.png?id=42\" width=\"1\" height=\"1\">\n");
        }
        if r.chance(0.05) {
            f.push("html_script".into());
            html.push_str("<script>document.title = 'should never run';</script>\n");
        }
        html.push_str("</body></html>\n");
        let b64 = r.chance(0.3);
        Part {
            head: format!(
                "Content-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: {}\r\n",
                if b64 { "base64" } else { "quoted-printable" }
            ),
            body: if b64 {
                base64_lines(crlf(&html).as_bytes()).into_bytes()
            } else {
                let mut b = quoted_printable(html.as_bytes()).into_bytes();
                b.extend_from_slice(b"\r\n");
                b
            },
        }
    }

    fn alternative(&mut self, r: &mut Rng, text: &str, f: &mut Vec<String>) -> Part {
        let mut plain = quoted_printable(text.as_bytes()).into_bytes();
        plain.extend_from_slice(b"\r\n");
        let plain = Part {
            head: "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n".into(),
            body: plain,
        };
        let html = self.html_part(r, text, f, None);
        let b = self.boundary();
        multipart("alternative", &b, vec![plain, html])
    }

    fn attachment(&mut self, r: &mut Rng) -> Attachment {
        if r.chance(0.5) {
            let mut a = r.pick(&self.pool).clone();
            a.shared = true;
            return a;
        }
        let n = r.below(10_000);
        match r.weighted(&[40, 30, 15, 10, 5]) {
            0 => Attachment {
                filename: format!(
                    "{}.png",
                    r.pick(&[
                        "photo",
                        "IMG",
                        "skjermbilde",
                        "Bild",
                        "スクリーンショット",
                        "diagram"
                    ])
                    .to_string()
                        + &format!("_{n}")
                ),
                mime: "image/png".into(),
                data: files::png(r.range(8, 96) as u32, r.range(8, 96) as u32, rgb(r), rgb(r)),
                shared: false,
            },
            1 => {
                let title = content::subject(r);
                let lines: Vec<String> = (0..r.range(1, 8)).map(|_| content::sentence(r)).collect();
                Attachment {
                    filename: format!(
                        "{}_{n}.pdf",
                        r.pick(&[
                            "report",
                            "faktura",
                            "Rechnung",
                            "minutes",
                            "Søknad",
                            "contrat-signé"
                        ])
                    ),
                    mime: "application/pdf".into(),
                    data: files::pdf(&title, &lines),
                    shared: false,
                }
            }
            2 => Attachment {
                filename: format!("notes_{n}.txt"),
                mime: "text/plain".into(),
                data: crlf(&content::body_text(r, 2)).into_bytes(),
                shared: false,
            },
            3 => {
                let size = r.range(1_000, 50_000) as usize;
                Attachment {
                    filename: format!("data_{n}.bin"),
                    mime: "application/octet-stream".into(),
                    data: r.bytes(size),
                    shared: false,
                }
            }
            _ => {
                let size = r.range(5_000, 30_000) as usize;
                Attachment {
                    filename: format!("Dokument {n}.docx"),
                    mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                        .into(),
                    data: r.bytes(size),
                    shared: false,
                }
            }
        }
    }

    fn inner_message(&mut self, r: &mut Rng) -> Vec<u8> {
        let from = self.person(r);
        let d = START + r.below((END - START) as u64) as i64;
        let subject = content::subject(r);
        let text = content::body_text(r, 2);
        let mut s = format!(
            "Date: {}\r\nFrom: {}\r\nTo: {}\r\nSubject: {}\r\nMessage-ID: <{:016x}.inner@example.net>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n",
            rfc5322_date(d, 0),
            fmt_addr(r, &from, false),
            fmt_addr(r, &self.me.clone(), false),
            enc_text(r, &subject, false),
            r.next_u64()
        );
        s.push_str(&crlf(&text));
        s.into_bytes()
    }

    fn plant_duplicates(
        &mut self,
        r: &mut Rng,
        base: usize,
        n_ident: usize,
        n_mid: usize,
        n_content: usize,
    ) {
        let with_id: Vec<usize> = (0..base)
            .filter(|&i| self.entries[i].message_id.is_some())
            .collect();
        let mut used = HashSet::new();
        let mut pick = |r: &mut Rng, from: &[usize]| loop {
            let i = *r.pick(from);
            if used.insert(i) || used.len() >= from.len() {
                return i;
            }
        };
        let all: Vec<usize> = (0..base).collect();
        let plan: Vec<(DupLevel, usize)> = std::iter::repeat_n(DupLevel::Identical, n_ident)
            .chain(std::iter::repeat_n(DupLevel::MessageId, n_mid))
            .chain(std::iter::repeat_n(DupLevel::Content, n_content))
            .map(|l| {
                let src = if l == DupLevel::Identical {
                    pick(r, &all)
                } else {
                    pick(r, &with_id)
                };
                (l, src)
            })
            .collect();
        for (level, src) in plan {
            let idx = self.messages.len();
            let orig = self.messages[src].clone();
            let mut e = self.entries[src].clone();
            let (raw, feature) = match level {
                DupLevel::Identical => (orig.raw.clone(), "duplicate_identical"),
                DupLevel::MessageId => {
                    let mut raw = format!(
                        "Received: from relay{}.example.net by mx.example.org; {}\r\n",
                        r.below(100),
                        rfc5322_date(e.received + 60, 0)
                    )
                    .into_bytes();
                    raw.extend_from_slice(&orig.raw);
                    (raw, "duplicate_message_id")
                }
                DupLevel::Content => {
                    let old = format!(
                        "Message-ID: <{}>\r\n",
                        e.message_id.as_deref().unwrap_or_default()
                    );
                    let new_id = format!("{:016x}.resent@example.org", r.next_u64());
                    let new = format!("Message-ID: <{new_id}>\r\n");
                    e.message_id = Some(new_id);
                    (
                        replace_once(&orig.raw, old.as_bytes(), new.as_bytes()),
                        "duplicate_content",
                    )
                }
            };
            let folder = if level == DupLevel::Identical {
                if orig.folder == "INBOX" {
                    "Backup".to_string()
                } else {
                    "INBOX".to_string()
                }
            } else {
                orig.folder.clone()
            };
            e.index = idx;
            e.received = orig.received + 60;
            e.sha256 = sha256_hex(&raw);
            e.size = raw.len();
            e.folder = folder.clone();
            e.features.push(feature.into());
            e.duplicate = Some(Duplicate { of: src, level });
            self.messages.push(Message {
                raw,
                folder,
                flags: orig.flags,
                keywords: orig.keywords.clone(),
                received: orig.received + 60,
            });
            self.entries.push(e);
        }
    }

    fn expunged_message(&mut self, r: &mut Rng, k: usize) -> Message {
        let from = self.person(r);
        let d = START + r.below((END - START) as u64) as i64;
        let raw = format!(
            "Date: {}\r\nFrom: {}\r\nTo: {}\r\nSubject: Expunged message {k}\r\nMessage-ID: <{:016x}.expunged@example.net>\r\n\r\nThis message was deleted and must not be imported.\r\n",
            rfc5322_date(d, 0),
            fmt_addr(r, &from, false),
            self.me.address,
            r.next_u64()
        );
        Message {
            raw: raw.into_bytes(),
            folder: "INBOX".into(),
            flags: Flags {
                seen: true,
                ..Flags::default()
            },
            keywords: Vec::new(),
            received: d,
        }
    }
}

fn shared_pool(r: &mut Rng) -> Vec<Attachment> {
    let mut v = vec![
        Attachment {
            filename: "logo.png".into(),
            mime: "image/png".into(),
            data: files::png(64, 64, [20, 60, 160], [240, 240, 255]),
            shared: true,
        },
        Attachment {
            filename: "map.png".into(),
            mime: "image/png".into(),
            data: files::png(160, 120, [30, 120, 40], [200, 220, 120]),
            shared: true,
        },
        Attachment {
            filename: "photo.png".into(),
            mime: "image/png".into(),
            data: files::png(200, 150, [200, 80, 20], [20, 20, 90]),
            shared: true,
        },
        Attachment {
            filename: "terms-and-conditions.txt".into(),
            mime: "text/plain".into(),
            data: crlf(&content::body_text(r, 6)).into_bytes(),
            shared: true,
        },
        Attachment {
            filename: "budget-2024.csv".into(),
            mime: "text/csv".into(),
            data: b"item,amount\r\nrent,12000\r\nfood,4500\r\ntravel,2300\r\n".to_vec(),
            shared: true,
        },
    ];
    for (name, title) in [
        ("agenda.pdf", "Agenda"),
        ("company-letterhead.pdf", "Example Company"),
        ("Årsplan 2025.pdf", "Arsplan 2025"),
        ("price list.pdf", "Price list"),
    ] {
        let lines: Vec<String> = (0..6).map(|_| content::sentence(r)).collect();
        v.push(Attachment {
            filename: name.into(),
            mime: "application/pdf".into(),
            data: files::pdf(title, &lines),
            shared: true,
        });
    }
    v
}

fn info(a: &Attachment, inline: bool) -> AttachmentInfo {
    AttachmentInfo {
        filename: a.filename.clone(),
        mime_type: a.mime.clone(),
        size: a.data.len(),
        sha256: sha256_hex(&a.data),
        inline,
        shared: a.shared,
    }
}

fn rgb(r: &mut Rng) -> [u8; 3] {
    let b = r.bytes(3);
    [b[0], b[1], b[2]]
}

fn list_person(l: &MailingList) -> Person {
    Person {
        name: String::new(),
        address: l.address.to_string(),
    }
}

/// `\n` to CRLF, ending with CRLF.
fn crlf(text: &str) -> String {
    let mut s = text.replace("\r\n", "\n").replace('\n', "\r\n");
    if !s.ends_with("\r\n") {
        s.push_str("\r\n");
    }
    s
}

fn ascii_only(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_ascii() { c } else { '?' })
        .collect()
}

fn replace_once(hay: &[u8], old: &[u8], new: &[u8]) -> Vec<u8> {
    match hay.windows(old.len()).position(|w| w == old) {
        Some(p) => [&hay[..p], new, &hay[p + old.len()..]].concat(),
        None => hay.to_vec(),
    }
}

/// Header text: ASCII as is, otherwise RFC 2047 encoded words (or raw UTF-8
/// when `raw_utf8`).
fn enc_text(r: &mut Rng, text: &str, raw_utf8: bool) -> String {
    if text.is_ascii() || raw_utf8 {
        return text.to_string();
    }
    let mode = r.weighted(&[50, 30, 20]);
    if mode == 2 && fits_charset(text, "iso-8859-1") {
        return chunks(text, 20)
            .iter()
            .map(|c| encoded_word_q("iso-8859-1", &to_charset(c, "iso-8859-1")))
            .collect::<Vec<_>>()
            .join(" ");
    }
    chunks(text, if mode == 0 { 12 } else { 8 })
        .iter()
        .map(|c| {
            if mode == 0 {
                encoded_word_b("utf-8", c.as_bytes())
            } else {
                encoded_word_q("UTF-8", c.as_bytes())
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Split into pieces of at most `n` characters. Encoded words separated by
/// whitespace are joined without the whitespace when decoded (RFC 2047 6.2),
/// so splitting anywhere is safe.
fn chunks(text: &str, n: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars.chunks(n).map(|c| c.iter().collect()).collect()
}

fn fmt_addr(r: &mut Rng, p: &Person, raw_utf8: bool) -> String {
    if p.name.is_empty() {
        return p.address.clone();
    }
    if p.name.is_ascii() {
        if p.name.chars().any(|c| "()<>[]:;@\\,.\"".contains(c)) {
            format!(
                "\"{}\" <{}>",
                p.name.replace('\\', "\\\\").replace('"', "\\\""),
                p.address
            )
        } else {
            format!("{} <{}>", p.name, p.address)
        }
    } else {
        format!("{} <{}>", enc_text(r, &p.name, raw_utf8), p.address)
    }
}

fn fmt_addrs(r: &mut Rng, ps: &[Person], raw_utf8: bool) -> String {
    ps.iter()
        .map(|p| fmt_addr(r, p, raw_utf8))
        .collect::<Vec<_>>()
        .join(", ")
}

fn multipart(subtype: &str, boundary: &str, parts: Vec<Part>) -> Part {
    multipart_with(subtype, boundary, parts, "")
}

fn multipart_with(subtype: &str, boundary: &str, parts: Vec<Part>, extra: &str) -> Part {
    let mut body = b"This is a multi-part message in MIME format.\r\n".to_vec();
    for p in parts {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(p.head.as_bytes());
        body.extend_from_slice(b"\r\n");
        body.extend_from_slice(&p.body);
        // The CRLF before a boundary belongs to the boundary, so one is
        // always added: the part keeps its own line ending.
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Part {
        head: format!("Content-Type: multipart/{subtype}; boundary=\"{boundary}\"{extra}\r\n"),
        body,
    }
}

fn pct_encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn attachment_part(r: &mut Rng, a: &Attachment, inline: bool, f: &mut Vec<String>) -> Part {
    let disp = if inline { "inline" } else { "attachment" };
    let mut head = String::new();
    if a.filename.is_ascii() {
        if !inline && r.chance(0.05) {
            f.push("filename_only_in_content_type".into());
            head.push_str(&format!(
                "Content-Type: {}; name=\"{}\"\r\n",
                a.mime, a.filename
            ));
        } else {
            head.push_str(&format!(
                "Content-Type: {}; name=\"{}\"\r\n",
                a.mime, a.filename
            ));
            head.push_str(&format!(
                "Content-Disposition: {disp}; filename=\"{}\"\r\n",
                a.filename
            ));
        }
    } else {
        match r.weighted(&[60, 25, 15]) {
            0 => {
                f.push("filename_rfc2231".into());
                let enc = pct_encode(&a.filename);
                head.push_str(&format!("Content-Type: {}; name*=utf-8''{enc}\r\n", a.mime));
                if enc.len() > 40 {
                    let (p0, p1) = enc.split_at(enc.len() / 2);
                    // Do not split a %XX escape.
                    let cut = p0
                        .rfind('%')
                        .filter(|&k| k + 3 > p0.len())
                        .unwrap_or(p0.len());
                    let (p0, p1) = if cut < p0.len() {
                        (&enc[..cut], &enc[cut..])
                    } else {
                        (p0, p1)
                    };
                    f.push("filename_rfc2231_continuation".into());
                    head.push_str(&format!("Content-Disposition: {disp};\r\n filename*0*=utf-8''{p0};\r\n filename*1*={p1}\r\n"));
                } else {
                    head.push_str(&format!(
                        "Content-Disposition: {disp}; filename*=utf-8''{enc}\r\n"
                    ));
                }
            }
            1 => {
                f.push("filename_encoded_word".into());
                let ew = encoded_word_b("utf-8", a.filename.as_bytes());
                head.push_str(&format!("Content-Type: {}; name=\"{ew}\"\r\n", a.mime));
                head.push_str(&format!(
                    "Content-Disposition: {disp}; filename=\"{ew}\"\r\n"
                ));
            }
            _ => {
                f.push("filename_raw_utf8".into());
                head.push_str(&format!(
                    "Content-Type: {}; name=\"{}\"\r\n",
                    a.mime, a.filename
                ));
                head.push_str(&format!(
                    "Content-Disposition: {disp}; filename=\"{}\"\r\n",
                    a.filename
                ));
            }
        }
    }
    head.push_str("Content-Transfer-Encoding: base64\r\n");
    Part {
        head,
        body: base64_lines(&a.data).into_bytes(),
    }
}

#[cfg(test)]
mod tests;
