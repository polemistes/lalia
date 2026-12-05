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
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            trash_retention_days: 30,
        }
    }
}

impl Core {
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
        Ok(s)
    }

    pub fn save_settings(&self, s: &Settings) -> Result<()> {
        if s.trash_retention_days > 3650 {
            return Err(Error::invalid("trash retention is at most 3650 days"));
        }
        let conn = self.db().conn();
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('trash_retention_days', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [serde_json::to_string(&s.trash_retention_days).expect("number encodes")],
        )?;
        Ok(())
    }
}
