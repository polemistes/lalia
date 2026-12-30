// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The scope, called "Show only" in the UI: where mail is, whose it is, who
//! it is from or to, and its tags. It narrows whatever is shown: a view, a
//! box, a search. The UI sends what is ticked; what that means is decided
//! here.

use rusqlite::types::Value;
use serde::{Deserialize, Serialize};

use crate::Result;
use crate::query::Sql;

/// In `accounts`: mail that belongs to no account (imported).
pub const NO_ACCOUNT: &str = "none";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ScopeLocation {
    #[default]
    Anywhere,
    ServerOnly,
    DeviceOnly,
    Both,
}

/// What to show. Empty lists narrow nothing. The parts are joined with
/// AND, the entries of a list with OR.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default, deny_unknown_fields)]
pub struct Scope {
    pub location: ScopeLocation,
    /// Account ids, and `none` for mail that belongs to no account.
    pub accounts: Vec<String>,
    /// Addresses and ids of contacts and of contact groups: mail from or to
    /// any of them. An entry with an `@` is an address.
    pub people: Vec<String>,
    /// Tag ids: mail with any of them.
    pub tags: Vec<String>,
}

impl Scope {
    /// Whether this narrows nothing.
    pub fn is_everything(&self) -> bool {
        *self == Scope::default()
    }

    /// The condition on `messages m`, with its parameters in order.
    pub(crate) fn sql(&self) -> Sql {
        let mut parts: Vec<String> = Vec::new();
        let mut params: Vec<Value> = Vec::new();
        let list = |v: &[String]| -> Value {
            Value::from(serde_json::to_string(v).expect("strings encode"))
        };
        let server = "EXISTS (SELECT 1 FROM locations sl WHERE sl.message_id = m.id)";
        match self.location {
            ScopeLocation::Anywhere => {}
            ScopeLocation::ServerOnly => parts.push(format!("(m.kept = 0 AND {server})")),
            ScopeLocation::DeviceOnly => parts.push(format!("(m.kept = 1 AND NOT {server})")),
            ScopeLocation::Both => parts.push(format!("(m.kept = 1 AND {server})")),
        }
        if !self.accounts.is_empty() {
            let (none, ids): (Vec<String>, Vec<String>) =
                self.accounts.iter().cloned().partition(|a| a == NO_ACCOUNT);
            let mut any = Vec::new();
            if !ids.is_empty() {
                any.push(
                    "EXISTS (SELECT 1 FROM message_accounts sa WHERE sa.message_id = m.id
                             AND sa.account_id IN (SELECT value FROM json_each(?)))",
                );
                params.push(list(&ids));
            }
            if !none.is_empty() {
                any.push(
                    "NOT EXISTS (SELECT 1 FROM message_accounts sa WHERE sa.message_id = m.id)",
                );
            }
            parts.push(format!("({})", any.join(" OR ")));
        }
        if !self.people.is_empty() {
            let (addresses, contacts): (Vec<String>, Vec<String>) =
                self.people.iter().cloned().partition(|p| p.contains('@'));
            let addresses: Vec<String> =
                addresses.iter().map(|a| a.trim().to_lowercase()).collect();
            parts.push(
                "m.id IN (SELECT sp.message_id FROM message_addresses sp
                          WHERE sp.address IN (SELECT value FROM json_each(?)
                                               UNION SELECT address FROM contact_addresses
                                                     WHERE contact_id IN (SELECT value FROM json_each(?)
                                                                          UNION SELECT contact_id FROM contact_group_members
                                                                                WHERE group_id IN (SELECT value FROM json_each(?))))
                            AND sp.kind IN ('from', 'to', 'cc', 'bcc'))"
                    .into(),
            );
            params.push(list(&addresses));
            params.push(list(&contacts));
            params.push(list(&contacts));
        }
        if !self.tags.is_empty() {
            parts.push(
                "m.id IN (SELECT st.message_id FROM message_tags st
                          WHERE st.tag_id IN (SELECT value FROM json_each(?)))"
                    .into(),
            );
            params.push(list(&self.tags));
        }
        Sql {
            condition: if parts.is_empty() {
                "1".into()
            } else {
                parts.join(" AND ")
            },
            params,
        }
    }

    /// Narrow a compiled query to this scope.
    pub(crate) fn narrow(&self, mut sql: Sql) -> Sql {
        if self.is_everything() {
            return sql;
        }
        let own = self.sql();
        sql.condition = format!("({}) AND {}", sql.condition, own.condition);
        sql.params.extend(own.params);
        sql
    }
}

impl crate::Core {
    /// A scope from what a person types: accounts by name, address or id
    /// (or `none`), contacts by id, contact
    /// groups and tags by name or id.
    pub fn resolve_scope(
        &self,
        location: ScopeLocation,
        accounts: &[String],
        addresses: &[String],
        contacts: &[String],
        groups: &[String],
        tags: &[String],
    ) -> Result<Scope> {
        let mut scope = Scope {
            location,
            ..Scope::default()
        };
        for a in accounts {
            if a == NO_ACCOUNT {
                scope.accounts.push(a.clone());
                continue;
            }
            let found: Vec<String> = self
                .db()
                .conn()
                .prepare("SELECT id FROM accounts WHERE id = ?1 OR ulower(name) = ulower(?1) OR ulower(email) = ulower(?1)")?
                .query_map([a], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
            if found.is_empty() {
                return Err(crate::Error::not_found(format!("no account '{a}'")));
            }
            scope.accounts.extend(found);
        }
        for a in addresses {
            if !a.contains('@') {
                return Err(crate::Error::invalid(format!("not an address: '{a}'")));
            }
            scope.people.push(a.to_lowercase());
        }
        for c in contacts {
            scope.people.push(self.get_contact(c)?.id);
        }
        for g in groups {
            let conn = self.db().conn();
            scope
                .people
                .push(crate::contacts::group_id(&conn, g, false, &mut 0)?);
        }
        for t in tags {
            scope.tags.push(self.get_tag(t)?.id);
        }
        Ok(scope)
    }
}
