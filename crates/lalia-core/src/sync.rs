// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Two-way IMAP sync, server locations and the queue of server changes.
//!
//! A sync of one account:
//!
//! 1. Replays queued changes (flags, moves, deletions, uploads), so that
//!    local changes reach the server before server state is read.
//! 2. Lists the folders and, for each, compares the server's UIDs with the
//!    known locations. New UIDs are downloaded as cache (`kept = 0`) and
//!    linked to an existing message when the bytes are the same; removed
//!    UIDs lose their location. Flags that changed on the server since the
//!    last sync are applied (the server wins).
//! 3. Messages that are on no server any more and have only a cached copy
//!    go to the trash (reason `server`). If they show up again (they were
//!    moved by another client), they come back.
//!
//! A sync also says which of the mail it brought in is worth announcing
//! ([`NewMail`]): mail not known before, unread, not sent by the user, in
//! a folder that has been synced before (the first sync of an account is
//! quiet) and that is not for sent mail, drafts, trash or junk, and not
//! in the Junk box or a box with the announcement turned off. An account
//! can turn the announcement off altogether.
//!
//! Keywords that stand for tags go both ways (see [`crate::tags`]). What
//! another program added to or removed from a server copy since it was last
//! seen changes the tags here, unless a change of the same tag on the same
//! message is still queued: then the local change wins.
//!
//! Syncs of one data directory take turns ([`Core::sync_account`],
//! [`Core::sync_due`]), so that an automatic check and one asked for by
//! hand never work on the same account at once.
//!
//! A sync can also cover the Inbox alone, on a connection that is already
//! open ([`Core::sync_on`]): that is what the watcher does when the server
//! says the Inbox has changed (see [`crate::watch`]).
//!
//! Every server change is a row in `pending_ops`, so it survives restarts
//! and is replayed when the server can be reached. A deletion is carried
//! out only after the local kept copy has been verified against its hash.

use std::collections::{BTreeMap, HashMap, HashSet};

use async_imap::types::{Fetch, Flag, Mailbox, NameAttribute};
use futures_util::TryStreamExt;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::accounts::{Account, load_account};
use crate::imap::{self, Session, cmd, uid_set};
use crate::mail::mutf7;
use crate::mail::roles::role_by_name;
use crate::mail::{Added, Flags, NewMessage, add_message, canonicalize};
use crate::query;
use crate::scope::Scope;
use crate::store::hash_bytes;
use crate::tags::{self, KeywordChanges};
use crate::{Core, Error, ErrorKind, Result};

/// Download batches: at most this many messages or bytes per FETCH.
const BATCH_MESSAGES: usize = 100;
const BATCH_BYTES: u64 = 16 * 1024 * 1024;
/// UIDs per STORE, MOVE or EXPUNGE command.
const UID_CHUNK: usize = 500;

/// Faults that tests can switch on to simulate a crash at a bad moment.
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
pub struct Faults {
    /// Fail with a network error right after an APPEND succeeded, before
    /// the result is recorded.
    pub fail_after_append: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Folder {
    pub id: i64,
    pub account_id: String,
    pub path: String,
    pub delimiter: Option<String>,
    /// inbox, sent, drafts, trash, junk, archive, all, flagged
    pub role: Option<String>,
    pub selectable: bool,
    /// Known messages in the folder.
    pub messages: u64,
    pub last_sync: Option<i64>,
    /// The server lets programs add keywords here. Where it does not, the
    /// tags of the mail in the folder stay on this device.
    pub takes_keywords: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SyncReport {
    pub account_id: String,
    pub folders: u64,
    /// Messages downloaded that were not known before.
    pub new_messages: u64,
    /// Server copies of messages that were already known (imported, or in
    /// another folder).
    pub linked: u64,
    pub removed_locations: u64,
    /// Server copies whose flags or keywords, changed on the server, changed
    /// something here. A change that was made here and sent is not counted
    /// when the server shows it.
    pub flag_updates: u64,
    /// Messages moved to the trash because they left the server.
    pub trashed: u64,
    /// Messages back from the trash because they showed up on the server.
    pub restored: u64,
    pub ops_done: u64,
    pub ops_failed: u64,
    /// Folders that could not be synced, with the error category.
    pub folder_errors: Vec<FolderError>,
    /// Sync between devices, when this is the account that carries it.
    pub device_sync: Option<crate::device_sync::DeviceSyncReport>,
    /// Why sync between devices failed; mail sync went on regardless.
    pub device_sync_error: Option<String>,
    /// The new mail worth announcing. Empty when the account does not
    /// want new mail announced.
    pub new_mail: NewMail,
}

/// How many messages [`NewMail`] describes.
pub const NEW_MAIL_SHOWN: usize = 5;

/// New mail to tell the user about.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct NewMail {
    pub count: u64,
    /// The newest of them, at most [`NEW_MAIL_SHOWN`].
    pub messages: Vec<NewMailMessage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct NewMailMessage {
    pub id: i64,
    /// The sender's name, or the address when there is no name.
    pub from: String,
    pub subject: String,
}

/// What a sync brought in that was not known before.
#[derive(Default)]
struct Arrived {
    any: bool,
    /// The messages in folders where new mail is worth announcing.
    announce: Vec<i64>,
    /// Known messages that came to or left a folder.
    moved: Vec<i64>,
}

/// How much of an account a sync covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cover {
    /// Every folder: a check.
    All,
    /// The Inbox alone. The other folders follow only when mail left the
    /// Inbox or mail known from elsewhere came into it: it may have been
    /// moved by another program, and must be found where it is now before
    /// anything is taken for deleted.
    Inbox,
}

/// What a SELECT says about the content of a folder. The same at two
/// SELECTs: no mail has come or gone between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FolderMark {
    pub uid_validity: Option<u32>,
    pub uid_next: Option<u32>,
    pub exists: u32,
}

impl FolderMark {
    pub(crate) fn of(mb: &Mailbox) -> Self {
        FolderMark {
            uid_validity: mb.uid_validity,
            uid_next: mb.uid_next,
            exists: mb.exists,
        }
    }
}

/// The result of [`Core::sync_on`].
pub(crate) struct Synced {
    pub report: SyncReport,
    /// The Inbox as this sync found it, when it synced it.
    pub inbox: Option<FolderMark>,
    /// Every folder was covered.
    pub full: bool,
}

/// Folders whose new mail is never announced: sent mail, drafts, trash and
/// junk, by role or, on servers that do not say what a folder is for, by
/// the usual names.
fn quiet_folder(role: Option<&str>, path: &str, delimiter: Option<&str>) -> bool {
    const QUIET: [&str; 4] = ["sent", "drafts", "trash", "junk"];
    role.is_some_and(|r| QUIET.contains(&r))
        || role_by_name(last_part(path, delimiter)).is_some_and(|r| QUIET.contains(&r))
}

/// The folder's own name, without the folders it is in.
fn last_part<'a>(path: &'a str, delimiter: Option<&str>) -> &'a str {
    match delimiter.filter(|d| !d.is_empty()) {
        Some(d) => path.rsplit(d).next().unwrap_or(path),
        None => path,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FolderError {
    pub folder: String,
    /// Error category, as in API errors (`server`, `parse`, ...).
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum OpState {
    Queued,
    Running,
    Failed,
    Done,
}

impl OpState {
    fn from_db(s: &str) -> Self {
        match s {
            "running" => OpState::Running,
            "failed" => OpState::Failed,
            "done" => OpState::Done,
            _ => OpState::Queued,
        }
    }
}

/// One deletion: the message's copy at (folder, UID).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ServerCopy {
    pub message: i64,
    pub folder: String,
    pub uid: u32,
    pub uidvalidity: u32,
}

/// What a queued change does. Stored as JSON in `pending_ops.payload`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum OpPayload {
    /// Add and remove flags on every server copy of the messages.
    Flags {
        messages: Vec<i64>,
        add: Vec<String>,
        remove: Vec<String>,
    },
    /// Delete server copies. Each message must have a verified kept copy.
    Delete { copies: Vec<ServerCopy> },
    /// Move server copies to another folder of the same account.
    Move { copies: Vec<ServerCopy>, to: String },
    /// Upload a stored message to a folder. With `unkeep`, the local copy
    /// becomes cache once the server copy is confirmed.
    Upload {
        message: i64,
        hash: String,
        folder: String,
        unkeep: bool,
        /// UIDNEXT of the folder just before the APPEND, so that an
        /// interrupted upload can be found instead of sent twice.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional))]
        uid_next: Option<u32>,
    },
}

