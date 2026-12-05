// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Test tools for Lalia: a deterministic fixture generator, a Dovecot IMAP
//! server running as the current user on localhost, and an SMTP sink. No
//! test touches a real account or sends real mail.

pub mod dovecot;
pub mod fixtures;
pub mod imap_fill;
pub mod proxy;
pub mod rng;
pub mod smtp_sink;
