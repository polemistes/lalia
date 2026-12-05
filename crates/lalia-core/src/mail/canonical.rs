// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The canonical form of a message (PLAN.md section 4): CRLF line endings,
//! and the mbox-only status headers left out of the header block. The same
//! mail from mbox, Maildir or IMAP then has the same bytes and the same hash.

/// Headers that mbox writers add to carry mailbox state. They are not part
/// of the message as sent.
const MBOX_STATUS_HEADERS: &[&[u8]] = &[
    b"x-mozilla-status",
    b"x-mozilla-status2",
    b"x-mozilla-keys",
    b"status",
    b"x-status",
];

fn is_status_header(line: &[u8]) -> bool {
    let Some(colon) = line.iter().position(|&b| b == b':') else {
        return false;
    };
    let name = line[..colon].trim_ascii_end();
    MBOX_STATUS_HEADERS
        .iter()
        .any(|h| name.eq_ignore_ascii_case(h))
}

/// Canonical bytes of a message.
pub fn canonicalize(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 40);
    let mut in_headers = true;
    let mut skipping = false; // inside a removed header and its continuation lines
    let mut lines = raw.split(|&b| b == b'\n').peekable();
    while let Some(line) = lines.next() {
        let last = lines.peek().is_none();
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if last && line.is_empty() {
            break; // the input ended with a line break
        }
        if in_headers {
            if line.is_empty() {
                in_headers = false;
                skipping = false;
            } else if line[0] == b' ' || line[0] == b'\t' {
                if skipping {
                    continue;
                }
            } else {
                skipping = is_status_header(line);
                if skipping {
                    continue;
                }
            }
        }
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crlf_and_status_headers() {
        let raw = b"X-Mozilla-Status: 0001\nX-Mozilla-Keys: $label1   \n    \nFrom: a@example.org\nStatus: RO\nSubject: x\n\nStatus: in body stays\nline\n";
        let c = canonicalize(raw);
        assert_eq!(
            c,
            b"From: a@example.org\r\nSubject: x\r\n\r\nStatus: in body stays\r\nline\r\n"
        );
    }

    #[test]
    fn idempotent_and_keeps_crlf() {
        let raw = b"From: a@example.org\r\nSubject: x\r\n\r\nbody\r\n";
        assert_eq!(canonicalize(raw), raw);
        assert_eq!(canonicalize(&canonicalize(raw)), raw);
    }

    #[test]
    fn adds_final_line_break() {
        assert_eq!(
            canonicalize(b"Subject: x\n\nno newline"),
            b"Subject: x\r\n\r\nno newline\r\n"
        );
    }
}
