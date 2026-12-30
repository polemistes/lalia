// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Program settings, stored one JSON value per key.

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::{Core, Error, Result};

/// How the app looks. What a skin is made of is in the UI
/// (`app/src/skins.css`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum Skin {
    /// Light or dark, as the system is.
    #[default]
    Standard,
    /// Amber on black, like the computer screens of old films.
    Amber,
}

impl Skin {
    /// Whether HTML mail opens in the skin's style when nothing else is
    /// chosen.
    pub fn restyles(self) -> bool {
        self != Skin::Standard
    }

    /// The colour a window has before the page is there; `None` leaves it
    /// to the system. The same as `--bg` of the skin.
    pub fn background(self) -> Option<(u8, u8, u8)> {
        match self {
            Skin::Standard => None,
            Skin::Amber => Some((0x0a, 0x07, 0x05)),
        }
    }
}

/// How HTML mail opens. The reader can show each message the other way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum HtmlMail {
    /// As the skin does it.
    #[default]
    Skin,
    /// In the skin's style.
    Restyled,
    /// With the sender's own colours and fonts.
    AsSent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Settings {
    /// Days a message stays in the trash before emptying the trash removes
    /// it for good.
    pub trash_retention_days: u32,
    /// The user's own addresses, besides those of their accounts: used to
    /// tell mail they sent from mail they received.
    #[serde(default)]
    pub own_addresses: Vec<String>,
    /// Senders whose mail may load remote pictures.
    #[serde(default)]
    pub remote_content_senders: Vec<String>,
    #[serde(default)]
    pub skin: Skin,
    #[serde(default)]
    pub html_mail: HtmlMail,
    /// Scanlines and glow, in the skins that have them.
    #[serde(default)]
    pub screen_effects: bool,
    /// Settings owned by the UI (pane sizes, the current view, ...).
    #[serde(default = "empty_object")]
    #[cfg_attr(feature = "ts", ts(type = "Record<string, unknown>"))]
    pub ui: serde_json::Value,
}

fn empty_object() -> serde_json::Value {
    serde_json::Value::Object(Default::default())
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            trash_retention_days: 30,
            own_addresses: Vec::new(),
            remote_content_senders: Vec::new(),
            skin: Skin::default(),
            html_mail: HtmlMail::default(),
            screen_effects: false,
            ui: empty_object(),
        }
    }
}

impl Settings {
    /// Whether HTML mail opens in the skin's style.
    pub fn restyles(&self) -> bool {
        match self.html_mail {
            HtmlMail::Skin => self.skin.restyles(),
            HtmlMail::Restyled => true,
            HtmlMail::AsSent => false,
        }
    }
}

/// Addresses checked, trimmed, lower-cased and without repeats.
fn address_list(list: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for a in list {
        let a = a.trim().to_lowercase();
        if !a.contains('@')
            || a.starts_with('@')
            || a.ends_with('@')
            || a.contains(char::is_whitespace)
        {
            return Err(Error::invalid(format!("not an address: '{a}'")));
        }
        if !out.contains(&a) {
            out.push(a);
        }
    }
    Ok(out)
}

/// See [`Core::own_addresses`], for code that holds the connection.
pub(crate) fn own_addresses(conn: &Connection) -> Result<Vec<String>> {
    let saved: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'own_addresses'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let mut out: Vec<String> = saved
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default();
    let mut st = conn.prepare_cached("SELECT ulower(email) FROM accounts WHERE email != ''")?;
    for a in st.query_map([], |r| r.get::<_, String>(0))? {
        let a = a?;
        if !out.contains(&a) {
            out.push(a);
        }
    }
    Ok(out)
}

impl Core {
    /// The user's own addresses: those of their accounts and those in the
    /// settings, lower-case.
    pub fn own_addresses(&self) -> Result<Vec<String>> {
        own_addresses(&self.db().conn())
    }

    pub fn settings(&self) -> Result<Settings> {
        let conn = self.db().conn();
        let mut s = Settings::default();
        let get = |key: &str| -> Result<Option<serde_json::Value>> {
            let v: Option<String> = conn
                .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                    r.get(0)
                })
                .optional()?;
            Ok(v.and_then(|v| serde_json::from_str(&v).ok()))
        };
        if let Some(v) = get("trash_retention_days")?.and_then(|v| v.as_u64()) {
            s.trash_retention_days = v.min(u32::MAX as u64) as u32;
        }
        if let Some(v) = get("own_addresses")?.and_then(|v| serde_json::from_value(v).ok()) {
            s.own_addresses = v;
        }
        if let Some(v) = get("remote_content_senders")?.and_then(|v| serde_json::from_value(v).ok())
        {
            s.remote_content_senders = v;
        }
        // What this version does not know, such as the skin of a later one,
        // is as if nothing were chosen.
        if let Some(v) = get("skin")?.and_then(|v| serde_json::from_value(v).ok()) {
            s.skin = v;
        }
        if let Some(v) = get("html_mail")?.and_then(|v| serde_json::from_value(v).ok()) {
            s.html_mail = v;
        }
        if let Some(v) = get("screen_effects")?.and_then(|v| v.as_bool()) {
            s.screen_effects = v;
        }
        if let Some(v) = get("ui")?.filter(|v| v.is_object()) {
            s.ui = v;
        }
        Ok(s)
    }

    pub fn save_settings(&self, s: &Settings) -> Result<()> {
        if s.trash_retention_days > 3650 {
            return Err(Error::invalid("trash retention is at most 3650 days"));
        }
        let own = address_list(&s.own_addresses)?;
        let senders = address_list(&s.remote_content_senders)?;
        if !s.ui.is_object() {
            return Err(Error::invalid("UI settings must be an object"));
        }
        let conn = self.db().conn();
        let put = |key: &str, value: String| -> Result<()> {
            conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [key, &value],
            )?;
            Ok(())
        };
        put(
            "trash_retention_days",
            serde_json::to_string(&s.trash_retention_days).expect("number encodes"),
        )?;
        put(
            "own_addresses",
            serde_json::to_string(&own).expect("list encodes"),
        )?;
        put(
            "remote_content_senders",
            serde_json::to_string(&senders).expect("list encodes"),
        )?;
        put(
            "skin",
            serde_json::to_string(&s.skin).expect("name encodes"),
        )?;
        put(
            "html_mail",
            serde_json::to_string(&s.html_mail).expect("name encodes"),
        )?;
        put("screen_effects", s.screen_effects.to_string())?;
        put("ui", s.ui.to_string())?;
        Ok(())
    }
}
