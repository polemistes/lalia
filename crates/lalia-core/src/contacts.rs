// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The address book: contacts with several addresses, groups, suggestions
//! harvested from mail, merging, and vCard import and export.
//!
//! Harvesting counts, for every address in mail, how often it was the
//! sender and how often the user wrote to it (as To, Cc or Bcc of mail sent
//! from one of the user's own addresses). Addresses that are not contacts,
//! not the user's own, not dismissed and not automatic senders are offered
//! as suggestions, most used first.

use std::collections::{BTreeSet, HashMap};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::vcard::{self, Card, VcardParam, VcardProperty};
use crate::{Core, Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ContactAddress {
    /// Lower-case.
    pub address: String,
    /// Such as `work` or `home`; may be empty.
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Contact {
    pub id: String,
    pub display_name: String,
    pub notes: String,
    /// The first is the preferred address.
    pub addresses: Vec<ContactAddress>,
    /// Ids of the groups the contact is in.
    pub groups: Vec<String>,
    /// Other vCard properties (phone, postal address, organization, ...),
    /// kept as written so that export gives them back unchanged.
    pub extra: Vec<VcardProperty>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A contact to create (no id) or change (with id).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ContactInput {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub id: Option<String>,
    pub display_name: String,
    #[serde(default)]
    pub notes: String,
    pub addresses: Vec<ContactAddress>,
    /// Group ids or names. Unknown names create groups.
    #[serde(default)]
    pub groups: Vec<String>,
    #[serde(default)]
    pub extra: Vec<VcardProperty>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ContactGroup {
    pub id: String,
    pub name: String,
    pub members: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ContactList {
    pub total: u64,
    pub contacts: Vec<Contact>,
}

/// An address seen in mail, offered as a new contact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ContactSuggestion {
    pub address: String,
    /// The display name it was last seen with.
    pub name: String,
    /// Mail from this address.
    pub seen_from: u64,
    /// Mail the user sent to this address.
    pub seen_to: u64,
    pub last_seen: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct HarvestReport {
    /// Distinct addresses seen in mail.
    pub addresses: u64,
    /// Of those, offered as suggestions now.
    pub suggestions: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct VcardImportReport {
    pub cards: u64,
    pub created: u64,
    /// Cards whose UID matched an existing contact, which was updated.
    pub updated: u64,
    /// Cards with neither a name nor an address.
    pub skipped: u64,
    pub groups_created: u64,
}

/// Local parts of automatic senders that are not offered as contacts.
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

fn is_automatic(address: &str) -> bool {
    let local = address.split('@').next().unwrap_or("");
    AUTOMATIC.iter().any(|a| {
        local == *a || local.starts_with(&format!("{a}+")) || local.starts_with(&format!("{a}-"))
    }) || local.starts_with("bounce")
}

pub(crate) fn normalize_address(a: &str) -> Result<String> {
    let a = a.trim().trim_matches(['<', '>']).trim().to_lowercase();
    let valid = a
        .split_once('@')
        .is_some_and(|(l, d)| !l.is_empty() && !d.is_empty())
        && !a.contains(char::is_whitespace);
    if valid {
        Ok(a)
    } else {
        Err(Error::invalid(format!("not an address: '{a}'")))
    }
}

/// Group id for a name or id, creating the group if it is a new name.
fn group_id(
    conn: &Connection,
    id_or_name: &str,
    create: bool,
    created: &mut u64,
) -> Result<String> {
    let found: Option<String> = conn
        .query_row(
            "SELECT id FROM contact_groups WHERE id = ?1 OR ulower(name) = ulower(?1) ORDER BY id = ?1 DESC LIMIT 1",
            [id_or_name],
            |r| r.get(0),
        )
        .optional()?;
    match found {
        Some(id) => Ok(id),
        None if create => {
            let name = id_or_name.trim();
            if name.is_empty() {
                return Err(Error::invalid("a group needs a name"));
            }
            let id = uuid::Uuid::new_v4().to_string();
            let now = crate::time::now();
            conn.execute(
                "INSERT INTO contact_groups (id, name, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
                params![id, name, now],
            )?;
            *created += 1;
            Ok(id)
        }
        None => Err(Error::not_found(format!("no group '{id_or_name}'"))),
    }
}

fn load_contact(conn: &Connection, id: &str) -> Result<Contact> {
    let (display_name, notes, extra, created_at, updated_at): (String, String, String, i64, i64) = conn
        .query_row(
            "SELECT display_name, notes, vcard_extra, created_at, updated_at FROM contacts WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?
        .ok_or_else(|| Error::not_found(format!("no contact {id}")))?;
    let addresses = conn
        .prepare_cached("SELECT address, label FROM contact_addresses WHERE contact_id = ?1 ORDER BY position, address")?
        .query_map([id], |r| {
            Ok(ContactAddress {
                address: r.get(0)?,
                label: r.get(1)?,
            })
        })?
        .collect::<std::result::Result<_, _>>()?;
    let groups = conn
        .prepare_cached(
            "SELECT g.id FROM contact_group_members m JOIN contact_groups g ON g.id = m.group_id
             WHERE m.contact_id = ?1 ORDER BY g.name",
        )?
        .query_map([id], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    Ok(Contact {
        id: id.to_string(),
        display_name,
        notes,
        addresses,
        groups,
        extra: serde_json::from_str(&extra).unwrap_or_default(),
        created_at,
        updated_at,
    })
}

/// Write a contact (insert or replace its fields). Returns its id.
fn store_contact(
    conn: &Connection,
    id: Option<&str>,
    input: &ContactInput,
    groups_created: &mut u64,
) -> Result<String> {
    let mut addresses: Vec<ContactAddress> = Vec::new();
    for a in &input.addresses {
        let address = normalize_address(&a.address)?;
        if !addresses.iter().any(|x| x.address == address) {
            addresses.push(ContactAddress {
                address,
                label: a.label.trim().to_lowercase(),
            });
        }
    }
    let name = input.display_name.trim();
    if name.is_empty() && addresses.is_empty() {
        return Err(Error::invalid("a contact needs a name or an address"));
    }
    let now = crate::time::now();
    let extra = serde_json::to_string(&input.extra).expect("properties encode");
    let id = match id {
        Some(id) => {
            let n = conn.execute(
                "UPDATE contacts SET display_name = ?2, notes = ?3, vcard_extra = ?4, updated_at = ?5 WHERE id = ?1",
                params![id, name, input.notes, extra, now],
            )?;
            if n == 0 {
                conn.execute(
                    "INSERT INTO contacts (id, display_name, notes, vcard_extra, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                    params![id, name, input.notes, extra, now],
                )?;
            }
            id.to_string()
        }
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            conn.execute(
                "INSERT INTO contacts (id, display_name, notes, vcard_extra, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                params![id, name, input.notes, extra, now],
            )?;
            id
        }
    };
    conn.execute("DELETE FROM contact_addresses WHERE contact_id = ?1", [&id])?;
    for (i, a) in addresses.iter().enumerate() {
        conn.execute(
            "INSERT INTO contact_addresses (contact_id, address, label, position) VALUES (?1, ?2, ?3, ?4)",
            params![id, a.address, a.label, i as i64],
        )?;
    }
    conn.execute(
        "DELETE FROM contact_group_members WHERE contact_id = ?1",
        [&id],
    )?;
    for g in &input.groups {
        let gid = group_id(conn, g, true, groups_created)?;
        conn.execute(
            "INSERT OR IGNORE INTO contact_group_members (group_id, contact_id) VALUES (?1, ?2)",
            params![gid, id],
        )?;
    }
    Ok(id)
}

/// The UUID in a vCard UID (`urn:uuid:...` or a bare UUID).
fn uid_to_id(uid: &str) -> Option<String> {
    let u = uid.trim();
    let u = u.strip_prefix("urn:uuid:").unwrap_or(u);
    uuid::Uuid::parse_str(u).ok().map(|u| u.to_string())
}

/// Turn a card into a contact input and its UUID, if it has one.
fn card_to_input(card: &Card) -> (Option<String>, ContactInput) {
    let mut input = ContactInput {
        id: None,
        display_name: String::new(),
        notes: String::new(),
        addresses: Vec::new(),
        groups: Vec::new(),
        extra: Vec::new(),
    };
    let mut uid = None;
    let mut n_value = None;
    for p in card {
        match p.base_name() {
            "VERSION" | "PRODID" | "REV" => {}
            "FN" => input.display_name = vcard::unescape(&p.value).trim().to_string(),
            "EMAIL" => {
                let label = p
                    .types()
                    .into_iter()
                    .find(|t| !matches!(t.as_str(), "internet" | "pref" | "x400"))
                    .unwrap_or_default();
                if let Ok(address) = normalize_address(&vcard::unescape(&p.value)) {
                    let pref = p.types().iter().any(|t| t == "pref") || p.param("PREF").is_some();
                    let a = ContactAddress { address, label };
                    if pref {
                        input.addresses.insert(0, a);
                    } else {
                        input.addresses.push(a);
                    }
                }
            }
            "NOTE" => {
                let n = vcard::unescape(&p.value);
                if input.notes.is_empty() {
                    input.notes = n;
                } else {
                    input.notes.push('\n');
                    input.notes.push_str(&n);
                }
            }
            "CATEGORIES" => input.groups.extend(vcard::split_list(&p.value)),
            "UID" => uid = uid_to_id(&vcard::unescape(&p.value)),
            _ => {
                if p.base_name() == "N" {
                    n_value = Some(p.value.clone());
                }
                input.extra.push(p.clone());
            }
        }
    }
    // A card without FN: build the name from N (family;given;...).
    if input.display_name.is_empty()
        && let Some(n) = n_value
    {
        let parts: Vec<String> = n.split(';').map(vcard::unescape).collect();
        let given = parts.get(1).map(String::as_str).unwrap_or("");
        let family = parts.first().map(String::as_str).unwrap_or("");
        input.display_name = format!("{given} {family}").trim().to_string();
    }
    (uid, input)
}

fn contact_to_card(c: &Contact, group_names: &HashMap<String, String>) -> Card {
    let prop = |name: &str, params: Vec<VcardParam>, value: String| VcardProperty {
        name: name.into(),
        params,
        value,
    };
    let mut card = vec![
        prop("UID", vec![], format!("urn:uuid:{}", c.id)),
        prop("FN", vec![], vcard::escape(&c.display_name)),
    ];
    // vCard 3.0 requires N; give one if the contact has none.
    if !c.extra.iter().any(|p| p.base_name() == "N") {
        card.push(prop(
            "N",
            vec![],
            format!(";{};;;", vcard::escape(&c.display_name)),
        ));
    }
    for (i, a) in c.addresses.iter().enumerate() {
        let mut types = vec!["INTERNET".to_string()];
        if !a.label.is_empty() {
            types.push(a.label.to_uppercase());
        }
        if i == 0 && c.addresses.len() > 1 {
            types.push("PREF".into());
        }
        card.push(prop(
            "EMAIL",
            vec![VcardParam {
                name: "TYPE".into(),
                value: types.join(","),
            }],
            a.address.clone(),
        ));
    }
    if !c.notes.is_empty() {
        card.push(prop("NOTE", vec![], vcard::escape(&c.notes)));
    }
    let mut cats: Vec<&str> = c
        .groups
        .iter()
        .filter_map(|g| group_names.get(g).map(String::as_str))
        .collect();
    cats.sort();
    if !cats.is_empty() {
        card.push(prop(
            "CATEGORIES",
            vec![],
            cats.iter()
                .map(|c| vcard::escape(c))
                .collect::<Vec<_>>()
                .join(","),
        ));
    }
    card.extend(c.extra.iter().cloned());
    card
}

impl Core {
    /// Count the addresses in mail again. Runs after each import.
    pub fn harvest_addresses(&self) -> Result<HarvestReport> {
        let own = self.own_addresses()?;
        let own_json = serde_json::to_string(&own).expect("list encodes");
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        tx.execute(
            "CREATE TEMP TABLE IF NOT EXISTS harvest_counts (address TEXT PRIMARY KEY, name TEXT, seen_from INTEGER, seen_to INTEGER, last_seen INTEGER)",
            [],
        )?;
        tx.execute("DELETE FROM temp.harvest_counts", [])?;
        // Mail the user sent: from one of their addresses.
        tx.execute(
            "INSERT INTO temp.harvest_counts (address, name, seen_from, seen_to, last_seen)
             SELECT a.address,
                    (SELECT a2.name FROM message_addresses a2 JOIN messages m2 ON m2.id = a2.message_id
                      WHERE a2.address = a.address AND a2.name != '' ORDER BY m2.date DESC LIMIT 1),
                    count(DISTINCT CASE WHEN a.kind = 'from' THEN a.message_id END),
                    count(DISTINCT CASE WHEN a.kind IN ('to', 'cc', 'bcc') AND m.from_addr IN (SELECT value FROM json_each(?1))
                                        THEN a.message_id END),
                    max(m.date)
             FROM message_addresses a JOIN messages m ON m.id = a.message_id
             WHERE m.trashed_at IS NULL AND a.kind IN ('from', 'to', 'cc', 'bcc')
             GROUP BY a.address",
            [&own_json],
        )?;
        tx.execute(
            "INSERT INTO harvested_addresses (address, name, seen_from, seen_to, last_seen)
             SELECT address, coalesce(name, ''), seen_from, seen_to, last_seen FROM temp.harvest_counts WHERE true
             ON CONFLICT (address) DO UPDATE SET name = excluded.name, seen_from = excluded.seen_from,
               seen_to = excluded.seen_to, last_seen = excluded.last_seen",
            [],
        )?;
        // Addresses no longer in any mail.
        tx.execute(
            "DELETE FROM harvested_addresses WHERE dismissed = 0 AND address NOT IN (SELECT address FROM temp.harvest_counts)",
            [],
        )?;
        tx.execute("DELETE FROM temp.harvest_counts", [])?;
        tx.commit()?;
        let addresses: i64 =
            conn.query_row("SELECT count(*) FROM harvested_addresses", [], |r| r.get(0))?;
        drop(conn);
        let suggestions = self.contact_suggestions(u64::MAX)?.len() as u64;
        Ok(HarvestReport {
            addresses: addresses as u64,
            suggestions,
        })
    }

    /// Addresses offered as new contacts, most used first: those the user
    /// wrote to count five times as much as those that wrote to them.
    pub fn contact_suggestions(&self, limit: u64) -> Result<Vec<ContactSuggestion>> {
        let own = self.own_addresses()?;
        let conn = self.db().conn();
        let mut st = conn.prepare(
            "SELECT h.address, h.name, h.seen_from, h.seen_to, h.last_seen FROM harvested_addresses h
             WHERE h.dismissed = 0 AND h.seen_from + h.seen_to > 0
               AND NOT EXISTS (SELECT 1 FROM contact_addresses c WHERE c.address = h.address)
               AND h.address NOT IN (SELECT value FROM json_each(?1))
             ORDER BY h.seen_to * 5 + h.seen_from DESC, h.last_seen DESC, h.address",
        )?;
        let rows = st.query_map([serde_json::to_string(&own).expect("list encodes")], |r| {
            Ok(ContactSuggestion {
                address: r.get(0)?,
                name: r.get(1)?,
                seen_from: r.get::<_, i64>(2)? as u64,
                seen_to: r.get::<_, i64>(3)? as u64,
                last_seen: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            let s = r?;
            if is_automatic(&s.address) {
                continue;
            }
            out.push(s);
            if out.len() as u64 >= limit {
                break;
            }
        }
        Ok(out)
    }

    /// Stop suggesting an address.
    pub fn dismiss_suggestion(&self, address: &str) -> Result<()> {
        let a = normalize_address(address)?;
        self.db().conn().execute(
            "INSERT INTO harvested_addresses (address, dismissed) VALUES (?1, 1)
             ON CONFLICT (address) DO UPDATE SET dismissed = 1",
            [a],
        )?;
        Ok(())
    }

    /// Make a contact from a suggested address, with the name it was seen
    /// with.
    pub fn accept_suggestion(&self, address: &str) -> Result<Contact> {
        let a = normalize_address(address)?;
        let name: String = self
            .db()
            .conn()
            .query_row(
                "SELECT name FROM harvested_addresses WHERE address = ?1",
                [&a],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default();
        self.save_contact(&ContactInput {
            id: None,
            display_name: name,
            notes: String::new(),
            addresses: vec![ContactAddress {
                address: a,
                label: String::new(),
            }],
            groups: Vec::new(),
            extra: Vec::new(),
        })
    }

    pub fn save_contact(&self, input: &ContactInput) -> Result<Contact> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        if let Some(id) = &input.id {
            let exists: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM contacts WHERE id = ?1)",
                [id],
                |r| r.get(0),
            )?;
            if !exists {
                return Err(Error::not_found(format!("no contact {id}")));
            }
        }
        let mut created = 0;
        let id = store_contact(&tx, input.id.as_deref(), input, &mut created)?;
        let c = load_contact(&tx, &id)?;
        tx.commit()?;
        Ok(c)
    }

    pub fn get_contact(&self, id: &str) -> Result<Contact> {
        load_contact(&self.db().conn(), id)
    }

    /// The contact an address belongs to, if any.
    pub fn contact_for_address(&self, address: &str) -> Result<Option<Contact>> {
        let a = normalize_address(address)?;
        let conn = self.db().conn();
        let id: Option<String> = conn
            .query_row(
                "SELECT contact_id FROM contact_addresses WHERE address = ?1 ORDER BY contact_id LIMIT 1",
                [a],
                |r| r.get(0),
            )
            .optional()?;
        id.map(|id| load_contact(&conn, &id)).transpose()
    }

    pub fn delete_contact(&self, id: &str) -> Result<()> {
        let n = self
            .db()
            .conn()
            .execute("DELETE FROM contacts WHERE id = ?1", [id])?;
        if n == 0 {
            return Err(Error::not_found(format!("no contact {id}")));
        }
        Ok(())
    }

    /// Contacts whose name, address or notes contain `text` (ignoring
    /// case), or all, by name. `group` limits to one group.
    pub fn list_contacts(
        &self,
        text: &str,
        group: Option<&str>,
        offset: u64,
        limit: u64,
    ) -> Result<ContactList> {
        let conn = self.db().conn();
        let gid = match group {
            Some(g) => Some(group_id(&conn, g, false, &mut 0)?),
            None => None,
        };
        let t = text.trim().to_lowercase();
        let cond = "(?1 = '' OR instr(ulower(c.display_name), ?1) > 0 OR instr(ulower(c.notes), ?1) > 0
                    OR EXISTS (SELECT 1 FROM contact_addresses a WHERE a.contact_id = c.id AND instr(a.address, ?1) > 0))
                   AND (?2 IS NULL OR EXISTS (SELECT 1 FROM contact_group_members m WHERE m.contact_id = c.id AND m.group_id = ?2))";
        let total: i64 = conn.query_row(
            &format!("SELECT count(*) FROM contacts c WHERE {cond}"),
            params![t, gid],
            |r| r.get(0),
        )?;
        let ids: Vec<String> = conn
            .prepare(&format!(
                "SELECT c.id FROM contacts c WHERE {cond}
                 ORDER BY ulower(CASE WHEN c.display_name = '' THEN
                   (SELECT address FROM contact_addresses a WHERE a.contact_id = c.id ORDER BY position LIMIT 1)
                   ELSE c.display_name END), c.id
                 LIMIT ?3 OFFSET ?4"
            ))?
            .query_map(params![t, gid, limit.min(i64::MAX as u64) as i64, offset as i64], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        let contacts = ids
            .iter()
            .map(|id| load_contact(&conn, id))
            .collect::<Result<_>>()?;
        Ok(ContactList {
            total: total as u64,
            contacts,
        })
    }

    /// Merge contacts into `target`: it gets all their addresses, groups,
    /// notes and other properties; they are deleted. Its own name is kept
    /// unless it has none.
    pub fn merge_contacts(&self, target: &str, others: &[String]) -> Result<Contact> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let mut t = load_contact(&tx, target)?;
        for o in others {
            if o == target {
                continue;
            }
            let c = load_contact(&tx, o)?;
            if t.display_name.is_empty() {
                t.display_name = c.display_name.clone();
            }
            for a in c.addresses {
                if !t.addresses.iter().any(|x| x.address == a.address) {
                    t.addresses.push(a);
                }
            }
            for g in c.groups {
                if !t.groups.contains(&g) {
                    t.groups.push(g);
                }
            }
            let note = c.notes.trim();
            if !note.is_empty() && !t.notes.contains(note) {
                if !t.notes.is_empty() {
                    t.notes.push('\n');
                }
                t.notes.push_str(note);
            }
            for p in c.extra {
                // One N per card; otherwise keep every distinct property.
                let dup = t.extra.contains(&p)
                    || (p.base_name() == "N" && t.extra.iter().any(|x| x.base_name() == "N"));
                if !dup {
                    t.extra.push(p);
                }
            }
            tx.execute("DELETE FROM contacts WHERE id = ?1", [o])?;
        }
        let input = ContactInput {
            id: Some(t.id.clone()),
            display_name: t.display_name,
            notes: t.notes,
            addresses: t.addresses,
            groups: t.groups,
            extra: t.extra,
        };
        store_contact(&tx, Some(target), &input, &mut 0)?;
        let c = load_contact(&tx, target)?;
        tx.commit()?;
        Ok(c)
    }

    /// Sets of contacts that look like the same person: they share an
    /// address, or have the same name (ignoring case and spacing).
    pub fn merge_candidates(&self) -> Result<Vec<Vec<String>>> {
        let conn = self.db().conn();
        let mut sets: Vec<BTreeSet<String>> = Vec::new();
        let mut add = |ids: Vec<String>| {
            let ids: BTreeSet<String> = ids.into_iter().collect();
            if ids.len() < 2 {
                return;
            }
            // Join with any set it overlaps.
            let mut merged = ids;
            sets.retain(|s| {
                if s.is_disjoint(&merged) {
                    true
                } else {
                    merged.extend(s.iter().cloned());
                    false
                }
            });
            sets.push(merged);
        };
        let by_address: Vec<String> = conn
            .prepare(
                "SELECT group_concat(contact_id, char(31)) FROM contact_addresses GROUP BY address HAVING count(DISTINCT contact_id) > 1",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        for g in by_address {
            add(g.split('\u{1f}').map(str::to_owned).collect());
        }
        let names: Vec<(String, String)> = conn
            .prepare("SELECT id, display_name FROM contacts WHERE display_name != ''")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
        for (id, n) in names {
            let key = n
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            by_name.entry(key).or_default().push(id);
        }
        for (_, ids) in by_name {
            add(ids);
        }
        let mut out: Vec<Vec<String>> = sets.into_iter().map(|s| s.into_iter().collect()).collect();
        out.sort();
        Ok(out)
    }

    pub fn list_contact_groups(&self) -> Result<Vec<ContactGroup>> {
        let conn = self.db().conn();
        let mut st = conn.prepare(
            "SELECT g.id, g.name, count(m.contact_id) FROM contact_groups g
             LEFT JOIN contact_group_members m ON m.group_id = g.id GROUP BY g.id ORDER BY ulower(g.name)",
        )?;
        let rows = st.query_map([], |r| {
            Ok(ContactGroup {
                id: r.get(0)?,
                name: r.get(1)?,
                members: r.get::<_, i64>(2)? as u64,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Create a group (no id) or rename one. Names are unique, ignoring
    /// case.
    pub fn save_contact_group(&self, id: Option<&str>, name: &str) -> Result<ContactGroup> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::invalid("a group needs a name"));
        }
        let id = {
            let conn = self.db().conn();
            let clash: Option<String> = conn
                .query_row(
                    "SELECT id FROM contact_groups WHERE ulower(name) = ulower(?1) AND id IS NOT ?2",
                    params![name, id],
                    |r| r.get(0),
                )
                .optional()?;
            if clash.is_some() {
                return Err(Error::invalid(format!(
                    "there is already a group named '{name}'"
                )));
            }
            let now = crate::time::now();
            match id {
                Some(id) => {
                    if conn.execute(
                        "UPDATE contact_groups SET name = ?2, updated_at = ?3 WHERE id = ?1",
                        params![id, name, now],
                    )? == 0
                    {
                        return Err(Error::not_found(format!("no group {id}")));
                    }
                    id.to_string()
                }
                None => group_id(&conn, name, true, &mut 0)?,
            }
        };
        self.list_contact_groups()?
            .into_iter()
            .find(|g| g.id == id)
            .ok_or_else(|| Error::not_found("no such group"))
    }

    /// Delete a group. Its contacts stay.
    pub fn delete_contact_group(&self, id_or_name: &str) -> Result<()> {
        let conn = self.db().conn();
        let id = group_id(&conn, id_or_name, false, &mut 0)?;
        conn.execute("DELETE FROM contact_groups WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Add contacts to a group, or remove them with `remove`.
    pub fn set_group_members(
        &self,
        group: &str,
        contact_ids: &[String],
        remove: bool,
    ) -> Result<u64> {
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let gid = group_id(&tx, group, false, &mut 0)?;
        let now = crate::time::now();
        let mut n = 0;
        for c in contact_ids {
            let exists: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM contacts WHERE id = ?1)",
                [c],
                |r| r.get(0),
            )?;
            if !exists {
                return Err(Error::not_found(format!("no contact {c}")));
            }
            let changed = if remove {
                tx.execute(
                    "DELETE FROM contact_group_members WHERE group_id = ?1 AND contact_id = ?2",
                    params![gid, c],
                )?
            } else {
                tx.execute(
                    "INSERT OR IGNORE INTO contact_group_members (group_id, contact_id) VALUES (?1, ?2)",
                    params![gid, c],
                )?
            } as u64;
            if changed > 0 {
                // The contact's groups are part of it (sync between devices
                // goes by this time).
                tx.execute(
                    "UPDATE contacts SET updated_at = ?2 WHERE id = ?1",
                    params![c, now],
                )?;
            }
            n += changed;
        }
        tx.commit()?;
        Ok(n)
    }

    /// Import vCards. A card whose UID matches a contact updates it;
    /// others become new contacts (keeping a UUID UID as their id).
    /// CATEGORIES become groups.
    pub fn import_vcards(&self, text: &str, dry_run: bool) -> Result<VcardImportReport> {
        let cards = vcard::parse(text);
        let mut report = VcardImportReport {
            cards: cards.len() as u64,
            ..Default::default()
        };
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        for card in &cards {
            let (uid, input) = card_to_input(card);
            if input.display_name.is_empty() && input.addresses.is_empty() {
                report.skipped += 1;
                continue;
            }
            let exists = match &uid {
                Some(u) => tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM contacts WHERE id = ?1)",
                    [u],
                    |r| r.get(0),
                )?,
                None => false,
            };
            if exists {
                report.updated += 1;
            } else {
                report.created += 1;
            }
            store_contact(&tx, uid.as_deref(), &input, &mut report.groups_created)?;
        }
        if !dry_run {
            tx.commit()?;
        }
        Ok(report)
    }

    /// Export contacts (all, or those listed) as vCard 3.0, by name.
    pub fn export_vcards(&self, ids: Option<&[String]>) -> Result<String> {
        let conn = self.db().conn();
        let group_names: HashMap<String, String> = conn
            .prepare("SELECT id, name FROM contact_groups")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        let all: Vec<String> = match ids {
            Some(i) => i.to_vec(),
            None => conn
                .prepare("SELECT id FROM contacts ORDER BY ulower(display_name), id")?
                .query_map([], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?,
        };
        let cards: Vec<Card> = all
            .iter()
            .map(|id| load_contact(&conn, id).map(|c| contact_to_card(&c, &group_names)))
            .collect::<Result<_>>()?;
        Ok(vcard::write(&cards))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_senders() {
        for a in [
            "noreply@x.org",
            "no-reply@x.org",
            "bounces+123@x.org",
            "mailer-daemon@x.org",
            "notifications@x.org",
        ] {
            assert!(is_automatic(a), "{a}");
        }
        for a in ["anna@x.org", "noreen@x.org", "info@x.org"] {
            assert!(!is_automatic(a), "{a}");
        }
    }

    #[test]
    fn addresses_are_checked() {
        assert_eq!(
            normalize_address(" <Anna@Example.ORG> ").unwrap(),
            "anna@example.org"
        );
        for bad in ["", "anna", "@x.org", "anna@", "a b@x.org"] {
            assert!(normalize_address(bad).is_err(), "{bad}");
        }
    }
}
