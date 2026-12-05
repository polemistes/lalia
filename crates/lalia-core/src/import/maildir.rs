// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Maildir reader. Finds every folder (a directory with `cur` and `new`)
//! below the root, in Maildir++ layout (`.Parent.Child`) or nested layout
//! (`Parent/Child`), with folder names in modified UTF-7 or UTF-8. Flags
//! come from file names (`:2,FRS`; also `;2,` and `!2,`, which mail programs
//! use where a colon cannot be in a file name, as on Windows), keywords from
//! Dovecot's letters and `dovecot-keywords`. Files are only read.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::mail::{Flags, mutf7};

#[derive(Debug, Clone)]
pub struct MaildirFolder {
    /// Folder path with `/` as separator; the root is `INBOX`.
    pub name: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct MaildirEntry {
    pub path: PathBuf,
    pub flags: Flags,
    pub keywords: Vec<String>,
    /// Marked for deletion (`T`): not imported.
    pub trashed: bool,
    pub received: Option<i64>,
}

pub fn is_maildir(dir: &Path) -> bool {
    dir.join("cur").is_dir() && dir.join("new").is_dir()
}

/// Every folder below `root`, sorted by name.
pub fn folders(root: &Path) -> io::Result<Vec<MaildirFolder>> {
    let mut out = Vec::new();
    walk(root, root, &mut out)?;
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<MaildirFolder>) -> io::Result<()> {
    if is_maildir(dir) {
        out.push(MaildirFolder {
            name: folder_name(root, dir),
            path: dir.to_path_buf(),
        });
    }
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name();
        if matches!(name.to_str(), Some("cur" | "new" | "tmp")) {
            continue;
        }
        // Follow only real directories, never symlinks, so a link cannot
        // lead the import outside the chosen tree.
        if e.file_type()?.is_dir() {
            walk(root, &e.path(), out)?;
        }
    }
    Ok(())
}

fn decode_segment(s: &str) -> String {
    if s.contains('&') {
        mutf7::decode(s).unwrap_or_else(|| s.to_string())
    } else {
        s.to_string()
    }
}

fn folder_name(root: &Path, dir: &Path) -> String {
    let rel = dir.strip_prefix(root).unwrap_or(dir);
    let mut parts: Vec<String> = Vec::new();
    for comp in rel.components() {
        let c = comp.as_os_str().to_string_lossy();
        if let Some(pp) = c.strip_prefix('.') {
            // Maildir++: ".Parent.Child"
            parts.extend(pp.split('.').filter(|s| !s.is_empty()).map(decode_segment));
        } else {
            parts.push(decode_segment(&c));
        }
    }
    if parts.is_empty() {
        "INBOX".to_string()
    } else {
        parts.join("/")
    }
}

/// Keyword names by letter, from `dovecot-keywords` ("0 $label1" means `a`).
fn keyword_table(dir: &Path) -> Vec<Option<String>> {
    let mut table = vec![None; 26];
    if let Ok(text) = fs::read_to_string(dir.join("dovecot-keywords")) {
        for line in text.lines() {
            if let Some((n, name)) = line.split_once(' ')
                && let Ok(n) = n.parse::<usize>()
                && n < 26
            {
                table[n] = Some(name.trim().to_string());
            }
        }
    }
    table
}

/// Messages in one folder: `new` first, then `cur`, each sorted by name.
pub fn entries(folder: &Path) -> io::Result<Vec<MaildirEntry>> {
    let keywords = keyword_table(folder);
    let mut out = Vec::new();
    for sub in ["new", "cur"] {
        let dir = folder.join(sub);
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        let mut files: Vec<_> = rd.collect::<Result<_, _>>()?;
        files.sort_by_key(|e| e.file_name());
        for f in files {
            if !f.file_type()?.is_file() {
                continue;
            }
            let name = f.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let mut e = MaildirEntry {
                path: f.path(),
                flags: Flags::default(),
                keywords: Vec::new(),
                trashed: false,
                received: f
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .or_else(|| name.split('.').next().and_then(|s| s.parse().ok())),
            };
            if sub == "cur" {
                for c in info(&name).chars() {
                    match c {
                        'S' => e.flags.seen = true,
                        'F' => e.flags.flagged = true,
                        'R' => e.flags.answered = true,
                        'D' => e.flags.draft = true,
                        'P' => e.keywords.push("$Forwarded".into()),
                        'T' => e.trashed = true,
                        'a'..='z' => {
                            if let Some(Some(k)) = keywords.get((c as u8 - b'a') as usize) {
                                e.keywords.push(k.clone());
                            }
                        }
                        _ => {}
                    }
                }
            }
            out.push(e);
        }
    }
    Ok(out)
}

/// The flag letters at the end of a Maildir file name: what follows the
/// last `:2,`, or `;2,` or `!2,` where a colon cannot be in a file name.
fn info(name: &str) -> &str {
    [":2,", ";2,", "!2,"]
        .iter()
        .filter_map(|sep| name.rfind(sep))
        .max()
        .map_or("", |at| &name[at + 3..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_separators() {
        assert_eq!(info("1.a.host:2,FS"), "FS");
        assert_eq!(info("1.a.host;2,RS"), "RS");
        assert_eq!(info("1.a.host!2,T"), "T");
        assert_eq!(info("1.a.host,S=12:2,"), "");
        assert_eq!(info("1.a.host"), "");
        assert_eq!(info("1.a!2,x.host:2,S"), "S");
    }

    #[test]
    fn names() {
        let root = Path::new("/m");
        assert_eq!(folder_name(root, Path::new("/m")), "INBOX");
        assert_eq!(
            folder_name(root, Path::new("/m/.Archive.2019")),
            "Archive/2019"
        );
        assert_eq!(
            folder_name(root, Path::new("/m/.&AMY-rlig talt")),
            "Ærlig talt"
        );
        assert_eq!(
            folder_name(root, Path::new("/m/Work/Projects")),
            "Work/Projects"
        );
    }

    #[test]
    fn flags_and_keywords() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path();
        for s in ["cur", "new", "tmp"] {
            fs::create_dir_all(f.join(s)).unwrap();
        }
        fs::write(f.join("dovecot-keywords"), "0 $label1\n1 work\n").unwrap();
        // A colon cannot be in a file name on Windows.
        let sep = if cfg!(windows) { ';' } else { ':' };
        fs::write(f.join(format!("cur/1.a.host{sep}2,FSab")), b"x").unwrap();
        fs::write(f.join("cur/2.b.host!2,T"), b"y").unwrap();
        fs::write(f.join("new/3.c.host"), b"z").unwrap();
        let e = entries(f).unwrap();
        assert_eq!(e.len(), 3);
        assert!(!e[0].flags.seen); // new/
        assert!(e[1].flags.seen && e[1].flags.flagged);
        assert_eq!(e[1].keywords, vec!["$label1", "work"]);
        assert!(e[2].trashed);
    }
}
