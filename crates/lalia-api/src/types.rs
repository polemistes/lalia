// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Types that cross the boundary between the core and the UI.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::search::{QueryAst, SearchResult, SearchTarget, View, ViewInput};
use lalia_core::accounts::{Account, AccountInput, AccountRemoval};
use lalia_core::addresses::{AddressFilter, AddressList, PeopleSort};
use lalia_core::attachments::{SavedAttachment, SavedAttachments, ThumbnailReport};
use lalia_core::boxes::{MailBox, MailBoxInput};
use lalia_core::bulk::{BulkRecord, BulkRequest, BulkResult, PurgeReport};
use lalia_core::contacts::{
    Contact, ContactGroup, ContactInput, ContactList, ContactSuggestion, HarvestReport,
    VcardImportReport,
};
use lalia_core::device_sync::{DeviceSyncReport, DeviceSyncStatus};
use lalia_core::duplicates::{DuplicateOptions, DuplicateReport};
use lalia_core::people::{FoundRecipient, GroupAddition, ParsedRecipient, PeopleRecipients};
use lalia_core::reader::{FlagChange, MessageDetail};
use lalia_core::rules::{Rule, RuleInput, RulePreview, RuleRun, RuleSuggestion};
use lalia_core::scope::Scope;
use lalia_core::send::{
    Draft, DraftAttachment, DraftAttachmentInfo, Recipient, ReplyKind, SendReport,
};
use lalia_core::settings::Settings;
use lalia_core::sync::{Folder, MoveReport, PendingOp, SyncReport};
use lalia_core::tags::{Tag, TagDeletion, TagInput, UnknownKeyword};
use lalia_core::watch::WatchState;

