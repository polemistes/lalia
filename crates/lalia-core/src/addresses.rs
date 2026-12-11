// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The collected address book: every address in mail, except the user's
//! own.
//!
//! It is made by [`Core::harvest_addresses`], which counts the addresses
//! again after each import, check for mail and sending. The user can hide
//! addresses, one by one or everything a filter finds, and show them again.
//! Hiding changes nothing but this list and the suggestions for contacts.

use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::contacts::normalize_address;
use crate::{Core, Result};

/// An address in the collected book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CollectedAddress {
    pub address: String,
    /// The name it was last seen with; may be empty.
    pub name: String,
    /// Mail with the address among its senders or recipients.
    pub seen: u64,
    /// Mail from the address.
    pub seen_from: u64,
    /// Mail the user sent to the address.
    pub seen_to: u64,
    /// The date of the newest mail with the address.
    pub last_seen: Option<i64>,
    pub hidden: bool,
    /// The contact in the personal book that has the address.
    pub contact_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AddressList {
    /// All addresses the filter finds, not only those of this page.
    pub total: u64,
    pub addresses: Vec<CollectedAddress>,
}

/// Order of the address books.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PeopleSort {
    /// By name, or by address where there is no name.
    #[default]
    Name,
    /// The newest mail first.
    Recent,
}

/// Which collected addresses to list, hide or show again. The conditions
/// set are joined with AND.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default, deny_unknown_fields)]
pub struct AddressFilter {
    /// Contained in the name or the address, ignoring case.
    pub text: String,
    /// Addresses at this domain or below it.
    #[cfg_attr(feature = "ts", ts(optional))]
    pub domain: Option<String>,
    /// Automatic senders only (no-reply and the like).
    pub automatic: bool,
    /// Only addresses the user never wrote to.
    pub never_written: bool,
    /// Only addresses seen in fewer mails than this.
    #[cfg_attr(feature = "ts", ts(optional))]
    pub seen_fewer: Option<u64>,
    /// Only addresses in no mail since this time.
    #[cfg_attr(feature = "ts", ts(optional))]
    pub not_seen_since: Option<i64>,
    /// The hidden addresses instead of the others.
    pub hidden: bool,
}

/// Local parts of automatic senders.
const AUTOMATIC: &[&str] = &[
    "noreply",
    "no-reply",
    "no_reply",
    "donotreply",
    "do-not-reply",
    "mailer-daemon",
    "postmaster",
    "bounce",
    "bounces",
    "notifications",
    "notification",
    "notify",
    "newsletter",
    "info-noreply",
];

/// Whether an address is one programs send from. Also the SQL function
/// `is_automatic`.
pub(crate) fn is_automatic(address: &str) -> bool {
    let local = address.split('@').next().unwrap_or("");
    AUTOMATIC.iter().any(|a| {
        local == *a || local.starts_with(&format!("{a}+")) || local.starts_with(&format!("{a}-"))
    }) || local.starts_with("bounce")
}

impl AddressFilter {
    /// The condition on `harvested_addresses h`, with its parameters.
    fn sql(&self, conn: &Connection) -> Result<(String, Vec<Value>)> {
        let own = crate::settings::own_addresses(conn)?;
        let mut parts = vec![
            "h.address NOT IN (SELECT value FROM json_each(?))".to_string(),
            format!("h.dismissed = {}", u8::from(self.hidden)),
        ];
        let mut params: Vec<Value> =
            vec![serde_json::to_string(&own).expect("list encodes").into()];
        let text = self.text.trim().to_lowercase();
        if !text.is_empty() {
            parts.push("(instr(h.address, ?) > 0 OR instr(ulower(h.name), ?) > 0)".into());
            params.extend([text.clone().into(), text.into()]);
        }
        let domain = self.domain.as_deref().unwrap_or("").trim().to_lowercase();
        let domain = domain.trim_start_matches(['@', '.']);
        if !domain.is_empty() {
            parts.push(
                "('.' || substr(h.address, instr(h.address, '@') + 1)) LIKE ? ESCAPE '\\'".into(),
            );
            params.push(format!("%.{}", crate::query::like_escape(domain)).into());
        }
        if self.automatic {
            parts.push("is_automatic(h.address)".into());
        }
        if self.never_written {
            parts.push("h.seen_to = 0".into());
        }
        if let Some(n) = self.seen_fewer {
            parts.push("h.seen < ?".into());
            params.push(i64::try_from(n).unwrap_or(i64::MAX).into());
        }
        if let Some(t) = self.not_seen_since {
            parts.push("coalesce(h.last_seen, 0) < ?".into());
            params.push(t.into());
        }
        Ok((parts.join(" AND "), params))
    }
}

