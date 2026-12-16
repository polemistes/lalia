// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Watching the servers while the program runs: new mail shows when it
//! arrives, and a change made here reaches the server when it is made, not
//! at the next check.
//!
//! [`Core::start_watch`] starts one task per account, its watcher.
//!
//! - **Changes sent at once.** A change put in the queue wakes the watcher
//!   (the database tells it, see [`crate::db::Db::on_change`], so no code
//!   path can forget to). Flag changes are sent right away, for every
//!   account. Moves, deletions and uploads start a check of the whole
//!   account at once, where the account is checked automatically.
//! - **New mail at once.** For an account that is checked automatically, on
//!   a server with IDLE (RFC 2177), the watcher holds one connection in
//!   IDLE on the Inbox. When the server says that the Inbox changed, it
//!   syncs the Inbox alone ([`Cover::Inbox`]) and reports the result like
//!   a check. An account that is not checked automatically, or whose
//!   server has no IDLE, has no connection between the times a change is
//!   sent.
//!
//! Between two IDLEs the watcher compares what SELECT says about the Inbox
//! with what the last sync of it found, so mail that came while it was
//! busy is not missed. After a connection was lost, the Inbox is synced
//! whatever it looks like: flags may have changed, which SELECT does not
//! show. IDLE is started again after a time without a word
//! from the server, at least every 25 minutes, and when the clock shows
//! that the machine has slept: a connection that died without a sound is
//! found that way. A connection that failed is opened again after a wait
//! that grows.
//!
//! A watcher takes its turn with the checks, so no two syncs run at once.
//! It tells nobody about a failure; the check at intervals does that. Its
//! reports are kept as numbered news ([`Core::watch_news`]): whoever shows
//! them asks for the news after the last it has seen.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use async_imap::extensions::idle::IdleResponse;
use async_imap::imap_proto::{MailboxDatum, Response};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::accounts::{Account, load_account};
use crate::imap::{Session, imap_error};
use crate::sync::{Cover, FolderMark, SyncReport, caps, select};
use crate::{Core, Error, ErrorKind, Result};

/// How many reports are kept for those who ask late.
const NEWS_KEPT: usize = 64;
/// The clock ran this much further than the time waited: the machine slept.
const SLEPT: Duration = Duration::from_secs(60);
/// How long a stopped watcher may take to finish what it is doing.
const STOP_GRACE: Duration = Duration::from_secs(20);

/// How long the watchers wait for things. Tests make the times short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchTimings {
    /// After a change here, before it is acted on: changes made together
    /// are sent together.
    pub settle: Duration,
    /// IDLE is started again after this long without a word from the
    /// server.
    pub silence: Duration,
    /// IDLE is started again at least this often (RFC 2177 says within 29
    /// minutes).
    pub restart: Duration,
    /// How often the clock is looked at, to see that the machine has slept.
    pub tick: Duration,
    /// The wait before a failed connection is tried again. It doubles with
    /// every failure, up to `retry_max`.
    pub retry: Duration,
    pub retry_max: Duration,
    /// A connection that held this long was a good one: after it the wait
    /// starts from `retry` again.
    pub held: Duration,
    /// Time allowed for the server to answer when IDLE starts and ends.
    pub answer: Duration,
}

impl Default for WatchTimings {
    fn default() -> Self {
        Self {
            settle: Duration::from_millis(150),
            silence: Duration::from_secs(4 * 60),
            restart: Duration::from_secs(25 * 60),
            tick: Duration::from_secs(30),
            retry: Duration::from_secs(5),
            retry_max: Duration::from_secs(5 * 60),
            held: Duration::from_secs(60),
            answer: Duration::from_secs(30),
        }
    }
}

/// What a watcher is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum WatchStage {
    /// Nothing to do on the server: no connection is held.
    Resting,
    Connecting,
    /// Sending changes or syncing.
    Working,
    /// In IDLE on the Inbox: the server says when mail comes.
    Watching,
    /// The server could not be reached, or refused. Trying again later.
    Waiting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WatchState {
    pub account_id: String,
    pub stage: WatchStage,
    /// Why it waits.
    pub error: Option<String>,
}

/// Reports of what the watchers did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct News {
    /// The number of the newest report there is. Ask for the news after it.
    pub seq: u64,
    pub reports: Vec<SyncReport>,
}

#[derive(Default)]
struct Kept {
    seq: u64,
    reports: VecDeque<(u64, SyncReport)>,
}