/// A request to the core. Wire format: `{"cmd": "<name>", "args": {...}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "cmd", content = "args", rename_all = "snake_case")]
#[ts(export)]
pub enum Command {
    /// Check that the core answers.
    Ping,
    /// Counts describing the data directory.
    Status,
    /// Import mail from an mbox file, a Thunderbird-style folder tree or a
    /// Maildir. The source is only read.
    Import {
        path: String,
        /// Detected from the path when left out.
        #[serde(default)]
        #[ts(optional)]
        kind: Option<ImportKind>,
        /// Read, parse and count without writing anything.
        #[serde(default)]
        dry_run: bool,
        /// Stop after this many messages (a sample of a large store).
        #[serde(default)]
        #[ts(type = "number", optional)]
        limit: Option<u64>,
    },
    /// Run a query (see the query language in PLAN.md) and return one page.
    Search {
        query: String,
        #[serde(default)]
        target: SearchTarget,
        #[serde(default)]
        #[ts(type = "number", optional)]
        offset: u64,
        /// Rows per page; 0 returns only the total and the group counts.
        #[serde(default = "default_limit")]
        #[ts(type = "number", optional)]
        limit: u64,
        /// Count the total and the groups (default). Later pages of the same
        /// search can leave it out, which is much faster on a lot of mail.
        #[serde(default = "default_true")]
        #[ts(type = "boolean", optional)]
        counts: bool,
        /// Narrows the result further ("Show only").
        #[serde(default)]
        #[ts(as = "Option<Scope>", optional)]
        scope: Scope,
    },
    /// All views, built-in ones first.
    ListViews,
    /// One view, by id or by built-in key (`inbox`, `all`, ...).
    GetView {
        id: String,
    },
    /// Create or change a view. The query is checked before saving.
    SaveView(ViewInput),
    /// Delete a saved view. Built-in views cannot be deleted.
    DeleteView {
        id: String,
    },
    /// Run a view, optionally narrowed by an extra query.
    RunView {
        id: String,
        #[serde(default)]
        #[ts(optional)]
        query: Option<String>,
        #[serde(default)]
        #[ts(type = "number", optional)]
        offset: u64,
        #[serde(default = "default_limit")]
        #[ts(type = "number", optional)]
        limit: u64,
        /// Narrows the result further ("Show only").
        #[serde(default)]
        #[ts(as = "Option<Scope>", optional)]
        scope: Scope,
    },
    /// Parse query text into a syntax tree for the query builder.
    ParseQuery {
        text: String,
    },
    /// Turn a syntax tree back into canonical query text.
    PrintQuery {
        query: QueryAst,
    },
    /// All boxes with their counts, Junk first.
    ListBoxes,
    /// Create or change a box.
    SaveBox(MailBoxInput),
    /// Delete a box. Its mail is in the Inbox again.
    DeleteBox {
        id: String,
    },
    /// Set the order of boxes.
    OrderBoxes {
        ids: Vec<String>,
    },
    /// Move messages into a box by hand; filters leave them there.
    MoveToBox {
        /// A box, by id or name.
        #[serde(rename = "box")]
        target: String,
        message_ids: Vec<i64>,
    },
    /// Move messages back to the Inbox by hand; filters leave them there.
    ToInbox {
        message_ids: Vec<i64>,
    },
    /// All filters, in order. (Filters are called rules in the code.)
    ListRules,
    /// Create or change a filter. Does not touch existing mail.
    SaveRule(RuleInput),
    /// Delete a filter; with `remove_members`, the mail it put in a box
    /// leaves the box. Returns how many messages did.
    DeleteRule {
        id: String,
        #[serde(default)]
        remove_members: bool,
    },
    /// Set the order of the filters.
    OrderRules {
        ids: Vec<String>,
    },
    /// Run one filter, or all that are turned on, over existing mail.
    RunRules {
        #[serde(default)]
        #[ts(optional)]
        rule: Option<String>,
        #[serde(default)]
        dry_run: bool,
    },
    /// What a filter matches, and what running it would do.
    PreviewRule(RuleInput),
    /// Queries for a filter, built from one message's features.
    SuggestRules {
        message_id: i64,
    },
    /// All tags with their counts.
    ListTags,
    /// Create or change a tag.
    SaveTag(TagInput),
    /// Delete a tag, also from mail on servers.
    DeleteTag {
        id: String,
        #[serde(default)]
        dry_run: bool,
    },
    /// Set the order of tags.
    OrderTags {
        ids: Vec<String>,
    },
    /// Give messages a tag (by id or name).
    TagMessages {
        tag: String,
        message_ids: Vec<i64>,
    },
    /// Take a tag off messages; filters will not put it back.
    UntagMessages {
        tag: String,
        message_ids: Vec<i64>,
    },
    /// Keywords found in mail that are not tags.
    UnknownKeywords,
    /// Make a tag of such a keyword.
    AdoptKeyword {
        keyword: String,
        #[serde(default)]
        #[ts(optional)]
        name: Option<String>,
    },
    /// Everything the reader shows for one message. With `allow_remote`,
    /// remote pictures are kept in the HTML. `restyled`: HTML in the skin's
    /// style, or as it was sent; left out, it is as the settings say.
    ReadMessage {
        #[ts(type = "number")]
        id: i64,
        #[serde(default)]
        allow_remote: bool,
        #[serde(default)]
        #[ts(optional)]
        restyled: Option<bool>,
    },
    /// Mark messages read or flagged without an undo record (the reader).
    SetFlags(FlagChange),
    /// Find duplicates at three levels.
    FindDuplicates(DuplicateOptions),
    /// Move separate duplicates to the trash, keeping one of each group.
    TrashDuplicates {
        #[serde(default)]
        #[ts(optional)]
        query: Option<String>,
        #[serde(default)]
        dry_run: bool,
    },
    /// Run a bulk action on the messages a query selects.
    Bulk(BulkRequest),
    /// Undo a bulk action.
    UndoBulk {
        action_id: i64,
    },
    /// Recent bulk actions, newest first.
    ListBulkActions {
        #[serde(default = "default_limit")]
        #[ts(type = "number", optional)]
        limit: u64,
    },
    /// Remove for good what has been in the trash longer than the
    /// retention period (or `older_than_days`).
    EmptyTrash {
        #[serde(default)]
        #[ts(optional)]
        older_than_days: Option<u32>,
        #[serde(default)]
        dry_run: bool,
    },
    GetSettings,
    SaveSettings(Settings),
    /// The name an attachment is saved under: its own, as far as the system
    /// can have it.
    AttachmentFileName {
        id: i64,
    },
    /// Save an attachment into a folder (under its own name) or to a file.
    /// Replaces a file only with `replace`.
    SaveAttachment {
        id: i64,
        path: String,
        #[serde(default)]
        #[ts(optional, as = "Option<bool>")]
        replace: bool,
    },
    /// Save attachments into a folder, each under its own name. Never
    /// replaces a file.
    SaveAttachments {
        ids: Vec<i64>,
        folder: String,
    },
    /// Make thumbnails for up to `limit` images that have none.
    MakeThumbnails {
        #[serde(default = "default_limit")]
        #[ts(type = "number", optional)]
        limit: u64,
    },
    /// The thumbnail of one attachment, made now if needed.
    EnsureThumbnail {
        id: i64,
    },
    /// Contacts matching a text (name, address, notes), optionally in one
    /// group, by name or with the newest mail first.
    ListContacts {
        #[serde(default)]
        text: String,
        #[serde(default)]
        #[ts(optional)]
        group: Option<String>,
        #[serde(default)]
        #[ts(as = "Option<PeopleSort>", optional)]
        sort: PeopleSort,
        #[serde(default)]
        #[ts(type = "number", optional)]
        offset: u64,
        #[serde(default = "default_limit")]
        #[ts(type = "number", optional)]
        limit: u64,
    },
    GetContact {
        id: String,
    },
    /// Create or change a contact.
    SaveContact(ContactInput),
    DeleteContact {
        id: String,
    },
    /// The contact an address belongs to.
    ContactForAddress {
        address: String,
    },
    /// Merge contacts into `target`; the others are deleted.
    MergeContacts {
        target: String,
        others: Vec<String>,
    },
    /// Sets of contacts that look like the same person.
    MergeCandidates,
    ListContactGroups,
    /// Who may be meant by what is typed in a recipient field: contacts,
    /// collected addresses, groups and the user's own, the likeliest first,
    /// without the addresses in `exclude`.
    SuggestRecipients {
        text: String,
        #[serde(default)]
        #[ts(as = "Option<Vec<String>>", optional)]
        exclude: Vec<String>,
        #[serde(default = "default_suggestions")]
        #[ts(type = "number", optional)]
        limit: u64,
    },
    /// People (addresses, ids of contacts and groups) as recipients, and as
    /// text to copy or drag. `recipients` are added as they are.
    RecipientsOf {
        #[serde(default)]
        #[ts(as = "Option<Vec<String>>", optional)]
        people: Vec<String>,
        #[serde(default)]
        #[ts(as = "Option<Vec<Recipient>>", optional)]
        recipients: Vec<Recipient>,
    },
    /// Read a list of recipients that was typed or pasted.
    ParseRecipients {
        text: String,
    },
    /// Who to write to about messages: their senders, or everyone in From,
    /// To and Cc. Never the user.
    PeopleInMail {
        message_ids: Vec<i64>,
        #[serde(default)]
        everyone: bool,
    },
    /// A query for the mail from people, to make a filter from.
    PeopleQuery {
        people: Vec<String>,
    },
    /// Put people, and recipients as written in a message, in a group (its
    /// name or id; a new name makes one). Addresses become contacts.
    AddToGroup {
        group: String,
        #[serde(default)]
        #[ts(as = "Option<Vec<String>>", optional)]
        people: Vec<String>,
        #[serde(default)]
        #[ts(as = "Option<Vec<Recipient>>", optional)]
        recipients: Vec<Recipient>,
    },
    /// The account the user last wrote to any of these addresses from.
    AccountFor {
        addresses: Vec<String>,
    },
    /// The message a mail link (`mailto:`) asks for.
    ParseMailto {
        link: String,
    },
    /// Create a group (no id) or rename one.
    SaveContactGroup {
        #[serde(default)]
        #[ts(optional)]
        id: Option<String>,
        name: String,
    },
    DeleteContactGroup {
        id: String,
    },
    /// Add contacts to a group, or take them out with `remove`.
    SetGroupMembers {
        group: String,
        contact_ids: Vec<String>,
        #[serde(default)]
        remove: bool,
    },
    /// Addresses from mail offered as new contacts.
    ContactSuggestions {
        #[serde(default = "default_limit")]
        #[ts(type = "number", optional)]
        limit: u64,
    },
    AcceptSuggestion {
        address: String,
    },
    /// One page of the collected address book: the addresses in mail.
    ListAddresses {
        #[serde(default)]
        #[ts(as = "Option<AddressFilter>", optional)]
        filter: AddressFilter,
        #[serde(default)]
        #[ts(as = "Option<PeopleSort>", optional)]
        sort: PeopleSort,
        #[serde(default)]
        #[ts(type = "number", optional)]
        offset: u64,
        #[serde(default = "default_limit")]
        #[ts(type = "number", optional)]
        limit: u64,
    },
    /// Hide an address in the collected book, and do not suggest it.
    HideAddress {
        address: String,
    },
    UnhideAddress {
        address: String,
    },
    /// Hide every address a filter finds. Returns how many.
    HideAddresses {
        filter: AddressFilter,
        #[serde(default)]
        dry_run: bool,
    },
    /// Show every hidden address a filter finds again. Returns how many.
    UnhideAddresses {
        filter: AddressFilter,
        #[serde(default)]
        dry_run: bool,
    },
    /// Count the addresses in mail again.
    HarvestAddresses,
    /// Import contacts from a vCard file.
    ImportVcards {
        path: String,
        #[serde(default)]
        dry_run: bool,
    },
    /// Export contacts (all, or those listed) to a vCard file.
    ExportVcards {
        path: String,
        #[serde(default)]
        #[ts(optional)]
        ids: Option<Vec<String>>,
        /// Replace the file if it exists.
        #[serde(default)]
        replace: bool,
    },
    ListAccounts,
    GetAccount {
        id: String,
    },
    /// Create or update an account. The password goes to the OS keyring.
    SaveAccount(AccountInput),
    /// Remove an account. Mail only on its server goes to the trash; the
    /// server is not touched.
    DeleteAccount {
        id: String,
        #[serde(default)]
        dry_run: bool,
    },
    /// Log in to check the settings; returns the number of folders.
    TestAccount {
        id: String,
    },
    /// Sync one account, or all.
    Sync {
        #[serde(default)]
        #[ts(optional)]
        account: Option<String>,
    },
    /// Check the accounts whose automatic check is due; at `startup` (the
    /// app has just been opened) every account that is checked
    /// automatically. Answers like `sync`, with the accounts it checked.
    SyncDue {
        #[serde(default)]
        startup: bool,
    },
    /// Watch the servers (new mail when it arrives, changes sent when they
    /// are made) and wait for news: the reports of what the watchers did
    /// after report number `after`. Waits up to 25 seconds for one to come.
    /// Without `after` it answers at once, with the number to ask from.
    /// The first call starts the watch; it runs as long as the program.
    Watch {
        #[serde(default)]
        #[ts(optional, type = "number")]
        after: Option<u64>,
    },
    /// What the watcher of each account is doing. Empty before the first
    /// `watch`.
    WatchStatus,
    ListFolders {
        account: String,
    },
    /// Whether boxes, filters, tags, views and contacts are kept in step with
    /// other devices, and how the last sync went.
    DeviceSyncStatus,
    /// Keep them in step through this account's server, or stop (no
    /// account). Stopping leaves the folder on the server alone.
    SetDeviceSync {
        #[serde(default)]
        #[ts(optional)]
        account: Option<String>,
    },
    /// Sync them with the other devices now. Mail sync of the account does
    /// this too.
    DeviceSync,
    /// Server changes waiting to be sent or that failed.
    ListPendingOps {
        #[serde(default)]
        #[ts(optional)]
        account: Option<String>,
    },
    RetryPendingOps {
        #[serde(default)]
        #[ts(optional)]
        account: Option<String>,
    },
    CancelPendingOp {
        id: i64,
    },
    /// Keep matching mail on this device and remove it from the server.
    MoveToDevice {
        query: String,
        #[serde(default)]
        #[ts(as = "Option<Scope>", optional)]
        scope: Scope,
        #[serde(default)]
        dry_run: bool,
    },
    /// Put matching mail kept on this device on a server folder.
    MoveToServer {
        query: String,
        account: String,
        folder: String,
        #[serde(default)]
        #[ts(as = "Option<Scope>", optional)]
        scope: Scope,
        #[serde(default)]
        dry_run: bool,
    },
    /// Move matching mail between folders of one account.
    MoveOnServer {
        query: String,
        account: String,
        folder: String,
        #[serde(default)]
        #[ts(as = "Option<Scope>", optional)]
        scope: Scope,
        #[serde(default)]
        dry_run: bool,
    },
    /// Delete matching mail from the server; the local copy goes to the
    /// trash.
    DeleteFromServer {
        query: String,
        #[serde(default)]
        #[ts(as = "Option<Scope>", optional)]
        scope: Scope,
        #[serde(default)]
        dry_run: bool,
    },
    /// Send a message. With `dry_run`, only build it and count. With
    /// `careful`, send nothing when the user should be asked first: the
    /// report is then that of a dry run, with `ask_bcc`.
    Send {
        draft: Draft,
        #[serde(default)]
        dry_run: bool,
        #[serde(default)]
        #[ts(as = "Option<bool>", optional)]
        careful: bool,
    },
    /// Name, type and size of files to attach, and what is wrong with those
    /// that cannot be attached.
    DraftAttachments {
        attachments: Vec<DraftAttachment>,
    },
    /// A draft that replies to, or forwards, a stored message.
    ReplyDraft {
        message: i64,
        kind: ReplyKind,
        #[serde(default)]
        #[ts(optional)]
        account: Option<String>,
    },
}

