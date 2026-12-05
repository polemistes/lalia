// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Program settings, stored one JSON value per key.

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use crate::{Core, Error, Result};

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
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            trash_retention_days: 30,
            own_addresses: Vec::new(),
        }
    }
}

impl Core {
    /// The user's own addresses: those of their accounts and those in the
    /// settings, lower-case.
    pub fn own_addresses(&self) -> Result<Vec<String>> {
        let mut out = self.settings()?.own_addresses;
        let conn = self.db().conn();
        let mut st = conn.prepare("SELECT lower(email) FROM accounts WHERE email != ''")?;
        for a in st.query_map([], |r| r.get::<_, String>(0))? {
            let a = a?;
            if !out.contains(&a) {
                out.push(a);
            }
        }
        Ok(out)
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
        Ok(s)
    }

    pub fn save_settings(&self, s: &Settings) -> Result<()> {
        if s.trash_retention_days > 3650 {
            return Err(Error::invalid("trash retention is at most 3650 days"));
        }
        let mut own: Vec<String> = Vec::new();
        for a in &s.own_addresses {
            let a = a.trim().to_lowercase();
            if !a.contains('@')
                || a.starts_with('@')
                || a.ends_with('@')
                || a.contains(char::is_whitespace)
            {
                return Err(Error::invalid(format!("not an address: '{a}'")));
            }
            if !own.contains(&a) {
                own.push(a);
            }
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
        Ok(())
    }
}
