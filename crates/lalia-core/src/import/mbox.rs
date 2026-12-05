// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Streaming mbox reader.
//!
//! A message starts at a `From ` line that follows a blank line (or starts
//! the file) and looks like an mbox separator (it has a time and a year).
//! mboxrd escaping is undone (`>From ` loses one `>`). Thunderbird's
//! `X-Mozilla-Status` and `X-Mozilla-Keys`, and the `Status` and `X-Status`
//! headers of mutt and others, give read status, flags and tags. Messages
//! Thunderbird marked as expunged are reported so the caller can skip them.
//! The file is only read, one message at a time.

use std::io::{self, BufRead};

use crate::mail::Flags;

#[derive(Debug, Clone, Default)]
pub struct MboxMessage {
    /// Message bytes with mbox escaping undone. Not yet canonical.
    pub raw: Vec<u8>,
    pub flags: Flags,
    pub keywords: Vec<String>,
    /// Time from the `From ` line, if it could be read.
    pub received: Option<i64>,
    /// Thunderbird marked the message as deleted (not yet compacted away).
    pub expunged: bool,
    /// Thunderbird holds only part of the message (headers, or a cut body).
    pub partial: bool,
}

pub struct MboxReader<R> {
    input: R,
    line: Vec<u8>,
    /// The separator line that starts the next message, if already read.
    pending_from: Option<Vec<u8>>,
    done: bool,
    started: bool,
}

const MOZ_READ: u32 = 0x0001;
const MOZ_REPLIED: u32 = 0x0002;
const MOZ_MARKED: u32 = 0x0004;
const MOZ_EXPUNGED: u32 = 0x0008;
const MOZ_PARTIAL: u32 = 0x0400;
const MOZ_FORWARDED: u32 = 0x1000;

/// Does this line look like an mbox `From ` separator? It must have a
/// time (hh:mm) and a four-digit year, as in
/// `From - Sat Dec  5 10:40:38 2026` or `From user@example.org Mon Jan 1 00:00:00 2001`.
pub fn looks_like_separator(line: &[u8]) -> bool {
    let Some(rest) = line.strip_prefix(b"From ") else {
        return false;
    };
    let s = String::from_utf8_lossy(rest);
    let mut has_time = false;
    let mut has_year = false;
    for tok in s.split_whitespace() {
        let b = tok.as_bytes();
        if b.len() >= 5
            && b[2] == b':'
            && b[..2].iter().all(u8::is_ascii_digit)
            && b[3..5].iter().all(u8::is_ascii_digit)
        {
            has_time = true;
        }
        if b.len() == 4
            && b.iter().all(u8::is_ascii_digit)
            && (b"19" == &b[..2] || b"20" == &b[..2])
        {
            has_year = true;
        }
    }
    has_time && has_year
}

/// Parse the asctime date of a `From ` line into Unix time (UTC).
pub fn separator_time(line: &[u8]) -> Option<i64> {
    let s = String::from_utf8_lossy(line);
    let toks: Vec<&str> = s.split_whitespace().collect();
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let mi = toks
        .iter()
        .position(|t| MONTHS.contains(&t.to_ascii_lowercase().as_str()))?;
    let month = MONTHS
        .iter()
        .position(|m| *m == toks[mi].to_ascii_lowercase())? as u32
        + 1;
    let day: u32 = toks.get(mi + 1)?.parse().ok()?;
    let time = toks.get(mi + 2)?;
    let year: i64 = toks.get(mi + 3)?.parse().ok()?;
    let hms: Vec<i64> = time.split(':').map(|x| x.parse().unwrap_or(0)).collect();
    let days = crate::time::days_from_civil(year, month, day);
    Some(
        days * 86_400
            + hms.first()? * 3600
            + hms.get(1).copied().unwrap_or(0) * 60
            + hms.get(2).copied().unwrap_or(0),
    )
}

impl<R: BufRead> MboxReader<R> {
    pub fn new(input: R) -> Self {
        Self {
            input,
            line: Vec::new(),
            pending_from: None,
            done: false,
            started: false,
        }
    }

    fn read_line(&mut self) -> io::Result<bool> {
        self.line.clear();
        Ok(self.input.read_until(b'\n', &mut self.line)? > 0)
    }

