// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Maildir++ output in Dovecot's layout: the inbox at the root, other
//! folders as `.Parent.Child` directories, flags in file names, keywords as
//! letters listed in `dovecot-keywords`.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::{Fixture, Message};

/// What separates a Maildir file's name from its flags: a colon, except on
/// Windows, where a file name cannot contain one and mail programs use `;`.
pub const INFO_SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

#[derive(Debug, Clone, Copy, Default)]
pub struct MaildirOptions {
    /// Folder names on disk in UTF-8. Dovecot's default (false) is
    /// modified UTF-7, as in IMAP.
    pub utf8_names: bool,
}

/// IMAP modified UTF-7 (RFC 3501 section 5.1.3).
pub fn encode_mutf7(s: &str) -> String {
    let mut out = String::new();
    let mut pending: Vec<u16> = Vec::new();
    let flush = |out: &mut String, pending: &mut Vec<u16>| {
        if pending.is_empty() {
            return;
        }
        let bytes: Vec<u8> = pending.iter().flat_map(|u| u.to_be_bytes()).collect();
        let b64 = super::encode::base64(&bytes);
        out.push('&');
        out.push_str(&b64.trim_end_matches('=').replace('/', ","));
        out.push('-');
        pending.clear();
    };
    for c in s.chars() {
        if (' '..='~').contains(&c) {
            flush(&mut out, &mut pending);
            if c == '&' {
                out.push_str("&-");
            } else {
                out.push(c);
            }
        } else {
            let mut buf = [0u16; 2];
            pending.extend_from_slice(c.encode_utf16(&mut buf));
        }
    }
    flush(&mut out, &mut pending);
    out
}

fn folder_dir(root: &Path, folder: &str, opts: MaildirOptions) -> PathBuf {
    if folder == "INBOX" {
        return root.to_path_buf();
    }
    let name: Vec<String> = folder
        .split('/')
        .map(|s| {
            if opts.utf8_names {
                s.to_string()
            } else {
                encode_mutf7(s)
            }
        })
        .collect();
    root.join(format!(".{}", name.join(".")))
}

pub fn write_maildir(root: &Path, fx: &Fixture, opts: MaildirOptions) -> io::Result<()> {
    let mut by_folder: BTreeMap<&str, Vec<(usize, &Message)>> = BTreeMap::new();
    for (i, m) in fx.messages.iter().enumerate() {
        by_folder.entry(m.folder.as_str()).or_default().push((i, m));
    }
    by_folder.entry("INBOX").or_default();
    for (folder, msgs) in by_folder {
        let dir = folder_dir(root, folder, opts);
        for sub in ["cur", "new", "tmp"] {
            fs::create_dir_all(dir.join(sub))?;
        }
        if folder != "INBOX" {
            fs::write(dir.join("maildirfolder"), b"")?;
        }
        let mut keywords: Vec<String> = Vec::new();
        for (_, m) in &msgs {
            for k in &m.keywords {
                if !keywords.contains(k) {
                    keywords.push(k.clone());
                }
            }
        }
        if !keywords.is_empty() {
            let list: String = keywords
                .iter()
                .enumerate()
                .map(|(n, k)| format!("{n} {k}\n"))
                .collect();
            fs::write(dir.join("dovecot-keywords"), list)?;
        }
        for (i, m) in msgs {
            let base = format!("{}.M{i}P1.lalia-fixture,S={}", m.received, m.raw.len());
            let unflagged =
                !m.flags.seen && !m.flags.flagged && !m.flags.answered && m.keywords.is_empty();
            let path = if unflagged && i % 3 == 0 {
                dir.join("new").join(base)
            } else {
                let mut f: Vec<char> = Vec::new();
                if m.flags.draft {
                    f.push('D');
                }
                if m.flags.flagged {
                    f.push('F');
                }
                if m.flags.answered {
                    f.push('R');
                }
                if m.flags.seen {
                    f.push('S');
                }
                for k in &m.keywords {
                    let n = keywords.iter().position(|x| x == k).expect("listed");
                    f.push((b'a' + n as u8) as char);
                }
                f.sort_unstable();
                dir.join("cur").join(format!(
                    "{base}{INFO_SEPARATOR}2,{}",
                    f.into_iter().collect::<String>()
                ))
            };
            fs::write(path, &m.raw)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutf7() {
        assert_eq!(encode_mutf7("INBOX"), "INBOX");
        assert_eq!(encode_mutf7("Ærlig talt"), "&AMY-rlig talt");
        assert_eq!(encode_mutf7("A&B"), "A&-B");
        assert_eq!(encode_mutf7("日本語"), "&ZeVnLIqe-");
    }
}