/// The result of syncing one account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SyncOutcome {
    pub account_id: String,
    #[ts(optional)]
    pub report: Option<SyncReport>,
    #[ts(optional)]
    pub error: Option<ApiError>,
}

/// What the watchers of the servers have done since they were last asked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WatchNews {
    /// The number of the newest report there is: ask for the news after it.
    #[ts(type = "number")]
    pub seq: u64,
    /// One for each time a watcher changed something, oldest first.
    pub outcomes: Vec<SyncOutcome>,
}

fn default_limit() -> u64 {
    200
}

/// As many as fit in the list under a recipient field.
fn default_suggestions() -> u64 {
    8
}

fn default_true() -> bool {
    true
}

/// A successful result. Wire format: `{"type": "<name>", "data": ...}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
#[ts(export)]
pub enum Response {
    Pong {
        version: String,
    },
    Status(StatusInfo),
    Import(ImportReport),
    Search(SearchResult),
    Views(Vec<View>),
    View(View),
    Query(QueryAst),
    QueryText {
        text: String,
    },
    MailBoxes(Vec<MailBox>),
    MailBox(MailBox),
    Rules(Vec<Rule>),
    Rule(Rule),
    RuleRun(RuleRun),
    RulePreview(RulePreview),
    RuleSuggestions(Vec<RuleSuggestion>),
    Tags(Vec<Tag>),
    Tag(Tag),
    TagDeletion(TagDeletion),
    UnknownKeywords(Vec<UnknownKeyword>),
    Message(Box<MessageDetail>),
    Duplicates(DuplicateReport),
    Bulk(BulkResult),
    BulkActions(Vec<BulkRecord>),
    Purge(PurgeReport),
    Settings(Settings),
    SavedAttachment(SavedAttachment),
    SavedAttachments(SavedAttachments),
    FileName {
        name: String,
    },
    Thumbnails(ThumbnailReport),
    /// A thumbnail file name, or null when there is none.
    Thumbnail {
        name: Option<String>,
    },
    Contacts(ContactList),
    Contact(Contact),
    MaybeContact {
        contact: Option<Contact>,
    },
    ContactSets {
        sets: Vec<Vec<String>>,
    },
    ContactGroups(Vec<ContactGroup>),
    ContactGroup(ContactGroup),
    FoundRecipients(Vec<FoundRecipient>),
    PeopleRecipients(PeopleRecipients),
    ParsedRecipients(Vec<ParsedRecipient>),
    Recipients(Vec<Recipient>),
    GroupAddition(GroupAddition),
    AccountId {
        id: Option<String>,
    },
    ContactSuggestions(Vec<ContactSuggestion>),
    Addresses(AddressList),
    Harvest(HarvestReport),
    VcardImport(VcardImportReport),
    Accounts(Vec<Account>),
    Account(Account),
    AccountRemoval(AccountRemoval),
    Sync(Vec<SyncOutcome>),
    Watch(WatchNews),
    WatchStates(Vec<WatchState>),
    Folders(Vec<Folder>),
    DeviceSyncStatus(DeviceSyncStatus),
    DeviceSync(DeviceSyncReport),
    PendingOps(Vec<PendingOp>),
    Move(MoveReport),
    Sent(SendReport),
    Draft(Draft),
    DraftAttachments(Vec<DraftAttachmentInfo>),
    /// How many items a command changed.
    Count {
        count: u64,
    },
    /// The command succeeded and has nothing to return.
    Done,
}

