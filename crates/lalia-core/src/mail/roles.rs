// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! What a mail folder is for, told from its name.

/// The role names a query can ask for.
pub const ROLES: &[&str] = &["inbox", "sent", "drafts", "trash", "junk", "archive"];

/// The role of a folder with one of the usual names. `name` is the last
/// part of the folder's path.
pub fn role_by_name(name: &str) -> Option<&'static str> {
    Some(match name.trim().to_lowercase().as_str() {
        "inbox" => "inbox",
        "sent" | "sent items" | "sent messages" | "sent mail" => "sent",
        "drafts" => "drafts",
        "trash" | "deleted items" | "deleted messages" => "trash",
        "junk" | "junk e-mail" | "junk email" | "spam" => "junk",
        "archive" | "archives" => "archive",
        _ => return None,
    })
}

/// The role of a folder that mail was imported from. Import writes folder
/// paths with `/` between the parts.
pub fn role_of_import(folder: &str) -> Option<&'static str> {
    let name = folder.rsplit('/').next().unwrap_or(folder);
    role_by_name(name.strip_suffix(".mbox").unwrap_or(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_from_names() {
        assert_eq!(role_of_import("INBOX"), Some("inbox"));
        assert_eq!(role_of_import("Local/Spam"), Some("junk"));
        assert_eq!(role_of_import("Sent Items"), Some("sent"));
        assert_eq!(role_of_import("Drafts.mbox"), Some("drafts"));
        assert_eq!(role_of_import("Sent/2019"), None);
        assert_eq!(role_of_import("Lists/rust"), None);
        assert_eq!(role_of_import(""), None);
    }
}