impl Core {
    /// One page of the collected address book.
    pub fn list_addresses(
        &self,
        filter: &AddressFilter,
        sort: PeopleSort,
        offset: u64,
        limit: u64,
    ) -> Result<AddressList> {
        let conn = self.db().conn();
        let (condition, mut params) = filter.sql(&conn)?;
        let total: i64 = conn.query_row(
            &format!("SELECT count(*) FROM harvested_addresses h WHERE {condition}"),
            params_from_iter(&params),
            |r| r.get(0),
        )?;
        let order = match sort {
            PeopleSort::Name => {
                "ulower(CASE WHEN h.name = '' THEN h.address ELSE h.name END), h.address"
            }
            PeopleSort::Recent => "h.last_seen DESC, h.address",
        };
        params.push(i64::try_from(limit).unwrap_or(i64::MAX).into());
        params.push(i64::try_from(offset).unwrap_or(i64::MAX).into());
        let addresses = conn
            .prepare(&format!(
                "SELECT h.address, h.name, h.seen, h.seen_from, h.seen_to, h.last_seen, h.dismissed,
                        (SELECT c.contact_id FROM contact_addresses c WHERE c.address = h.address ORDER BY c.contact_id LIMIT 1)
                 FROM harvested_addresses h WHERE {condition} ORDER BY {order} LIMIT ? OFFSET ?"
            ))?
            .query_map(params_from_iter(&params), |r| {
                Ok(CollectedAddress {
                    address: r.get(0)?,
                    name: r.get(1)?,
                    seen: r.get::<_, i64>(2)? as u64,
                    seen_from: r.get::<_, i64>(3)? as u64,
                    seen_to: r.get::<_, i64>(4)? as u64,
                    last_seen: r.get(5)?,
                    hidden: r.get(6)?,
                    contact_id: r.get(7)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(AddressList {
            total: total as u64,
            addresses,
        })
    }

    /// Hide every address the filter finds (`hidden` in it is not used).
    /// Returns how many that is; a dry run only counts.
    pub fn hide_addresses(&self, filter: &AddressFilter, dry_run: bool) -> Result<u64> {
        self.set_hidden(filter, true, dry_run)
    }

    /// Show every hidden address the filter finds again. As
    /// [`Core::hide_addresses`].
    pub fn unhide_addresses(&self, filter: &AddressFilter, dry_run: bool) -> Result<u64> {
        self.set_hidden(filter, false, dry_run)
    }

    fn set_hidden(&self, filter: &AddressFilter, hide: bool, dry_run: bool) -> Result<u64> {
        let filter = AddressFilter {
            hidden: !hide,
            ..filter.clone()
        };
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let (condition, params) = filter.sql(&tx)?;
        let n = tx.execute(
            &format!(
                "UPDATE harvested_addresses AS h SET dismissed = {} WHERE {condition}",
                u8::from(hide)
            ),
            params_from_iter(&params),
        )?;
        if !dry_run {
            tx.commit()?;
        }
        Ok(n as u64)
    }

    /// Hide one address: it is not listed or suggested any more.
    pub fn hide_address(&self, address: &str) -> Result<()> {
        let a = normalize_address(address)?;
        self.db().conn().execute(
            "INSERT INTO harvested_addresses (address, dismissed) VALUES (?1, 1)
             ON CONFLICT (address) DO UPDATE SET dismissed = 1",
            [a],
        )?;
        Ok(())
    }

    /// Show a hidden address again.
    pub fn unhide_address(&self, address: &str) -> Result<()> {
        let a = normalize_address(address)?;
        let conn = self.db().conn();
        // Hidden before it was in any mail: then there is nothing to show.
        conn.execute(
            "DELETE FROM harvested_addresses WHERE address = ?1 AND seen = 0",
            [&a],
        )?;
        conn.execute(
            "UPDATE harvested_addresses SET dismissed = 0 WHERE address = ?1",
            [&a],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_senders() {
        for a in [
            "noreply@example.org",
            "no-reply@example.org",
            "bounces+123@example.org",
            "mailer-daemon@example.org",
            "notifications@example.org",
        ] {
            assert!(is_automatic(a), "{a}");
        }
        for a in ["anna@example.org", "noreen@example.org", "info@example.org"] {
            assert!(!is_automatic(a), "{a}");
        }
    }
}