impl OpPayload {
    fn kind(&self) -> &'static str {
        match self {
            OpPayload::Flags { .. } => "flag",
            OpPayload::Delete { .. } => "delete",
            OpPayload::Move { .. } => "move",
            OpPayload::Upload { .. } => "upload",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PendingOp {
    pub id: i64,
    pub account_id: String,
    pub state: OpState,
    pub payload: OpPayload,
    pub attempts: u32,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// What a move or server deletion would do, or did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MoveReport {
    pub dry_run: bool,
    /// Messages the query matched.
    pub matched: u64,
    /// Messages that will be (or were) changed.
    pub messages: u64,
    /// Server copies to delete, move or create.
    pub server_copies: u64,
    pub bytes: u64,
    /// Matched messages left alone because there was nothing to do.
    pub unchanged: u64,
    /// Matched messages that could not be handled: no verified local copy.
    pub not_verified: u64,
}

/// Flags and keywords of one server copy.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct ServerFlags {
    flags: Flags,
    keywords: Vec<String>,
}

impl ServerFlags {
    fn from_fetch(f: &Fetch) -> Self {
        let mut s = ServerFlags::default();
        for flag in f.flags() {
            match flag {
                Flag::Seen => s.flags.seen = true,
                Flag::Flagged => s.flags.flagged = true,
                Flag::Answered => s.flags.answered = true,
                Flag::Draft => s.flags.draft = true,
                Flag::Custom(k) if !k.starts_with('\\') => s.keywords.push(k.to_string()),
                _ => {}
            }
        }
        s.keywords.sort();
        s.keywords.dedup();
        s
    }