/// The reply to one command, as sent over JSON transports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
// One is made per command and turned into JSON at once; its size is no matter.
#[allow(clippy::large_enum_variant)]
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
    pub boxes: u64,
    #[ts(type = "number")]
    pub tags: u64,
    #[ts(type = "number")]
    pub filters: u64,
}

impl From<lalia_core::Status> for StatusInfo {
    fn from(s: lalia_core::Status) -> Self {
        Self {
            schema_version: s.schema_version,
            messages: s.messages,
            stored_messages: s.stored_messages,
            accounts: s.accounts,
            boxes: s.boxes,
            tags: s.tags,
            filters: s.filters,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ImportKind {
    /// One mbox file.
    Mbox,
    /// A directory of mbox files with `.sbd` subfolders (Thunderbird).
    MboxTree,
    /// A Maildir or Maildir++ tree.
    Maildir,
}

impl From<ImportKind> for lalia_core::import::ImportKind {
    fn from(k: ImportKind) -> Self {
        match k {
            ImportKind::Mbox => Self::Mbox,
            ImportKind::MboxTree => Self::MboxTree,
            ImportKind::Maildir => Self::Maildir,
        }
    }
}

impl From<lalia_core::import::ImportKind> for ImportKind {
    fn from(k: lalia_core::import::ImportKind) -> Self {
        use lalia_core::import::ImportKind as K;
        match k {
            K::Mbox => Self::Mbox,
            K::MboxTree => Self::MboxTree,
            K::Maildir => Self::Maildir,
        }
    }
}

/// What an import did, or would do in a dry run. Counts only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ImportReport {
    pub kind: Option<ImportKind>,
    pub dry_run: bool,
    #[ts(type = "number")]
    pub folders: u64,
    #[ts(type = "number")]
    pub messages: u64,
    #[ts(type = "number")]
    pub imported: u64,
    #[ts(type = "number")]
    pub already_present: u64,
    #[ts(type = "number")]
    pub skipped_expunged: u64,
    #[ts(type = "number")]
    pub skipped_partial: u64,
    #[ts(type = "number")]
    pub skipped_trashed: u64,
    #[ts(type = "number")]
    pub bytes: u64,
    /// Error counts by category.
    #[ts(type = "Record<string, number>")]
    pub errors: std::collections::BTreeMap<String, u64>,
}

impl From<lalia_core::import::ImportReport> for ImportReport {
    fn from(r: lalia_core::import::ImportReport) -> Self {
        Self {
            kind: r.kind.map(Into::into),
            dry_run: r.dry_run,
            folders: r.folders,
            messages: r.messages,
            imported: r.imported,
            already_present: r.already_present,
            skipped_expunged: r.skipped_expunged,
            skipped_partial: r.skipped_partial,
            skipped_trashed: r.skipped_trashed,
            bytes: r.bytes,
            errors: r.errors,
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
    Keyring,
    Tls,
    Server,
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
            K::Keyring => ErrorKind::Keyring,
            K::Tls => ErrorKind::Tls,
            K::Server => ErrorKind::Server,
        };
        Self {
            kind,
            message: e.message,
        }
    }
}
