// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! mbox output: one file, or a Thunderbird-style folder tree.
//!
//! Messages are written as mboxrd (lines matching `^>*From ` get one more
//! `>`), with Thunderbird's `X-Mozilla-Status`, `X-Mozilla-Status2` and
//! `X-Mozilla-Keys` headers carrying read status, flags and tags.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use super::encode::mbox_date;
use super::{Fixture, Message};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    Crlf,
}

#[derive(Debug, Clone, Copy)]
pub struct MboxOptions {
    pub line_ending: LineEnding,
    /// Write Thunderbird status headers. Without them, read status and tags
    /// are lost, as in a plain mbox export.
    pub thunderbird_headers: bool,
}

impl Default for MboxOptions {
    fn default() -> Self {
        Self {
            line_ending: LineEnding::Lf,
            thunderbird_headers: true,
        }
    }
}

const MOZ_READ: u16 = 0x0001;
const MOZ_REPLIED: u16 = 0x0002;
const MOZ_MARKED: u16 = 0x0004;
const MOZ_EXPUNGED: u16 = 0x0008;

/// Write `messages` as one mbox, with `expunged` spread among them.
pub fn write_mbox<W: Write>(
    w: W,
    messages: &[&Message],
    expunged: &[&Message],
    opts: MboxOptions,
) -> io::Result<()> {
    let mut w = BufWriter::new(w);
    let n = messages.len();
    let e = expunged.len();
    let mut next_x = 0;
    for (k, m) in messages.iter().enumerate() {
        while next_x < e && (next_x + 1) * n / (e + 1) <= k {
            write_one(&mut w, expunged[next_x], true, opts)?;
            next_x += 1;
        }
        write_one(&mut w, m, false, opts)?;
    }
    for x in &expunged[next_x..] {
        write_one(&mut w, x, true, opts)?;
    }
    w.flush()
}

fn write_one<W: Write>(
    w: &mut W,
    m: &Message,
    expunged: bool,
    opts: MboxOptions,
) -> io::Result<()> {
    let nl: &[u8] = match opts.line_ending {
        LineEnding::Lf => b"\n",
        LineEnding::Crlf => b"\r\n",
    };
    w.write_all(format!("From - {}", mbox_date(m.received)).as_bytes())?;
    w.write_all(nl)?;
    if opts.thunderbird_headers {
        let mut status = 0u16;
        if m.flags.seen {
            status |= MOZ_READ;
        }
        if m.flags.answered {
            status |= MOZ_REPLIED;
        }
        if m.flags.flagged {
            status |= MOZ_MARKED;
        }
        if expunged {
            status |= MOZ_EXPUNGED;
        }
        w.write_all(format!("X-Mozilla-Status: {status:04X}").as_bytes())?;
        w.write_all(nl)?;
        w.write_all(b"X-Mozilla-Status2: 00000000")?;
        w.write_all(nl)?;
        let keys = m.keywords.join(" ");
        w.write_all(format!("X-Mozilla-Keys: {keys:<80}").as_bytes())?;
        w.write_all(nl)?;
    }
    let raw = m.raw.strip_suffix(b"\r\n").unwrap_or(&m.raw);
    for line in raw.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let gt = line.iter().take_while(|&&b| b == b'>').count();
        if line[gt..].starts_with(b"From ") {
            w.write_all(b">")?;
        }
        w.write_all(line)?;
        w.write_all(nl)?;
    }
    // Blank line between messages.
    w.write_all(nl)
}

/// Thunderbird file path of a folder: `Archive/2019` is `Archive.sbd/2019`,
/// and `INBOX` is `Inbox`.
pub fn thunderbird_path(folder: &str) -> String {
    if folder == "INBOX" {
        return "Inbox".into();
    }
    let parts: Vec<&str> = folder.split('/').collect();
    let mut p = String::new();
    for (k, part) in parts.iter().enumerate() {
        if k > 0 {
            p.push('/');
        }
        p.push_str(part);
        if k + 1 < parts.len() {
            p.push_str(".sbd");
        }
    }
    p
}

/// Write a fixture as a Thunderbird "Local Folders" tree under `dir`.
/// Expunged messages go into the Inbox.
pub fn write_thunderbird_tree(dir: &Path, fx: &Fixture, opts: MboxOptions) -> io::Result<()> {
    let mut by_folder: BTreeMap<&str, Vec<&Message>> = BTreeMap::new();
    for m in &fx.messages {
        by_folder.entry(m.folder.as_str()).or_default().push(m);
    }
    by_folder.entry("INBOX").or_default();
    for (folder, msgs) in by_folder {
        let rel = thunderbird_path(folder);
        let path = dir.join(&rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // Thunderbird keeps an mbox file for every parent folder, often empty.
        let mut acc = dir.to_path_buf();
        let segs: Vec<&str> = folder.split('/').collect();
        for seg in &segs[..segs.len() - 1] {
            let f = acc.join(seg);
            if !f.exists() {
                fs::File::create(&f)?;
            }
            acc = acc.join(format!("{seg}.sbd"));
        }
        let expunged: Vec<&Message> = if folder == "INBOX" {
            fx.expunged.iter().collect()
        } else {
            Vec::new()
        };
        write_mbox(fs::File::create(&path)?, &msgs, &expunged, opts)?;
    }
    Ok(())
}