struct Running {
    stop: watch::Sender<bool>,
    supervisor: JoinHandle<()>,
}

/// The watch's part of [`Core`].
pub(crate) struct Watch {
    /// Counts the changes here that a watcher may have to act on: queued
    /// server changes and accounts.
    changes: watch::Sender<u64>,
    news: Mutex<Kept>,
    /// The number of the newest report.
    told: watch::Sender<u64>,
    states: Mutex<HashMap<String, WatchState>>,
    running: Mutex<Option<Running>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Watch {
    pub(crate) fn new() -> Self {
        Self {
            changes: watch::Sender::new(0),
            news: Mutex::new(Kept::default()),
            told: watch::Sender::new(0),
            states: Mutex::new(HashMap::new()),
            running: Mutex::new(None),
        }
    }

    /// What the database calls when a table the watchers care about changes.
    pub(crate) fn waker(&self) -> impl Fn() + Send + 'static {
        let changes = self.changes.clone();
        move || changes.send_modify(|n| *n = n.wrapping_add(1))
    }

    fn note(&self, account: &str, stage: WatchStage, error: Option<String>) {
        lock(&self.states).insert(
            account.to_string(),
            WatchState {
                account_id: account.to_string(),
                stage,
                error,
            },
        );
    }

    /// Keep a report for those who ask, if it says that anything happened.
    fn tell(&self, report: SyncReport) {
        if !worth_telling(&report) {
            return;
        }
        let seq = {
            let mut kept = lock(&self.news);
            kept.seq += 1;
            let seq = kept.seq;
            kept.reports.push_back((seq, report));
            while kept.reports.len() > NEWS_KEPT {
                kept.reports.pop_front();
            }
            seq
        };
        self.told.send_replace(seq);
    }
}

/// A report of nothing is not news.
fn worth_telling(r: &SyncReport) -> bool {
    r.new_messages
        + r.linked
        + r.removed_locations
        + r.flag_updates
        + r.trashed
        + r.restored
        + r.ops_done
        + r.ops_failed
        + r.new_mail.count
        + r.device_sync.as_ref().map_or(0, |d| d.received)
        > 0
        || !r.folder_errors.is_empty()
        || r.device_sync_error.is_some()
}

/// The same account as far as its connection goes. An account saved again
/// counts as changed: its password may be new.
fn same_connection(a: &Account, b: &Account) -> bool {
    a.updated_at == b.updated_at
        && a.imap == b.imap
        && a.username == b.username
        && a.tls_pin == b.tls_pin
        && a.check_automatically == b.check_automatically
}

/// What an account's server is needed for.
struct Want {
    /// Changes wait to be sent.
    send: bool,
    /// The Inbox is to be watched.
    idle: bool,
}

/// Why a watcher left IDLE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wake {
    /// The server said the Inbox changed.
    Server,
    /// Something here wants the connection.
    Local,
    /// Time to start IDLE again.
    Restart,
    Stop,
}

/// How a watcher's time on a connection ended, when it did not fail.
enum End {
    /// Nothing more to do on the server for now, or the account changed.
    Rest,
    Stop,
}

fn network(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::Network, msg)
}

/// One command with its own time limit.
async fn within<T>(
    limit: Duration,
    what: &str,
    fut: impl Future<Output = async_imap::error::Result<T>>,
) -> Result<T> {
    match tokio::time::timeout(limit, fut).await {
        Ok(r) => r.map_err(|e| imap_error(what, e)),
        Err(_) => Err(network(format!("IMAP {what}: timed out"))),
    }
}

/// What a response during IDLE says about a folder with `exists` messages:
/// whether it changed (`Some(true)`), did not (`None`: keep waiting), or
/// that it is best to look (`Some(false)`).
fn idle_says(resp: &Response<'_>, exists: u32) -> Option<bool> {
    match resp {
        // Some servers repeat what is known when IDLE starts.
        Response::MailboxData(MailboxDatum::Exists(n)) => (*n != exists).then_some(true),
        Response::MailboxData(MailboxDatum::Recent(_)) => None,
        Response::Expunge(_) | Response::Vanished { .. } | Response::Fetch(..) => Some(true),
        // A goodbye, or something not expected here.
        _ => Some(false),
    }
}

