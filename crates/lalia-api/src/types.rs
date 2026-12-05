// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Types that cross the boundary between the core and the UI.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A request to the core. Wire format: `{"cmd": "<name>", "args": {...}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "cmd", content = "args", rename_all = "snake_case")]
#[ts(export)]
pub enum Command {
    /// Check that the core answers.
    Ping,
    /// Counts describing the data directory.
    Status,
}

/// A successful result. Wire format: `{"type": "<name>", "data": ...}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
#[ts(export)]
pub enum Response {
    Pong { version: String },
    Status(StatusInfo),
}

/// The reply to one command, as sent over JSON transports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum Reply {
    Ok(Response),
    Err(ApiError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StatusInfo {
    pub schema_version: u32,
    #[ts(type = "number")]
    pub messages: u64,
    #[ts(type = "number")]
    pub stored_messages: u64,
    #[ts(type = "number")]
    pub accounts: u64,
    #[ts(type = "number")]
    pub categories: u64,
}

impl From<lalia_core::Status> for StatusInfo {
    fn from(s: lalia_core::Status) -> Self {
        Self {
            schema_version: s.schema_version,
            messages: s.messages,
            stored_messages: s.stored_messages,
            accounts: s.accounts,
            categories: s.categories,
        }
    }
}

/// Error categories shown to the UI. Mirrors the core's error kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ErrorKind {
    Io,
    Database,
    NotFound,
    InvalidInput,
    Parse,
    Network,
    Auth,
    Integrity,
    Unsupported,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApiError {
    pub kind: ErrorKind,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

impl std::error::Error for ApiError {}

impl From<lalia_core::Error> for ApiError {
    fn from(e: lalia_core::Error) -> Self {
        use lalia_core::error::ErrorKind as K;
        let kind = match e.kind {
            K::Io => ErrorKind::Io,
            K::Database => ErrorKind::Database,
            K::NotFound => ErrorKind::NotFound,
            K::InvalidInput => ErrorKind::InvalidInput,
            K::Parse => ErrorKind::Parse,
            K::Network => ErrorKind::Network,
            K::Auth => ErrorKind::Auth,
            K::Integrity => ErrorKind::Integrity,
            K::Unsupported => ErrorKind::Unsupported,
        };
        Self {
            kind,
            message: e.message,
        }
    }
}