    /// Canonical text, stored per location to see what changed.
    fn text(&self) -> String {
        let mut v: Vec<&str> = Vec::new();
        if self.flags.answered {
            v.push("\\Answered");
        }
        if self.flags.draft {
            v.push("\\Draft");
        }
        if self.flags.flagged {
            v.push("\\Flagged");
        }
        if self.flags.seen {
            v.push("\\Seen");
        }
        v.extend(self.keywords.iter().map(String::as_str));
        v.join(" ")
    }
}

fn ids_json(ids: &[i64]) -> String {
    serde_json::to_string(ids).expect("ids encode")
}

fn role_of(path: &str, attrs: &[NameAttribute<'_>]) -> Option<&'static str> {
    if path.eq_ignore_ascii_case("INBOX") {
        return Some("inbox");
    }
    attrs.iter().find_map(|a| match a {
        NameAttribute::Sent => Some("sent"),
        NameAttribute::Drafts => Some("drafts"),
        NameAttribute::Trash => Some("trash"),
        NameAttribute::Junk => Some("junk"),
        NameAttribute::Archive => Some("archive"),
        NameAttribute::All => Some("all"),
        NameAttribute::Flagged => Some("flagged"),
        _ => None,
    })
}

/// Read, flagged, answered and draft, as on a server copy. Answers whether
/// that changed the message.
fn apply_server_flags(conn: &Connection, message: i64, sf: &ServerFlags) -> Result<bool> {
    let n = conn
        .prepare_cached(
            "UPDATE messages SET is_read = ?2, is_flagged = ?3, is_answered = ?4, is_draft = ?5
             WHERE id = ?1 AND (is_read != ?2 OR is_flagged != ?3 OR is_answered != ?4 OR is_draft != ?5)",
        )?
        .execute(params![
            message,
            sf.flags.seen,
            sf.flags.flagged,
            sf.flags.answered,
            sf.flags.draft
        ])?;
    Ok(n > 0)
}

/// The keywords in the flags of a server copy as last seen.
fn keywords_in(flags: &str) -> impl Iterator<Item = &str> {
    flags.split(' ').filter(|k| !k.is_empty() && is_keyword(k))
}

/// Whether a flag is a keyword rather than one of IMAP's own flags.
fn is_keyword(flag: &str) -> bool {
    !flag.starts_with('\\')
}

/// The keyword changes still waiting to be written to a server, as message
/// and keyword (lower case).
fn queued_keywords(conn: &Connection) -> Result<HashSet<(i64, String)>> {
    let mut out = HashSet::new();
    let mut st = conn.prepare_cached(
        "SELECT payload FROM pending_ops WHERE kind = 'flag' AND state != 'done'",
    )?;
    for payload in st.query_map([], |r| r.get::<_, String>(0))? {
        let Ok(OpPayload::Flags {
            messages,
            add,
            remove,
        }) = serde_json::from_str(&payload?)
        else {
            continue;
        };
        for k in add.iter().chain(&remove).filter(|k| is_keyword(k)) {
            let k = k.to_ascii_lowercase();
            out.extend(messages.iter().map(|m| (*m, k.clone())));
        }
    }
    Ok(out)
}

/// Note the difference between the keywords a server copy had when last
/// seen and those it has now.
fn note_keywords(
    message: i64,
    before: &str,
    now: &ServerFlags,
    queued: &HashSet<(i64, String)>,
    added: &mut KeywordChanges,
    removed: &mut KeywordChanges,
) {
    let had: Vec<&str> = keywords_in(before).collect();
    let waiting = |k: &str| queued.contains(&(message, k.to_ascii_lowercase()));
    for k in &now.keywords {
        if !had.iter().any(|h| h.eq_ignore_ascii_case(k)) && !waiting(k) {
            added.entry(k.clone()).or_default().push(message);
        }
    }
    for k in had {
        if !now.keywords.iter().any(|n| n.eq_ignore_ascii_case(k)) && !waiting(k) {
            removed.entry(k.to_string()).or_default().push(message);
        }
    }
}

/// Queue flag changes for messages that have server copies. Called by
/// bulk actions and tag changes inside their transaction. `add` and
/// `remove` are IMAP flags or keywords, not both at once; keywords are only
/// queued for copies in folders that take them.
pub(crate) fn queue_flags(
    conn: &Connection,
    ids: &[i64],
    add: &[&str],
    remove: &[&str],
) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let keywords = add.iter().chain(remove).any(|f| is_keyword(f));
    let rows: Vec<(String, i64)> = conn
        .prepare(
            "SELECT DISTINCT f.account_id, l.message_id FROM locations l JOIN folders f ON f.id = l.folder_id
             WHERE l.message_id IN (SELECT value FROM json_each(?1)) AND (f.takes_keywords = 1 OR NOT ?2)
             ORDER BY 1, 2",
        )?
        .query_map(params![ids_json(ids), keywords], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<std::result::Result<_, _>>()?;
    let mut by_account: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for (a, m) in rows {
        by_account.entry(a).or_default().push(m);
    }
    for (account, messages) in by_account {
        insert_op(
            conn,
            &account,
            &OpPayload::Flags {
                messages,
                add: add.iter().map(|s| s.to_string()).collect(),
                remove: remove.iter().map(|s| s.to_string()).collect(),
            },
        )?;
    }
    Ok(())
}

fn insert_op(conn: &Connection, account: &str, payload: &OpPayload) -> Result<i64> {
    let now = crate::time::now();
    conn.execute(
        "INSERT INTO pending_ops (account_id, kind, payload, state, created_at, updated_at)
         VALUES (?1, ?2, ?3, 'queued', ?4, ?4)",
        params![
            account,
            payload.kind(),
            serde_json::to_string(payload).expect("payload encodes"),
            now
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

fn row_to_op(r: &rusqlite::Row) -> rusqlite::Result<PendingOp> {
    let payload: String = r.get(2)?;
    let payload = serde_json::from_str(&payload).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(PendingOp {
        id: r.get(0)?,
        account_id: r.get(1)?,
        payload,
        state: OpState::from_db(&r.get::<_, String>(3)?),
        attempts: r.get::<_, i64>(4)? as u32,
        last_error: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

const OP_COLS: &str =
    "id, account_id, payload, state, attempts, last_error, created_at, updated_at";

/// Trash messages that are on no server and have only a cached copy.
fn trash_orphans(conn: &Connection) -> Result<u64> {
    Ok(conn.execute(
        "UPDATE messages SET trashed_at = ?1, trashed_reason = 'server'
         WHERE kept = 0 AND trashed_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM locations l WHERE l.message_id = messages.id)",
        [crate::time::now()],
    )? as u64)
}

fn network(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::Network, msg)
}

async fn uid_fetch(
    session: &mut Session,
    set: &str,
    query: &str,
    what: &str,
) -> Result<Vec<Fetch>> {
    cmd(what, async {
        session.uid_fetch(set, query).await?.try_collect().await
    })
    .await
}

async fn uid_store(session: &mut Session, uids: &[u32], query: &str) -> Result<()> {
    for chunk in uids.chunks(UID_CHUNK) {
        let set = uid_set(chunk);
        cmd("STORE", async {
            let _: Vec<Fetch> = session.uid_store(&set, query).await?.try_collect().await?;
            Ok(())
        })
        .await?;
    }
    Ok(())
}

async fn uid_expunge(session: &mut Session, uids: &[u32]) -> Result<()> {
    for chunk in uids.chunks(UID_CHUNK) {
        let set = uid_set(chunk);
        cmd("EXPUNGE", async {
            let _: Vec<u32> = session.uid_expunge(&set).await?.try_collect().await?;
            Ok(())
        })
        .await?;
    }
    Ok(())
}

pub(crate) async fn select(session: &mut Session, path: &str) -> Result<Mailbox> {
    cmd("SELECT", session.select(mutf7::encode(path))).await
}

/// Server abilities that change how commands are sent.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Caps {
    uidplus: bool,
    mv: bool,
    /// The server can say when a folder changes (RFC 2177).
    pub idle: bool,
}

/// Ask the server what it can do.
pub(crate) async fn caps(session: &mut Session) -> Result<Caps> {
    let caps = cmd("CAPABILITY", session.capabilities()).await?;
    Ok(Caps {
        uidplus: caps.has_str("UIDPLUS"),
        mv: caps.has_str("MOVE"),
        idle: caps.has_str("IDLE"),
    })
}

impl Core {
    fn faults(&self) -> Faults {
        self.faults
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    #[doc(hidden)]
    pub fn set_faults(&self, f: Faults) {
        *self.faults.lock().unwrap_or_else(|p| p.into_inner()) = f;
    }

    pub fn list_folders(&self, account: &str) -> Result<Vec<Folder>> {
        let conn = self.db().conn();
        load_account(&conn, account)?;
        let v = conn
            .prepare(
                "SELECT f.id, f.account_id, f.path, f.delimiter, f.role, f.selectable, f.last_sync, f.takes_keywords,
                        (SELECT count(*) FROM locations l WHERE l.folder_id = f.id)
                 FROM folders f WHERE f.account_id = ?1 AND f.role IS NOT 'lalia-settings'
                 ORDER BY f.path != 'INBOX', f.path",
            )?
            .query_map([account], |r| {
                Ok(Folder {
                    id: r.get(0)?,
                    account_id: r.get(1)?,
                    path: r.get(2)?,
                    delimiter: r.get(3)?,
                    role: r.get(4)?,
                    selectable: r.get(5)?,
                    last_sync: r.get(6)?,
                    takes_keywords: r.get(7)?,
                    messages: r.get::<_, i64>(8)? as u64,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    /// Queued, running and failed server changes (all accounts, or one).
    pub fn list_pending_ops(&self, account: Option<&str>) -> Result<Vec<PendingOp>> {
        let conn = self.db().conn();
        let v = conn
            .prepare(&format!(
                "SELECT {OP_COLS} FROM pending_ops WHERE state != 'done' AND (?1 IS NULL OR account_id = ?1) ORDER BY id"
            ))?
            .query_map([account], row_to_op)?
            .collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    /// Put failed changes back in the queue.
    pub fn retry_pending_ops(&self, account: Option<&str>) -> Result<u64> {
        Ok(self.db().conn().execute(
            "UPDATE pending_ops SET state = 'queued', updated_at = ?2
             WHERE state = 'failed' AND (?1 IS NULL OR account_id = ?1)",
            params![account, crate::time::now()],
        )? as u64)
    }

    /// Drop a queued or failed change. Nothing local is undone: a message
    /// that was to be deleted from the server stays on it, and its kept
    /// copy stays kept.
    pub fn cancel_pending_op(&self, id: i64) -> Result<()> {
        let n = self.db().conn().execute(
            "DELETE FROM pending_ops WHERE id = ?1 AND state IN ('queued', 'failed')",
            [id],
        )?;
        if n == 0 {
            return Err(Error::not_found(format!("queued change {id}")));
        }
        Ok(())
    }

    /// Connect and log in, to check an account's settings. Returns the
    /// number of folders.
    pub async fn test_account(&self, id: &str) -> Result<u64> {
        let account = self.get_account(id)?;
        let mut session = self.open_session(&account).await?;
        let names: Vec<async_imap::types::Name> = cmd("LIST", async {
            session.list(Some(""), Some("*")).await?.try_collect().await
        })
        .await?;
        let _ = cmd("LOGOUT", session.logout()).await;
        Ok(names.len() as u64)
    }

    pub(crate) async fn open_session(&self, account: &Account) -> Result<Session> {
        let server = account.imap.as_ref().ok_or_else(|| {
            Error::invalid(format!("account {} has no IMAP server", account.name))
        })?;
        let creds = self.credentials(account)?;
        imap::connect(server, account.tls_pin.as_deref(), &creds).await
    }

    /// Sync every account with an IMAP server.
    pub async fn sync_all(&self) -> Result<Vec<Result<SyncReport>>> {
        let ids: Vec<String> = {
            let conn = self.db().conn();
            conn.prepare("SELECT id FROM accounts WHERE imap_host IS NOT NULL ORDER BY id")?
                .query_map([], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?
        };
        let mut out = Vec::new();
        for id in ids {
            out.push(self.sync_account(&id).await);
        }
        Ok(out)
    }

    /// The accounts whose automatic check is due at `now`: those with an
    /// IMAP server that are checked automatically and were last checked
    /// their interval ago or longer, or never. At `startup` (the app has
    /// just been opened) all that are checked automatically are due.
    pub fn accounts_due(&self, now: i64, startup: bool) -> Result<Vec<String>> {
        let conn = self.db().conn();
        let ids = conn
            .prepare(
                "SELECT id FROM accounts
                 WHERE imap_host IS NOT NULL AND check_automatically = 1
                   AND (?2 OR last_check IS NULL OR last_check + check_interval_minutes * 60 <= ?1)
                 ORDER BY id",
            )?
            .query_map(params![now, startup], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(ids)
    }

    /// Sync the accounts whose automatic check is due (see
    /// [`Core::accounts_due`]). Waits for a sync that is running, and then
    /// leaves out what that sync has just checked.
    pub async fn sync_due(&self, startup: bool) -> Result<Vec<(String, Result<SyncReport>)>> {
        let _turn = self.sync_turn.lock().await;
        let mut out = Vec::new();
        for id in self.accounts_due(crate::time::now(), startup)? {
            let r = self.sync_account_now(&id).await;
            out.push((id, r));
        }
        Ok(out)
    }

    /// Sync one account: replay queued changes, then bring every folder up
    /// to date. Progress is committed in batches, so an interrupted sync
    /// continues where it stopped. Waits for a sync that is running.
    pub async fn sync_account(&self, id: &str) -> Result<SyncReport> {
        let _turn = self.sync_turn.lock().await;
        self.sync_account_now(id).await
    }

    /// The sync itself; the caller holds the turn.
    async fn sync_account_now(&self, id: &str) -> Result<SyncReport> {
        let r = self.sync_account_inner(id).await;
        // Also after a failure: a server that is down is asked again at
        // the account's next turn, not at once.
        self.checked(id)?;
        r
    }

    /// Note that the account has been checked now.
    pub(crate) fn checked(&self, id: &str) -> Result<()> {
        self.db().conn().execute(
            "UPDATE accounts SET last_check = ?2 WHERE id = ?1",
            params![id, crate::time::now()],
        )?;
        Ok(())
    }

    async fn sync_account_inner(&self, id: &str) -> Result<SyncReport> {
        let account = self.get_account(id)?;
        let mut session = self.open_session(&account).await?;
        let caps = caps(&mut session).await?;
        let synced = self
            .sync_on(&mut session, &account, caps, Cover::All)
            .await?;
        let _ = cmd("LOGOUT", session.logout()).await;
        Ok(synced.report)
    }

    /// The Inbox of an account, once its folders are known: id and path.
    pub(crate) fn inbox_of(&self, account: &str) -> Result<Option<(i64, String)>> {
        Ok(self
            .db()
            .conn()
            .query_row(
                "SELECT id, path FROM folders
                 WHERE account_id = ?1 AND role = 'inbox' AND selectable = 1 ORDER BY id LIMIT 1",
                [account],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// A folder as the last sync of it left it here, to compare with what a
    /// SELECT says now.
    pub(crate) fn known_mark(&self, folder_id: i64) -> Result<Option<FolderMark>> {
        Ok(self
            .db()
            .conn()
            .query_row(
                "SELECT uidvalidity, uidnext, (SELECT count(*) FROM locations WHERE folder_id = folders.id)
                 FROM folders WHERE id = ?1 AND last_sync IS NOT NULL",
                [folder_id],
                |r| {
                    Ok(FolderMark {
                        uid_validity: r.get::<_, Option<i64>>(0)?.map(|n| n as u32),
                        uid_next: r.get::<_, Option<i64>>(1)?.map(|n| n as u32),
                        exists: r.get::<_, i64>(2)? as u32,
                    })
                },
            )
            .optional()?)
    }

    /// Whether flag changes, and whether other changes, wait to be sent to
    /// the account's server.
    pub(crate) fn queued(&self, account: &str) -> Result<(bool, bool)> {
        Ok(self.db().conn().query_row(
            "SELECT coalesce(max(kind = 'flag'), 0), coalesce(max(kind != 'flag'), 0)
             FROM pending_ops WHERE account_id = ?1 AND state IN ('queued', 'running')",
            [account],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    /// Send the queued flag changes on an open connection. The caller
    /// holds the turn.
    pub(crate) async fn send_flags(
        &self,
        session: &mut Session,
        account: &Account,
        caps: Caps,
    ) -> Result<SyncReport> {
        let mut report = SyncReport {
            account_id: account.id.clone(),
            ..Default::default()
        };
        self.replay(session, account, caps, true, &mut report)
            .await?;
        Ok(report)
    }

    /// A sync on an open connection: replay queued changes, then bring the
    /// folders it covers up to date. The caller holds the turn.
    pub(crate) async fn sync_on(
        &self,
        session: &mut Session,
        account: &Account,
        caps: Caps,
        cover: Cover,
    ) -> Result<Synced> {
        let mut report = SyncReport {
            account_id: account.id.clone(),
            ..Default::default()
        };
        let mut arrived = Arrived::default();
        let mut inbox = None;
        let mut full = cover == Cover::All;
        // The folder that is already done when the others follow.
        let mut done = None;
        if !full {
            match self.inbox_of(&account.id)? {
                Some((folder_id, path)) => {
                    // Only flag changes: a move needs the sync of the folder
                    // it goes to.
                    self.replay(session, account, caps, true, &mut report)
                        .await?;
                    match self
                        .sync_folder(session, folder_id, &path, &mut report, &mut arrived)
                        .await
                    {
                        Ok(mark) => {
                            inbox = Some(mark);
                            done = Some(folder_id);
                            full = report.removed_locations > 0 || report.linked > 0;
                        }
                        Err(e) if e.kind == ErrorKind::Network => return Err(e),
                        // The check of every folder says what is wrong.
                        Err(_) => full = true,
                    }
                }
                // Not synced yet: the folders are not known.
                None => full = true,
            }
        }
        if full {
            self.replay(session, account, caps, false, &mut report)
                .await?;
            let folders = self.refresh_folders(session, account, &mut report).await?;
            for (folder_id, path) in folders {
                if done == Some(folder_id) {
                    continue;
                }
                match self
                    .sync_folder(session, folder_id, &path, &mut report, &mut arrived)
                    .await
                {
                    Ok(mark) => {
                        if path.eq_ignore_ascii_case("INBOX") {
                            inbox = Some(mark);
                        }
                    }
                    Err(e) if e.kind == ErrorKind::Network => return Err(e),
                    Err(e) => report.folder_errors.push(FolderError {
                        folder: path,
                        kind: e.kind.to_string(),
                        message: e.message,
                    }),
                }
            }
        }
        {
            let mut conn = self.db().conn();
            let tx = conn.transaction()?;
            crate::rules::follow_junk_folders(&tx, &arrived.moved)?;
            tx.commit()?;
        }
        // What filters did to the new mail (its tags) goes to the server
        // now rather than at the next sync. Only flag changes: moves need a
        // folder sync after them.
        self.replay(session, account, caps, true, &mut report)
            .await?;
        if full {
            if self.device_sync_status()?.account.as_deref() == Some(account.id.as_str()) {
                match self.device_sync_on(session).await {
                    Ok(r) => report.device_sync = Some(r),
                    Err(e) => report.device_sync_error = Some(e.to_string()),
                }
            }
            // Only now is it known that mail in no folder is on no server.
            let conn = self.db().conn();
            report.trashed += trash_orphans(&conn)?;
            conn.execute(
                "DELETE FROM pending_ops WHERE state = 'done' AND updated_at < ?1",
                [crate::time::now() - 7 * 86_400],
            )?;
        }
        if arrived.any {
            self.harvest_addresses()?;
        }
        if account.notify_new_mail {
            report.new_mail = self.new_mail(&arrived.announce)?;
        }
        Ok(Synced {
            report,
            inbox,
            full,
        })
    }

    /// Which of the messages a sync brought in are worth announcing: the
    /// unread ones that the user did not send and that did not go into the
    /// Junk box or a box with the announcement turned off.
    fn new_mail(&self, ids: &[i64]) -> Result<NewMail> {
        if ids.is_empty() {
            return Ok(NewMail::default());
        }
        let own = self.own_addresses()?;
        let conn = self.db().conn();
        let silenced = crate::boxes::silenced(&conn, ids)?;
        let mut st = conn.prepare(
            "SELECT id, from_name, from_addr, subject FROM messages
             WHERE id IN (SELECT value FROM json_each(?1))
               AND is_read = 0 AND is_draft = 0 AND trashed_at IS NULL
             ORDER BY date DESC, id DESC",
        )?;
        let rows = st.query_map([ids_json(ids)], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut out = NewMail::default();
        for row in rows {
            let (id, name, addr, subject) = row?;
            if silenced.contains(&id) || own.contains(&addr.to_lowercase()) {
                continue;
            }
            out.count += 1;
            if out.messages.len() < NEW_MAIL_SHOWN {
                out.messages.push(NewMailMessage {
                    id,
                    from: if name.trim().is_empty() { addr } else { name },
                    subject,
                });
            }
        }
        Ok(out)
    }

    /// LIST the folders and update the table. Returns the selectable ones.
    async fn refresh_folders(
        &self,
        session: &mut Session,
        account: &Account,
        report: &mut SyncReport,
    ) -> Result<Vec<(i64, String)>> {
        let names: Vec<async_imap::types::Name> = cmd("LIST", async {
            session.list(Some(""), Some("*")).await?.try_collect().await
        })
        .await?;
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let mut seen = HashSet::new();
        // Without the folder names a server may leave unsaid what its
        // folders are for; then the usual names say it, for the roles the
        // server gave to no folder.
        let said: HashSet<&'static str> = names
            .iter()
            .filter_map(|n| role_of(n.name(), n.attributes()))
            .collect();
        for n in &names {
            let path = mutf7::decode(n.name()).unwrap_or_else(|| n.name().to_string());
            // The folder that carries settings between devices is not mail:
            // it is kept in the table with its own role, never synced as a
            // folder, and never offered as a place to move mail to.
            let settings = crate::device_sync::is_settings_folder(&path, n.delimiter());
            let role = if settings {
                Some(crate::device_sync::FOLDER_ROLE)
            } else {
                role_of(&path, n.attributes()).or_else(|| {
                    role_by_name(last_part(&path, n.delimiter()))
                        .filter(|r| *r != "inbox" && !said.contains(r))
                })
            };
            let selectable = !settings
                && !n.attributes().iter().any(|a| {
                    matches!(a, NameAttribute::NoSelect)
                        || matches!(a, NameAttribute::Extension(e) if e.eq_ignore_ascii_case("\\NonExistent"))
                });
            tx.execute(
                "INSERT INTO folders (account_id, path, delimiter, role, selectable) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (account_id, path) DO UPDATE SET delimiter = excluded.delimiter,
                     role = excluded.role, selectable = excluded.selectable",
                params![account.id, path, n.delimiter(), role, selectable],
            )?;
            if settings {
                // Synced as mail by an older version: those copies go.
                report.removed_locations += tx.execute(
                    "DELETE FROM locations WHERE folder_id = (SELECT id FROM folders WHERE account_id = ?1 AND path = ?2)",
                    params![account.id, path],
                )? as u64;
            }
            seen.insert(path);
        }
        let known: Vec<(i64, String, bool)> = tx
            .prepare("SELECT id, path, selectable FROM folders WHERE account_id = ?1")?
            .query_map([&account.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<_, _>>()?;
        let mut out = Vec::new();
        for (id, path, selectable) in known {
            if !seen.contains(&path) {
                // Gone from the server; its locations go with it.
                report.removed_locations +=
                    tx.execute("DELETE FROM locations WHERE folder_id = ?1", [id])? as u64;
                tx.execute("DELETE FROM folders WHERE id = ?1", [id])?;
            } else if selectable {
                out.push((id, path));
            }
        }
        tx.commit()?;
        report.folders = out.len() as u64;
        Ok(out)
    }

    async fn sync_folder(
        &self,
        session: &mut Session,
        folder_id: i64,
        path: &str,
        report: &mut SyncReport,
        arrived: &mut Arrived,
    ) -> Result<FolderMark> {
        let mb = select(session, path).await?;
        let uidvalidity = mb.uid_validity.map(i64::from);
        // A server that does not say which flags can be kept keeps them all.
        let takes_keywords =
            mb.permanent_flags.is_empty() || mb.permanent_flags.contains(&Flag::MayCreate);
        let announce;
        // A new UIDVALIDITY means the old UIDs mean nothing.
        {
            let conn = self.db().conn();
            let (old, synced_before, role, delimiter): (
                Option<i64>,
                bool,
                Option<String>,
                Option<String>,
            ) = conn.query_row(
                "SELECT uidvalidity, last_sync IS NOT NULL, role, delimiter FROM folders WHERE id = ?1",
                [folder_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            // The first sync of a folder brings in mail that is old news.
            announce = synced_before && !quiet_folder(role.as_deref(), path, delimiter.as_deref());
            if old.is_some() && old != uidvalidity {
                report.removed_locations +=
                    conn.execute("DELETE FROM locations WHERE folder_id = ?1", [folder_id])? as u64;
            }
            conn.execute(
                "UPDATE folders SET uidvalidity = ?2, takes_keywords = ?3 WHERE id = ?1",
                params![folder_id, uidvalidity, takes_keywords],
            )?;
        }
        let server: Vec<Fetch> = if mb.exists == 0 {
            Vec::new()
        } else {
            uid_fetch(session, "1:*", "(UID FLAGS RFC822.SIZE)", "FETCH").await?
        };
        let mut on_server: HashMap<u32, (ServerFlags, u64)> = HashMap::new();
        for f in &server {
            if let Some(uid) = f.uid {
                on_server.insert(
                    uid,
                    (ServerFlags::from_fetch(f), u64::from(f.size.unwrap_or(0))),
                );
            }
        }
        // Compare with what we know.
        let new_uids: Vec<(u32, u64)> = {
            let mut conn = self.db().conn();
            let local: HashMap<u32, (i64, Option<String>)> = conn
                .prepare("SELECT uid, message_id, flags FROM locations WHERE folder_id = ?1")?
                .query_map([folder_id], |r| {
                    Ok((r.get::<_, i64>(0)? as u32, (r.get(1)?, r.get(2)?)))
                })?
                .collect::<std::result::Result<_, _>>()?;
            let tx = conn.transaction()?;
            let queued = queued_keywords(&tx)?;
            let (mut added, mut removed) = (KeywordChanges::new(), KeywordChanges::new());
            for (uid, (message, flags)) in &local {
                match on_server.get(uid) {
                    None => {
                        tx.prepare_cached(
                            "DELETE FROM locations WHERE folder_id = ?1 AND uid = ?2",
                        )?
                        .execute(params![folder_id, uid])?;
                        report.removed_locations += 1;
                        arrived.moved.push(*message);
                    }
                    Some((sf, _)) => {
                        let text = sf.text();
                        if flags.as_deref() != Some(text.as_str()) {
                            let before = flags.as_deref().unwrap_or_default();
                            // A change made here and sent shows on the
                            // server now, and changes nothing here. Nor do
                            // the keywords servers set for themselves.
                            let shown = |k: &&str| !tags::is_system_keyword(k);
                            let changed = apply_server_flags(&tx, *message, sf)?
                                || !keywords_in(before).filter(shown).eq(sf
                                    .keywords
                                    .iter()
                                    .map(String::as_str)
                                    .filter(shown));
                            note_keywords(*message, before, sf, &queued, &mut added, &mut removed);
                            tx.prepare_cached(
                                "UPDATE locations SET flags = ?3 WHERE folder_id = ?1 AND uid = ?2",
                            )?
                            .execute(params![folder_id, uid, text])?;
                            report.flag_updates += u64::from(changed);
                        }
                    }
                }
            }
            tags::changed_on_server(&tx, &added, &removed)?;
            tx.commit()?;
            let mut v: Vec<(u32, u64)> = on_server
                .iter()
                .filter(|(uid, _)| !local.contains_key(uid))
                .map(|(uid, (_, size))| (*uid, *size))
                .collect();
            v.sort_unstable();
            v
        };
        // Download the new ones in batches, committing each.
        let mut batch: Vec<u32> = Vec::new();
        let mut batch_bytes = 0u64;
        for (i, (uid, size)) in new_uids.iter().enumerate() {
            batch.push(*uid);
            batch_bytes += size;
            let last = i + 1 == new_uids.len();
            if batch.len() >= BATCH_MESSAGES || batch_bytes >= BATCH_BYTES || last {
                let (new, linked) = self
                    .download_batch(session, folder_id, &batch, report)
                    .await?;
                arrived.moved.extend(linked);
                arrived.any |= !new.is_empty();
                if announce {
                    arrived.announce.extend(new);
                }
                batch.clear();
                batch_bytes = 0;
            }
        }
        self.db().conn().execute(
            "UPDATE folders SET uidnext = ?2, last_sync = ?3 WHERE id = ?1",
            params![folder_id, mb.uid_next.map(i64::from), crate::time::now()],
        )?;
        Ok(FolderMark::of(&mb))
    }

    /// Download messages and add them. Returns those not known before, and
    /// those that were.
    async fn download_batch(
        &self,
        session: &mut Session,
        folder_id: i64,
        uids: &[u32],
        report: &mut SyncReport,
    ) -> Result<(Vec<i64>, Vec<i64>)> {
        let fetched = uid_fetch(
            session,
            &uid_set(uids),
            "(UID FLAGS INTERNALDATE BODY.PEEK[])",
            "FETCH",
        )
        .await?;
        let mut conn = self.db().conn();
        let tx = conn.transaction()?;
        let mut batch_new = Vec::new();
        let mut linked = Vec::new();
        let queued = queued_keywords(&tx)?;
        let (mut keywords, mut none) = (KeywordChanges::new(), KeywordChanges::new());
        let mut pending = crate::store::PendingSync::default();
        for f in &fetched {
            let (Some(uid), Some(body)) = (f.uid, f.body()) else {
                continue;
            };
            let raw = canonicalize(body);
            let sf = ServerFlags::from_fetch(f);
            let added = add_message(
                &tx,
                self.store(),
                &mut pending,
                NewMessage {
                    raw: &raw,
                    flags: sf.flags,
                    keywords: &sf.keywords,
                    received: f.internal_date().map(|d| d.timestamp()),
                    kept: false,
                },
            )?;
            let id = added.id();
            match added {
                Added::New(_) => {
                    report.new_messages += 1;
                    batch_new.push(id);
                }
                Added::Existing(_) => {
                    report.linked += 1;
                    linked.push(id);
                    apply_server_flags(&tx, id, &sf)?;
                    // A copy not seen before: its keywords are added, and
                    // what it lacks says nothing.
                    note_keywords(id, "", &sf, &queued, &mut keywords, &mut none);
                    report.restored += tx.execute(
                        "UPDATE messages SET trashed_at = NULL, trashed_reason = NULL
                         WHERE id = ?1 AND trashed_reason = 'server'",
                        [id],
                    )? as u64;
                }
            }
            tx.prepare_cached(
                "INSERT OR REPLACE INTO locations (message_id, folder_id, uid, flags) VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![id, folder_id, uid, sf.text()])?;
        }
        tags::changed_on_server(&tx, &keywords, &none)?;
        tags::from_keywords(&tx, &batch_new)?;
        crate::rules::apply(&tx, Some(&batch_new), None)?;
        pending.sync()?;
        tx.commit()?;
        drop(conn);
        // See Db::optimize: a first sync can bring in a lot of mail.
        self.db().optimize()?;
        Ok((batch_new, linked))
    }

    // ----- Replaying queued changes -----

    async fn replay(
        &self,
        session: &mut Session,
        account: &Account,
        caps: Caps,
        flags_only: bool,
        report: &mut SyncReport,
    ) -> Result<()> {
        let ops: Vec<PendingOp> = {
            let conn = self.db().conn();
            conn.prepare(&format!(
                "SELECT {OP_COLS} FROM pending_ops WHERE account_id = ?1 AND state IN ('queued', 'running')
                   AND (kind = 'flag' OR NOT ?2) ORDER BY id"
            ))?
            .query_map(params![account.id, flags_only], row_to_op)?
            .collect::<std::result::Result<_, _>>()?
        };
        for op in ops {
            self.set_op_state(op.id, "running", None, false)?;
            let r = match &op.payload {
                OpPayload::Flags {
                    messages,
                    add,
                    remove,
                } => {
                    self.replay_flags(session, account, messages, add, remove)
                        .await
                }
                OpPayload::Delete { copies } => {
                    self.replay_delete(session, account, op.id, copies, caps)
                        .await
                }
                OpPayload::Move { copies, to } => {
                    self.replay_move(session, account, copies, to, caps).await
                }
                OpPayload::Upload { .. } => self.replay_upload(session, account, &op).await,
            };
            match r {
                Ok(()) => {
                    self.set_op_state(op.id, "done", None, false)?;
                    report.ops_done += 1;
                }
                Err(e) if e.kind == ErrorKind::Network => {
                    self.set_op_state(op.id, "queued", Some(&e.to_string()), true)?;
                    return Err(e);
                }
                Err(e) => {
                    self.set_op_state(op.id, "failed", Some(&e.to_string()), true)?;
                    report.ops_failed += 1;
                }
            }
        }
        Ok(())
    }

    fn set_op_state(&self, id: i64, state: &str, error: Option<&str>, attempt: bool) -> Result<()> {
        self.db().conn().execute(
            "UPDATE pending_ops SET state = ?2, last_error = ?3, attempts = attempts + ?4, updated_at = ?5 WHERE id = ?1",
            params![id, state, error, attempt as i64, crate::time::now()],
        )?;
        Ok(())
    }

    fn save_payload(&self, id: i64, payload: &OpPayload) -> Result<()> {
        self.db().conn().execute(
            "UPDATE pending_ops SET payload = ?2, updated_at = ?3 WHERE id = ?1",
            params![
                id,
                serde_json::to_string(payload).expect("payload encodes"),
                crate::time::now()
            ],
        )?;
        Ok(())
    }

    fn folder_id(&self, account: &str, path: &str) -> Result<i64> {
        self.db()
            .conn()
            .query_row(
                "SELECT id FROM folders WHERE account_id = ?1 AND path = ?2",
                params![account, path],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::not_found(format!("folder {path}")))
    }

    async fn replay_flags(
        &self,
        session: &mut Session,
        account: &Account,
        messages: &[i64],
        add: &[String],
        remove: &[String],
    ) -> Result<()> {
        let keywords = add.iter().chain(remove).any(|f| is_keyword(f));
        let by_folder: BTreeMap<String, Vec<u32>> = {
            let conn = self.db().conn();
            let rows: Vec<(String, u32)> = conn
                .prepare(
                    "SELECT f.path, l.uid FROM locations l JOIN folders f ON f.id = l.folder_id
                     WHERE f.account_id = ?1 AND l.message_id IN (SELECT value FROM json_each(?2))
                       AND (f.takes_keywords = 1 OR NOT ?3) ORDER BY l.uid",
                )?
                .query_map(params![account.id, ids_json(messages), keywords], |r| {
                    Ok((r.get(0)?, r.get::<_, i64>(1)? as u32))
                })?
                .collect::<std::result::Result<_, _>>()?;
            let mut m: BTreeMap<String, Vec<u32>> = BTreeMap::new();
            for (p, u) in rows {
                m.entry(p).or_default().push(u);
            }
            m
        };
        for (path, uids) in by_folder {
            select(session, &path).await?;
            if !add.is_empty() {
                uid_store(
                    session,
                    &uids,
                    &format!("+FLAGS.SILENT ({})", add.join(" ")),
                )
                .await?;
            }
            if !remove.is_empty() {
                uid_store(
                    session,
                    &uids,
                    &format!("-FLAGS.SILENT ({})", remove.join(" ")),
                )
                .await?;
            }
        }
        Ok(())
    }

    /// The message has a kept copy whose bytes match its hash.
    fn verified_kept(&self, message: i64) -> bool {
        let row: Option<(Option<String>, bool)> = self
            .db()
            .conn()
            .query_row(
                "SELECT hash, kept FROM messages WHERE id = ?1",
                [message],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        match row {
            Some((Some(hash), true)) => self.store().verify(&hash).is_ok(),
            _ => false,
        }
    }

    async fn replay_delete(
        &self,
        session: &mut Session,
        account: &Account,
        op_id: i64,
        copies: &[ServerCopy],
        caps: Caps,
    ) -> Result<()> {
        let mut unverified = Vec::new();
        let mut by_folder: BTreeMap<String, Vec<&ServerCopy>> = BTreeMap::new();
        for c in copies {
            if self.verified_kept(c.message) {
                by_folder.entry(c.folder.clone()).or_default().push(c);
            } else {
                unverified.push(c.clone());
            }
        }
        for (path, items) in by_folder {
            let mb = select(session, &path).await?;
            // Copies recorded under another UIDVALIDITY are not touched;
            // the folder sync finds them again under their new UIDs.
            let uids: Vec<u32> = items
                .iter()
                .filter(|c| mb.uid_validity == Some(c.uidvalidity))
                .map(|c| c.uid)
                .collect();
            if uids.is_empty() {
                continue;
            }
            uid_store(session, &uids, "+FLAGS.SILENT (\\Deleted)").await?;
            if caps.uidplus {
                uid_expunge(session, &uids).await?;
            }
            let folder_id = self.folder_id(&account.id, &path)?;
            let conn = self.db().conn();
            for uid in &uids {
                conn.execute(
                    "DELETE FROM locations WHERE folder_id = ?1 AND uid = ?2",
                    params![folder_id, uid],
                )?;
            }
        }
        if !unverified.is_empty() {
            let n = unverified.len();
            self.save_payload(op_id, &OpPayload::Delete { copies: unverified })?;
            return Err(Error::new(
                ErrorKind::Integrity,
                format!("{n} server copies kept: the local copy could not be verified"),
            ));
        }
        Ok(())
    }

    async fn replay_move(
        &self,
        session: &mut Session,
        account: &Account,
        copies: &[ServerCopy],
        to: &str,
        caps: Caps,
    ) -> Result<()> {
        let mut by_folder: BTreeMap<String, Vec<&ServerCopy>> = BTreeMap::new();
        for c in copies {
            by_folder.entry(c.folder.clone()).or_default().push(c);
        }
        let to_enc = mutf7::encode(to);
        for (path, items) in by_folder {
            let mb = select(session, &path).await?;
            let uids: Vec<u32> = items
                .iter()
                .filter(|c| mb.uid_validity == Some(c.uidvalidity))
                .map(|c| c.uid)
                .collect();
            for chunk in uids.chunks(UID_CHUNK) {
                let set = uid_set(chunk);
                if caps.mv {
                    cmd("MOVE", session.uid_mv(&set, &to_enc)).await?;
                } else {
                    cmd("COPY", session.uid_copy(&set, &to_enc)).await?;
                    uid_store(session, chunk, "+FLAGS.SILENT (\\Deleted)").await?;
                    if caps.uidplus {
                        uid_expunge(session, chunk).await?;
                    }
                }
            }
            // The copies in the target folder are linked by the folder
            // sync that follows.
            let folder_id = self.folder_id(&account.id, &path)?;
            let conn = self.db().conn();
            for uid in &uids {
                conn.execute(
                    "DELETE FROM locations WHERE folder_id = ?1 AND uid = ?2",
                    params![folder_id, uid],
                )?;
            }
        }
        Ok(())
    }

    /// Look for an uploaded message among UIDs from `from` on, by size and
    /// then by hash.
    async fn find_uploaded(
        &self,
        session: &mut Session,
        from: u32,
        hash: &str,
        size: u64,
    ) -> Result<Option<(u32, ServerFlags)>> {
        cmd("NOOP", session.noop()).await?;
        let list = uid_fetch(session, &format!("{from}:*"), "(UID RFC822.SIZE)", "FETCH").await?;
        let candidates: Vec<u32> = list
            .iter()
            .filter(|f| f.uid.is_some_and(|u| u >= from) && u64::from(f.size.unwrap_or(0)) == size)
            .filter_map(|f| f.uid)
            .collect();
        if candidates.is_empty() {
            return Ok(None);
        }
        let bodies = uid_fetch(
            session,
            &uid_set(&candidates),
            "(UID FLAGS BODY.PEEK[])",
            "FETCH",
        )
        .await?;
        Ok(bodies.iter().find_map(|f| {
            let body = f.body()?;
            let uid = f.uid?;
            (hash_bytes(&canonicalize(body)) == hash).then(|| (uid, ServerFlags::from_fetch(f)))
        }))
    }

    async fn replay_upload(
        &self,
        session: &mut Session,
        account: &Account,
        op: &PendingOp,
    ) -> Result<()> {
        let OpPayload::Upload {
            message,
            hash,
            folder,
            unkeep,
            uid_next,
        } = op.payload.clone()
        else {
            unreachable!("upload op")
        };
        let folder_id = self.folder_id(&account.id, &folder)?;
        let raw = self.store().get(&hash)?;
        if hash_bytes(&raw) != hash {
            return Err(Error::new(
                ErrorKind::Integrity,
                "the local copy does not match its hash",
            ));
        }
        let size = raw.len() as u64;
        let mb = select(session, &folder).await?;
        let takes_keywords =
            mb.permanent_flags.is_empty() || mb.permanent_flags.contains(&Flag::MayCreate);
        // An earlier attempt may have reached the server before the
        // connection broke.
        let mut found = match uid_next {
            Some(from) => self.find_uploaded(session, from, &hash, size).await?,
            None => None,
        };
        if found.is_none() {
            let from = mb.uid_next.unwrap_or(1);
            self.save_payload(
                op.id,
                &OpPayload::Upload {
                    message,
                    hash: hash.clone(),
                    folder: folder.clone(),
                    unkeep,
                    uid_next: Some(from),
                },
            )?;
            let flags = {
                let conn = self.db().conn();
                let (seen, flagged, answered, draft): (bool, bool, bool, bool) = conn.query_row(
                    "SELECT is_read, is_flagged, is_answered, is_draft FROM messages WHERE id = ?1",
                    [message],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )?;
                ServerFlags {
                    flags: Flags {
                        seen,
                        flagged,
                        answered,
                        draft,
                    },
                    keywords: if takes_keywords {
                        conn.prepare(
                            "SELECT t.keyword FROM message_tags mt JOIN tags t ON t.id = mt.tag_id
                             WHERE mt.message_id = ?1 ORDER BY t.keyword",
                        )?
                        .query_map([message], |r| r.get(0))?
                        .collect::<std::result::Result<_, _>>()?
                    } else {
                        Vec::new()
                    },
                }
                .text()
            };
            cmd(
                "APPEND",
                session.append(
                    mutf7::encode(&folder),
                    Some(&format!("({flags})")),
                    None,
                    &raw,
                ),
            )
            .await?;
            if self.faults().fail_after_append {
                return Err(network("injected fault after APPEND"));
            }
            found = self.find_uploaded(session, from, &hash, size).await?;
        }
        let Some((uid, sf)) = found else {
            return Err(Error::new(
                ErrorKind::Integrity,
                "the uploaded message was not found on the server; the local copy is kept",
            ));
        };
        let conn = self.db().conn();
        conn.execute(
            "INSERT OR REPLACE INTO locations (message_id, folder_id, uid, flags) VALUES (?1, ?2, ?3, ?4)",
            params![message, folder_id, uid, sf.text()],
        )?;
        if unkeep {
            conn.execute("UPDATE messages SET kept = 0 WHERE id = ?1", [message])?;
        }
        Ok(())
    }

    // ----- Queueing moves -----

    fn query_ids(&self, query_text: &str, scope: &Scope) -> Result<Vec<i64>> {
        let q = query::parse(query_text)?;
        if q.group.is_some() || q.sort.is_some() {
            return Err(Error::invalid("group: and sort: do not apply here"));
        }
        self.matching_ids_in(&q, scope)
    }

    /// Server copies of the given messages, all accounts.
    fn server_copies(conn: &Connection, ids: &[i64]) -> Result<Vec<(String, ServerCopy)>> {
        Ok(conn
            .prepare(
                "SELECT f.account_id, l.message_id, f.path, l.uid, f.uidvalidity
                 FROM locations l JOIN folders f ON f.id = l.folder_id
                 WHERE l.message_id IN (SELECT value FROM json_each(?1)) ORDER BY f.account_id, l.message_id",
            )?
            .query_map([ids_json(ids)], |r| {
                Ok((
                    r.get(0)?,
                    ServerCopy {
                        message: r.get(1)?,
                        folder: r.get(2)?,
                        uid: r.get::<_, i64>(3)? as u32,
                        uidvalidity: r.get::<_, Option<i64>>(4)?.unwrap_or(0) as u32,
                    },
                ))
            })?
            .collect::<std::result::Result<_, _>>()?)
    }

    fn queue_deletions(&self, conn: &Connection, copies: Vec<(String, ServerCopy)>) -> Result<()> {
        let mut by_account: BTreeMap<String, Vec<ServerCopy>> = BTreeMap::new();
        for (a, c) in copies {
            by_account.entry(a).or_default().push(c);
        }
        for (account, copies) in by_account {
            insert_op(conn, &account, &OpPayload::Delete { copies })?;
        }
        Ok(())
    }

    /// Keep the matching messages on this device and remove them from the
    /// server. Each message's stored copy is verified and marked kept now;
    /// the server copies are deleted at the next sync, after verifying
    /// again.
    pub fn move_to_device(
        &self,
        query_text: &str,
        scope: &Scope,
        dry_run: bool,
    ) -> Result<MoveReport> {
        let ids = self.query_ids(query_text, scope)?;
        let mut report = MoveReport {
            dry_run,
            matched: ids.len() as u64,
            ..Default::default()
        };
        let mut conn = self.db().conn();
        let copies = Self::server_copies(&conn, &ids)?;
        let on_server: HashSet<i64> = copies.iter().map(|c| c.1.message).collect();
        let rows: Vec<(i64, Option<String>, i64)> = conn
            .prepare(
                "SELECT id, hash, size FROM messages WHERE id IN (SELECT value FROM json_each(?1))",
            )?
            .query_map([ids_json(&ids)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<_, _>>()?;
        let mut ok = Vec::new();
        for (id, hash, size) in rows {
            if !on_server.contains(&id) {
                report.unchanged += 1;
                continue;
            }
            match hash {
                Some(h) if self.store().verify(&h).is_ok() => {
                    ok.push(id);
                    report.bytes += size.max(0) as u64;
                }
                _ => report.not_verified += 1,
            }
        }
        let ok_set: HashSet<i64> = ok.iter().copied().collect();
        let copies: Vec<(String, ServerCopy)> = copies
            .into_iter()
            .filter(|c| ok_set.contains(&c.1.message))
            .collect();
        report.messages = ok.len() as u64;
        report.server_copies = copies.len() as u64;
        if dry_run || ok.is_empty() {
            return Ok(report);
        }
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE messages SET kept = 1 WHERE id IN (SELECT value FROM json_each(?1))",
            [ids_json(&ok)],
        )?;
        self.queue_deletions(&tx, copies)?;
        tx.commit()?;
        Ok(report)
    }

    /// Delete the matching messages from the server. Their local copies
    /// are kept and go to the trash, so they can be restored until the
    /// trash is emptied.
    pub fn delete_from_server(
        &self,
        query_text: &str,
        scope: &Scope,
        dry_run: bool,
    ) -> Result<MoveReport> {
        let ids = self.query_ids(query_text, scope)?;
        let mut report = MoveReport {
            dry_run,
            matched: ids.len() as u64,
            ..Default::default()
        };
        let mut conn = self.db().conn();
        let copies = Self::server_copies(&conn, &ids)?;
        let on_server: HashSet<i64> = copies.iter().map(|c| c.1.message).collect();
        let rows: Vec<(i64, Option<String>, i64)> = conn
            .prepare(
                "SELECT id, hash, size FROM messages WHERE id IN (SELECT value FROM json_each(?1))",
            )?
            .query_map([ids_json(&ids)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<_, _>>()?;
        let mut ok = Vec::new();
        for (id, hash, size) in rows {
            if !on_server.contains(&id) {
                report.unchanged += 1;
                continue;
            }
            match hash {
                Some(h) if self.store().verify(&h).is_ok() => {
                    ok.push(id);
                    report.bytes += size.max(0) as u64;
                }
                _ => report.not_verified += 1,
            }
        }
        let ok_set: HashSet<i64> = ok.iter().copied().collect();
        let copies: Vec<(String, ServerCopy)> = copies
            .into_iter()
            .filter(|c| ok_set.contains(&c.1.message))
            .collect();
        report.messages = ok.len() as u64;
        report.server_copies = copies.len() as u64;
        if dry_run || ok.is_empty() {
            return Ok(report);
        }
        let now = crate::time::now();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE messages SET kept = 1, trashed_at = coalesce(trashed_at, ?2), trashed_reason = NULL
             WHERE id IN (SELECT value FROM json_each(?1))",
            params![ids_json(&ok), now],
        )?;
        self.queue_deletions(&tx, copies)?;
        crate::bulk::record_action(
            &tx,
            &crate::bulk::BulkAction::Trash,
            "deleted from server",
            &ok,
            report.bytes,
        )?;
        tx.commit()?;
        Ok(report)
    }

    /// Put the matching messages on the server, in `folder` of `account`.
    /// Messages already on that account only stop being kept here;
    /// others are uploaded, and their local copy becomes cache once the
    /// server has them.
    pub fn move_to_server(
        &self,
        query_text: &str,
        scope: &Scope,
        account: &str,
        folder: &str,
        dry_run: bool,
    ) -> Result<MoveReport> {
        let ids = self.query_ids(query_text, scope)?;
        let mut conn = self.db().conn();
        load_account(&conn, account)?;
        let selectable: Option<bool> = conn
            .query_row(
                "SELECT selectable FROM folders WHERE account_id = ?1 AND path = ?2",
                params![account, folder],
                |r| r.get(0),
            )
            .optional()?;
        if selectable != Some(true) {
            return Err(Error::not_found(format!(
                "folder {folder} (sync the account first)"
            )));
        }
        let mut report = MoveReport {
            dry_run,
            matched: ids.len() as u64,
            ..Default::default()
        };
        let rows: Vec<(i64, Option<String>, i64, bool, bool)> = conn
            .prepare(
                "SELECT m.id, m.hash, m.size, m.kept,
                        EXISTS (SELECT 1 FROM locations l JOIN folders f ON f.id = l.folder_id
                                WHERE l.message_id = m.id AND f.account_id = ?2)
                 FROM messages m WHERE m.id IN (SELECT value FROM json_each(?1))",
            )?
            .query_map(params![ids_json(&ids), account], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<std::result::Result<_, _>>()?;
        let mut unkeep = Vec::new();
        let mut uploads = Vec::new();
        for (id, hash, size, kept, on_account) in rows {
            if !kept {
                report.unchanged += 1;
            } else if on_account {
                unkeep.push(id);
            } else {
                match hash {
                    Some(h) if self.store().verify(&h).is_ok() => {
                        report.bytes += size.max(0) as u64;
                        uploads.push((id, h));
                    }
                    _ => report.not_verified += 1,
                }
            }
        }
        report.messages = (unkeep.len() + uploads.len()) as u64;
        report.server_copies = uploads.len() as u64;
        if dry_run || report.messages == 0 {
            return Ok(report);
        }
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE messages SET kept = 0 WHERE id IN (SELECT value FROM json_each(?1))",
            [ids_json(&unkeep)],
        )?;
        for (message, hash) in uploads {
            insert_op(
                &tx,
                account,
                &OpPayload::Upload {
                    message,
                    hash,
                    folder: folder.to_string(),
                    unkeep: true,
                    uid_next: None,
                },
            )?;
        }
        tx.commit()?;
        Ok(report)
    }

    /// Move the matching messages' server copies in `account` to `folder`.
    pub fn move_on_server(
        &self,
        query_text: &str,
        scope: &Scope,
        account: &str,
        folder: &str,
        dry_run: bool,
    ) -> Result<MoveReport> {
        let ids = self.query_ids(query_text, scope)?;
        let conn = self.db().conn();
        load_account(&conn, account)?;
        let exists: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM folders WHERE account_id = ?1 AND path = ?2 AND selectable = 1)",
            params![account, folder],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(Error::not_found(format!(
                "folder {folder} (sync the account first)"
            )));
        }
        let copies: Vec<ServerCopy> = Self::server_copies(&conn, &ids)?
            .into_iter()
            .filter(|(a, c)| a == account && c.folder != folder)
            .map(|(_, c)| c)
            .collect();
        let moved: HashSet<i64> = copies.iter().map(|c| c.message).collect();
        let bytes: i64 = conn.query_row(
            "SELECT coalesce(sum(size), 0) FROM messages WHERE id IN (SELECT value FROM json_each(?1))",
            [ids_json(&moved.iter().copied().collect::<Vec<_>>())],
            |r| r.get(0),
        )?;
        let report = MoveReport {
            dry_run,
            matched: ids.len() as u64,
            messages: moved.len() as u64,
            server_copies: copies.len() as u64,
            bytes: bytes.max(0) as u64,
            unchanged: (ids.len() - moved.len()) as u64,
            not_verified: 0,
        };
        if !dry_run && !copies.is_empty() {
            insert_op(
                &conn,
                account,
                &OpPayload::Move {
                    copies,
                    to: folder.to_string(),
                },
            )?;
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_whose_new_mail_is_not_announced() {
        for role in ["sent", "drafts", "trash", "junk"] {
            assert!(quiet_folder(Some(role), "Anything", Some("/")));
        }
        for role in [None, Some("inbox"), Some("archive"), Some("all")] {
            assert!(!quiet_folder(role, "INBOX", Some("/")));
            assert!(!quiet_folder(role, "Lists/rust", Some("/")));
        }
        // Servers that do not say what a folder is for: the usual names.
        assert!(quiet_folder(None, "Spam", None));
        assert!(quiet_folder(None, "INBOX.Sent Items", Some(".")));
        assert!(quiet_folder(None, "INBOX/trash", Some("/")));
        assert!(!quiet_folder(None, "Sent/Projects", Some("/")));
        assert!(!quiet_folder(None, "Trashy", Some("/")));
    }

    #[test]
    fn payload_round_trip() {
        let p = OpPayload::Upload {
            message: 3,
            hash: "ab".into(),
            folder: "INBOX".into(),
            unkeep: true,
            uid_next: None,
        };
        let s = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<OpPayload>(&s).unwrap(), p);
        assert!(s.contains("\"op\":\"upload\""));
    }

    #[test]
    fn flag_text_is_canonical() {
        let sf = ServerFlags {
            flags: Flags {
                seen: true,
                flagged: true,
                answered: false,
                draft: false,
            },
            keywords: vec!["$label1".into()],
        };
        assert_eq!(sf.text(), "\\Flagged \\Seen $label1");
    }
}