impl Core {
    /// Start watching the servers (see the module). Does nothing when the
    /// watch is running. Must be called within a Tokio runtime; the watch
    /// lives as long as the runtime, or until [`Core::stop_watch`].
    pub fn start_watch(self: &Arc<Self>) {
        self.start_watch_with(WatchTimings::default());
    }

    #[doc(hidden)]
    pub fn start_watch_with(self: &Arc<Self>, timings: WatchTimings) {
        let mut running = lock(&self.watch.running);
        if running
            .as_ref()
            .is_some_and(|r| !r.supervisor.is_finished())
        {
            return;
        }
        let (stop, stopped) = watch::channel(false);
        let supervisor = tokio::spawn(supervise(self.clone(), timings, stopped));
        *running = Some(Running { stop, supervisor });
    }

    /// Stop watching: the watchers finish what they are doing and close
    /// their connections.
    pub async fn stop_watch(&self) {
        let running = lock(&self.watch.running).take();
        if let Some(r) = running {
            let _ = r.stop.send(true);
            let _ = r.supervisor.await;
        }
    }

    /// What each watcher is doing, by account. Empty when the watch is not
    /// running.
    pub fn watch_states(&self) -> Vec<WatchState> {
        let mut v: Vec<WatchState> = lock(&self.watch.states).values().cloned().collect();
        v.sort_by(|a, b| a.account_id.cmp(&b.account_id));
        v
    }

    /// The watchers' reports after number `after`, waiting up to `wait` for
    /// one to come. Without `after`: no reports, only the number to ask
    /// from. Several can ask at once; each gets every report.
    pub async fn watch_news(&self, after: Option<u64>, wait: Duration) -> News {
        let mut told = self.watch.told.subscribe();
        let none = |seq| News {
            seq,
            reports: Vec::new(),
        };
        let Some(after) = after else {
            return none(*told.borrow());
        };
        let deadline = tokio::time::sleep(wait);
        tokio::pin!(deadline);
        loop {
            let seq = *told.borrow_and_update();
            if seq > after {
                let kept = lock(&self.watch.news);
                return News {
                    seq: kept.seq,
                    reports: kept
                        .reports
                        .iter()
                        .filter(|(n, _)| *n > after)
                        .map(|(_, r)| r.clone())
                        .collect(),
                };
            }
            // A number from another run of the program: start from here.
            if seq < after {
                return none(seq);
            }
            tokio::select! {
                _ = &mut deadline => return none(seq),
                r = told.changed() => if r.is_err() { return none(seq) },
            }
        }
    }

    /// What the account's server is needed for now. `without_idle` is the
    /// `updated_at` of the account when its server was found to have no IDLE.
    fn watch_want(&self, account: &Account, without_idle: Option<i64>) -> Result<Want> {
        if account.imap.is_none() {
            return Ok(Want {
                send: false,
                idle: false,
            });
        }
        let (flags, other) = self.queued(&account.id)?;
        let auto = account.check_automatically;
        Ok(Want {
            send: flags || (auto && other),
            // The first sync of an account is a check's work: until then
            // its Inbox is not known.
            idle: auto
                && without_idle != Some(account.updated_at)
                && self.inbox_of(&account.id)?.is_some(),
        })
    }

