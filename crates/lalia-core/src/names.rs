// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Names and order of boxes and tags, which follow the same rules: names
//! are unique ignoring case, because queries use them, and the user decides
//! the order. `table` is always a constant, never user input.

use rusqlite::{Connection, OptionalExtension, params};

use crate::{Error, Result};

fn taken(conn: &Connection, table: &str, name: &str, but: Option<&str>) -> Result<bool> {
    Ok(conn
        .query_row(
            &format!("SELECT 1 FROM {table} WHERE ulower(name) = ulower(?1) AND id IS NOT ?2"),
            params![name, but],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// An error when another row than `id` has the name.
pub(crate) fn check_free(
    conn: &Connection,
    table: &str,
    what: &str,
    name: &str,
    id: Option<&str>,
) -> Result<()> {
    if taken(conn, table, name, id)? {
        return Err(Error::invalid(format!(
            "there is already a {what} named '{name}'"
        )));
    }
    Ok(())
}

/// `name`, or `name 2` and so on when it is taken.
pub(crate) fn free_name(conn: &Connection, table: &str, name: &str) -> Result<String> {
    let mut candidate = name.to_string();
    let mut n = 2;
    while taken(conn, table, &candidate, None)? {
        candidate = format!("{name} {n}");
        n += 1;
    }
    Ok(candidate)
}

/// Give the rows listed the positions 1, 2, …, followed by the rows not
/// listed in their present order. Rows made by the program (position -1)
/// keep their place at the top.
pub(crate) fn set_order(conn: &mut Connection, table: &str, ids: &[String]) -> Result<()> {
    let tx = conn.transaction()?;
    let now: Vec<String> = tx
        .prepare(&format!(
            "SELECT id FROM {table} WHERE position >= 0 ORDER BY position, id"
        ))?
        .query_map([], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    let mut order: Vec<&String> = ids.iter().filter(|i| now.contains(i)).collect();
    order.extend(now.iter().filter(|i| !ids.contains(i)));
    let time = crate::time::now();
    for (i, id) in order.iter().enumerate() {
        tx.execute(
            &format!(
                "UPDATE {table} SET position = ?2, updated_at = ?3 WHERE id = ?1 AND position != ?2"
            ),
            params![id, i as i64 + 1, time],
        )?;
    }
    tx.commit()?;
    Ok(())
}