    fn next_message(&mut self) -> io::Result<Option<MboxMessage>> {
        if self.done {
            return Ok(None);
        }
        // Find the first separator.
        if !self.started {
            self.started = true;
            let mut prev_blank = true;
            loop {
                if !self.read_line()? {
                    self.done = true;
                    return Ok(None);
                }
                let l = trim_eol(&self.line);
                if prev_blank && looks_like_separator(l) {
                    self.pending_from = Some(l.to_vec());
                    break;
                }
                prev_blank = l.is_empty();
            }
        }
        let Some(from_line) = self.pending_from.take() else {
            self.done = true;
            return Ok(None);
        };
        let mut msg = MboxMessage {
            received: separator_time(&from_line),
            ..MboxMessage::default()
        };
        let mut lines: Vec<Vec<u8>> = Vec::new();
        let mut prev_blank = false;
        loop {
            if !self.read_line()? {
                self.done = true;
                break;
            }
            let l = trim_eol(&self.line);
            if prev_blank && looks_like_separator(l) {
                self.pending_from = Some(l.to_vec());
                break;
            }
            prev_blank = l.is_empty();
            lines.push(l.to_vec());
        }
        // The blank line before the next separator belongs to the mbox.
        if lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        let mut in_headers = true;
        let mut moz_status: Option<u32> = None;
        let mut status_hdr: Option<String> = None;
        let mut xstatus_hdr: Option<String> = None;
        for l in &lines {
            if in_headers {
                if l.is_empty() {
                    in_headers = false;
                } else if let Some(v) = header_value(l, b"x-mozilla-status") {
                    moz_status = u32::from_str_radix(v.trim(), 16).ok();
                } else if let Some(v) = header_value(l, b"x-mozilla-keys") {
                    msg.keywords = v.split_whitespace().map(str::to_string).collect();
                } else if let Some(v) = header_value(l, b"status") {
                    status_hdr = Some(v);
                } else if let Some(v) = header_value(l, b"x-status") {
                    xstatus_hdr = Some(v);
                }
            }
            let gt = l.iter().take_while(|&&b| b == b'>').count();
            let body = if gt > 0 && l[gt..].starts_with(b"From ") {
                &l[1..]
            } else {
                &l[..]
            };
            msg.raw.extend_from_slice(body);
            msg.raw.push(b'\n');
        }
        if let Some(s) = moz_status {
            msg.flags.seen = s & MOZ_READ != 0;
            msg.flags.answered = s & MOZ_REPLIED != 0;
            msg.flags.flagged = s & MOZ_MARKED != 0;
            msg.expunged = s & MOZ_EXPUNGED != 0;
            msg.partial = s & MOZ_PARTIAL != 0;
            if s & MOZ_FORWARDED != 0 && !msg.keywords.iter().any(|k| k == "$Forwarded") {
                msg.keywords.push("$Forwarded".into());
            }
        } else {
            if let Some(s) = status_hdr {
                msg.flags.seen = s.contains('R');
            }
            if let Some(x) = xstatus_hdr {
                msg.flags.answered = x.contains('A');
                msg.flags.flagged = x.contains('F');
                msg.flags.draft = x.contains('T');
                msg.expunged = x.contains('D');
            }
        }
        Ok(Some(msg))
    }
}

impl<R: BufRead> Iterator for MboxReader<R> {
    type Item = io::Result<MboxMessage>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.next_message() {
            Ok(Some(m)) => Some(Ok(m)),
            Ok(None) => None,
            Err(e) => {
                self.done = true;
                Some(Err(e))
            }
        }
    }
}

fn trim_eol(l: &[u8]) -> &[u8] {
    let l = l.strip_suffix(b"\n").unwrap_or(l);
    l.strip_suffix(b"\r").unwrap_or(l)
}

/// The value of header `name` (lowercase) if `line` is that header.
fn header_value(line: &[u8], name: &[u8]) -> Option<String> {
    let colon = line.iter().position(|&b| b == b':')?;
    if line[..colon].trim_ascii_end().eq_ignore_ascii_case(name) {
        Some(String::from_utf8_lossy(&line[colon + 1..]).into_owned())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(data: &[u8]) -> Vec<MboxMessage> {
        MboxReader::new(data)
            .collect::<io::Result<Vec<_>>>()
            .unwrap()
    }

    #[test]
    fn separators() {
        assert!(looks_like_separator(b"From - Sat Dec  5 10:40:38 2026"));
        assert!(looks_like_separator(
            b"From MAILER-DAEMON Fri Jul  8 12:08:34 2011"
        ));
        assert!(!looks_like_separator(b"From the archive, as promised:"));
        assert!(!looks_like_separator(b"From: a@example.org"));
        assert_eq!(
            separator_time(b"From - Sat Dec  5 10:40:38 2026"),
            Some(1_796_467_238)
        );
    }

    #[test]
    fn reads_messages_flags_and_escapes() {
        let data = b"From - Sat Dec  5 10:40:38 2026\nX-Mozilla-Status: 0005\nX-Mozilla-Keys: $label1 work                \nSubject: one\n\nbody\n>From escaped\n>>From double\nFrom the body, unescaped but no separator\n\nFrom - Sat Dec  5 10:40:39 2026\nX-Mozilla-Status: 0009\nSubject: gone\n\nx\n\nFrom x@example.org Sun Dec  6 00:00:00 2026\nStatus: RO\nX-Status: AF\nSubject: three\n\nlast";
        let m = read_all(data);
        assert_eq!(m.len(), 3);
        assert!(m[0].flags.seen && m[0].flags.flagged && !m[0].flags.answered);
        assert_eq!(m[0].keywords, vec!["$label1", "work"]);
        assert_eq!(
            String::from_utf8_lossy(&m[0].raw),
            "X-Mozilla-Status: 0005\nX-Mozilla-Keys: $label1 work                \nSubject: one\n\nbody\nFrom escaped\n>From double\nFrom the body, unescaped but no separator\n"
        );
        assert!(m[1].expunged);
        assert!(m[2].flags.seen && m[2].flags.answered && m[2].flags.flagged);
        assert!(m[2].raw.ends_with(b"last\n"));
        assert_eq!(m[2].received, Some(1_796_515_200));
    }

    #[test]
    fn crlf_and_leading_garbage() {
        let data =
            b"garbage line\r\n\r\nFrom - Sat Dec  5 10:40:38 2026\r\nSubject: a\r\n\r\nb\r\n\r\n";
        let m = read_all(data);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].raw, b"Subject: a\n\nb\n");
    }

    #[test]
    fn empty_input() {
        assert!(read_all(b"").is_empty());
        assert!(read_all(b"\n\n").is_empty());
    }
}