    /// The account as it is now, without asking the keyring. `None`: it has
    /// been removed.
    fn watched_account(&self, id: &str) -> Result<Option<Account>> {
        match load_account(&self.db().conn(), id) {
            Ok(a) => Ok(Some(a)),
            Err(e) if e.kind == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// One connection's worth of watching: send what waits, then watch the
    /// Inbox, until there is nothing to do on the server, the account
    /// changes, or the connection fails. With `resync` the Inbox is synced
    /// first whatever it looks like: the connection before this one was
    /// lost, and flags may have changed with nobody watching.
    async fn watch_connected(
        &self,
        first: &Account,
        resync: bool,
        t: &WatchTimings,
        changes: &mut watch::Receiver<u64>,
        stop: &mut watch::Receiver<bool>,
        without_idle: &mut Option<i64>,
    ) -> Result<End> {
        let id = first.id.as_str();
        self.watch.note(id, WatchStage::Connecting, None);
        let mut session = self.open_session(first).await?;
        let caps = caps(&mut session).await?;
        if !caps.idle {
            *without_idle = Some(first.updated_at);
        }
        // The Inbox as the last sync of it on this connection found it.
        let mut mark: Option<FolderMark> = None;
        // The Inbox is to be synced: the server has said that it changed,
        // or it could not say.
        let mut dirty = resync;
        let end = loop {
            if *stop.borrow() {
                break End::Stop;
            }
            let Some(account) = self.watched_account(id)? else {
                break End::Rest;
            };
            if !same_connection(&account, first) {
                break End::Rest;
            }
            // What was changed here goes to the server first.
            let (flags, other) = self.queued(id)?;
            if other && account.check_automatically {
                self.watch.note(id, WatchStage::Working, None);
                let _turn = self.sync_turn.lock().await;
                let synced = self.sync_on(&mut session, &account, caps, Cover::All).await;
                self.checked(id)?;
                let synced = synced?;
                mark = synced.inbox.or(mark);
                dirty = false;
                self.watch.tell(synced.report);
            } else if flags {
                self.watch.note(id, WatchStage::Working, None);
                let _turn = self.sync_turn.lock().await;
                let report = self.send_flags(&mut session, &account, caps).await?;
                self.watch.tell(report);
            }
            if !self.watch_want(&account, *without_idle)?.idle {
                break End::Rest;
            }
            let Some((folder_id, path)) = self.inbox_of(id)? else {
                break End::Rest;
            };
            // Has anything come or gone since the Inbox was last synced?
            let seen = FolderMark::of(&select(&mut session, &path).await?);
            if dirty || mark != Some(seen) {
                self.watch.note(id, WatchStage::Working, None);
                let _turn = self.sync_turn.lock().await;
                // A check may have brought it in while this waited its turn.
                if !dirty && self.known_mark(folder_id)? == Some(seen) {
                    mark = Some(seen);
                    continue;
                }
                let synced = self
                    .sync_on(&mut session, &account, caps, Cover::Inbox)
                    .await?;
                if synced.full {
                    self.checked(id)?;
                }
                self.watch.tell(synced.report);
                // Without this the next turn would sync again, and again.
                let Some(found) = synced.inbox else {
                    return Err(Error::new(
                        ErrorKind::Server,
                        "the Inbox could not be synced",
                    ));
                };
                mark = Some(found);
                dirty = false;
                // Look again: more may have come meanwhile.
                continue;
            }
            self.watch.note(id, WatchStage::Watching, None);
            let (s, wake) = self
                .idle(session, &account, seen.exists, t, changes, stop)
                .await?;
            session = s;
            match wake {
                Wake::Server => dirty = true,
                Wake::Stop => break End::Stop,
                Wake::Local | Wake::Restart => {}
            }
        };
        let _ = within(t.answer, "LOGOUT", session.logout()).await;
        Ok(end)
    }

    /// Wait in IDLE on the selected folder until the server says it
    /// changed, something here wants the connection, or it is time to
    /// start IDLE again. Gives the connection back, out of IDLE.
    async fn idle(
        &self,
        session: Session,
        account: &Account,
        exists: u32,
        t: &WatchTimings,
        changes: &mut watch::Receiver<u64>,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<(Session, Wake)> {
        let mut handle = session.idle();
        within(t.answer, "IDLE", handle.init()).await?;
        let restart = tokio::time::sleep(t.restart);
        tokio::pin!(restart);
        let mut tick = tokio::time::interval_at(Instant::now() + t.tick, t.tick);
        let mut clock = SystemTime::now();
        let wake = 'idle: loop {
            // Dropping `_keep` would end the wait.
            let (said, _keep) = handle.wait_with_timeout(t.silence);
            tokio::pin!(said);
            loop {
                tokio::select! {
                    r = &mut said => match r {
                        Ok(IdleResponse::NewData(resp)) => match idle_says(resp.parsed(), exists) {
                            Some(true) => break 'idle Wake::Server,
                            Some(false) => break 'idle Wake::Restart,
                            None => continue 'idle,
                        },
                        Ok(IdleResponse::Timeout) => break 'idle Wake::Restart,
                        // Not interrupted from here: the connection ended.
                        Ok(IdleResponse::ManualInterrupt) => {
                            return Err(network("IMAP IDLE: the server closed the connection"));
                        }
                        Err(e) => return Err(imap_error("IDLE", e)),
                    },
                    _ = &mut restart => break 'idle Wake::Restart,
                    _ = tick.tick() => {
                        let now = SystemTime::now();
                        let slept = now
                            .duration_since(clock)
                            .is_ok_and(|d| d > t.tick + SLEPT);
                        clock = now;
                        // The connection may have died meanwhile.
                        if slept {
                            break 'idle Wake::Restart;
                        }
                    }
                    r = changes.changed() => {
                        if r.is_err() {
                            break 'idle Wake::Stop;
                        }
                        tokio::time::sleep(t.settle).await;
                        changes.borrow_and_update();
                        if self.watch_wants_out(account)? {
                            break 'idle Wake::Local;
                        }
                    }
                    _ = stop.changed() => break 'idle Wake::Stop,
                }
            }
        };
        let session = within(t.answer, "DONE", handle.done()).await?;
        Ok((session, wake))
    }

    /// Whether a watcher in IDLE has something else to do: changes to
    /// send, or an account that is no longer as it was.
    fn watch_wants_out(&self, account: &Account) -> Result<bool> {
        let Some(now) = self.watched_account(&account.id)? else {
            return Ok(true);
        };
        if !same_connection(&now, account) {
            return Ok(true);
        }
        let (flags, other) = self.queued(&account.id)?;
        Ok(flags || (other && account.check_automatically))
    }
}

/// Keep one watcher per account, as accounts come and go.
async fn supervise(core: Arc<Core>, t: WatchTimings, mut stop: watch::Receiver<bool>) {
    let mut changes = core.watch.changes.subscribe();
    let mut watchers: HashMap<String, JoinHandle<()>> = HashMap::new();
    loop {
        watchers.retain(|_, w| !w.is_finished());
        let ids: Result<Vec<String>> = (|| {
            let conn = core.db().conn();
            let ids = conn
                .prepare("SELECT id FROM accounts ORDER BY id")?
                .query_map([], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
            Ok(ids)
        })();
        for id in ids.unwrap_or_default() {
            watchers
                .entry(id.clone())
                .or_insert_with(|| tokio::spawn(watch_account(core.clone(), id, t, stop.clone())));
        }
        tokio::select! {
            r = changes.changed() => {
                if r.is_err() {
                    break;
                }
                tokio::time::sleep(t.settle).await;
                changes.borrow_and_update();
            }
            _ = stop.changed() => break,
        }
    }
    // The watchers have seen the stop too.
    for (_, mut w) in watchers {
        if tokio::time::timeout(STOP_GRACE, &mut w).await.is_err() {
            w.abort();
        }
    }
    lock(&core.watch.states).clear();
}

/// The watcher of one account. Ends when the account is removed or the
/// watch is stopped.
async fn watch_account(
    core: Arc<Core>,
    id: String,
    t: WatchTimings,
    mut stop: watch::Receiver<bool>,
) {
    let mut changes = core.watch.changes.subscribe();
    let mut retry = t.retry;
    let mut without_idle: Option<i64> = None;
    // The last connection failed.
    let mut lost = false;
    'account: loop {
        // Until the server is needed, no connection.
        let account = loop {
            if *stop.borrow() {
                break 'account;
            }
            match core.watched_account(&id) {
                Ok(None) => break 'account,
                Ok(Some(account)) => {
                    let want = core.watch_want(&account, without_idle);
                    if want.is_ok_and(|w| w.send || w.idle) {
                        break account;
                    }
                }
                // The database could not be read: ask again at the next change.
                Err(_) => {}
            }
            core.watch.note(&id, WatchStage::Resting, None);
            tokio::select! {
                r = changes.changed() => {
                    if r.is_err() {
                        break 'account;
                    }
                    tokio::time::sleep(t.settle).await;
                    changes.borrow_and_update();
                }
                _ = stop.changed() => break 'account,
            }
        };
        let since = Instant::now();
        let ended = core
            .watch_connected(
                &account,
                lost,
                &t,
                &mut changes,
                &mut stop,
                &mut without_idle,
            )
            .await;
        lost = ended.is_err();
        match ended {
            Ok(End::Stop) => break,
            Ok(End::Rest) => {
                retry = t.retry;
                // Whatever makes the server needed again, not at once:
                // connections are never opened one upon the other.
                tokio::time::sleep(t.settle).await;
            }
            Err(e) => {
                if since.elapsed() >= t.held {
                    retry = t.retry;
                }
                // A login that is refused is not tried again and again.
                let pause = if e.kind == ErrorKind::Auth {
                    t.retry_max
                } else {
                    retry
                };
                retry = (retry * 2).min(t.retry_max);
                core.watch
                    .note(&id, WatchStage::Waiting, Some(e.to_string()));
                let again = tokio::time::sleep(pause);
                tokio::pin!(again);
                loop {
                    tokio::select! {
                        _ = &mut again => break,
                        r = changes.changed() => {
                            if r.is_err() {
                                break 'account;
                            }
                            tokio::time::sleep(t.settle).await;
                            changes.borrow_and_update();
                            // An account that was changed is tried at once:
                            // the fault may have been put right.
                            let now = core.watched_account(&id);
                            if !now.is_ok_and(|a| a.is_some_and(|a| same_connection(&a, &account))) {
                                retry = t.retry;
                                break;
                            }
                        }
                        _ = stop.changed() => break 'account,
                    }
                }
            }
        }
    }
    lock(&core.watch.states).remove(&id);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(new_messages: u64) -> SyncReport {
        SyncReport {
            account_id: "a".into(),
            new_messages,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn news_is_numbered_and_nobody_misses_any() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::open_with_secrets(
            dir.path(),
            Arc::new(crate::secrets::MemorySecrets::default()),
        )
        .unwrap();
        let short = Duration::from_millis(20);
        // Where to ask from, before anything has happened.
        assert_eq!(core.watch_news(None, short).await, News::default());
        assert_eq!(core.watch_news(Some(0), short).await, News::default());
        // A report of nothing is not news.
        core.watch.tell(report(0));
        assert_eq!(core.watch_news(Some(0), short).await.seq, 0);
        core.watch.tell(report(1));
        core.watch.tell(report(2));
        // Two who ask get the same.
        for _ in 0..2 {
            let news = core.watch_news(Some(0), short).await;
            assert_eq!(news.seq, 2);
            assert_eq!(
                news.reports
                    .iter()
                    .map(|r| r.new_messages)
                    .collect::<Vec<_>>(),
                [1, 2]
            );
        }
        let news = core.watch_news(Some(1), short).await;
        assert_eq!((news.seq, news.reports.len()), (2, 1));
        assert_eq!(core.watch_news(Some(2), short).await.reports.len(), 0);
        assert_eq!(core.watch_news(None, short).await.seq, 2);
        // A number from an earlier run of the program.
        let news = core.watch_news(Some(99), short).await;
        assert_eq!((news.seq, news.reports.len()), (2, 0));
        // Old reports go.
        for n in 0..(NEWS_KEPT as u64 + 5) {
            core.watch.tell(report(n + 10));
        }
        let news = core.watch_news(Some(0), short).await;
        assert_eq!(news.reports.len(), NEWS_KEPT);
        assert_eq!(news.seq, NEWS_KEPT as u64 + 7);
    }

    #[tokio::test]
    async fn one_who_waits_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(
            Core::open_with_secrets(
                dir.path(),
                Arc::new(crate::secrets::MemorySecrets::default()),
            )
            .unwrap(),
        );
        let waiting = {
            let core = core.clone();
            tokio::spawn(async move { core.watch_news(Some(0), Duration::from_secs(30)).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        core.watch.tell(report(3));
        let news = waiting.await.unwrap();
        assert_eq!((news.seq, news.reports[0].new_messages), (1, 3));
    }

    #[test]
    fn a_change_to_the_queue_or_the_accounts_wakes_the_watchers() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::open_with_secrets(
            dir.path(),
            Arc::new(crate::secrets::MemorySecrets::default()),
        )
        .unwrap();
        let mut changes = core.watch.changes.subscribe();
        changes.borrow_and_update();
        let woke = |c: &mut watch::Receiver<u64>| {
            let w = c.has_changed().unwrap();
            c.borrow_and_update();
            w
        };
        core.db()
            .conn()
            .execute(
                "INSERT INTO tags (id, name, keyword, created_at, updated_at) VALUES ('t', 'T', 't', 0, 0)",
                [],
            )
            .unwrap();
        assert!(!woke(&mut changes), "other tables wake nobody");
        let account = core
            .save_account(&crate::accounts::AccountInput {
                name: "A".into(),
                email: "a@example.org".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(woke(&mut changes));
        core.db()
            .conn()
            .execute(
                "INSERT INTO pending_ops (account_id, kind, payload, state, created_at, updated_at)
                 VALUES (?1, 'flag', '{}', 'queued', 0, 0)",
                [&account.id],
            )
            .unwrap();
        assert!(woke(&mut changes));
        assert_eq!(core.queued(&account.id).unwrap(), (true, false));
        core.delete_account(&account.id, false).unwrap();
        assert!(woke(&mut changes));
    }
}
