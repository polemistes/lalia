// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Messages: canonical form, parsing, indexing, threading.

pub mod canonical;
pub mod index;
pub mod mutf7;
pub mod parse;
pub mod roles;

pub use canonical::canonicalize;
pub use index::{Added, Flags, NewMessage, add_message, find_by_hash};
