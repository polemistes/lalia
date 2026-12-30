// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! `lalia`: the command-line interface to the Lalia core. Every feature is
//! reachable from here, through the same dispatch function the UI uses.

mod bench;
#[cfg(feature = "dev-bridge")]
mod bridge;
mod dev;
mod organize;
mod pretend;

use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use lalia_api::{
    BulkAction, BulkRequest, Command, ContactAddress, ContactInput, DuplicateOptions, HtmlMail,
    ImportKind, PeopleSort, Reply, Response, Scope, SearchTarget, Skin, ViewInput, dispatch,
    dispatch_json,
};
use lalia_core::Core;

#[derive(Parser)]
#[command(name = "lalia", version, about = "Lalia mail client, command line")]
struct Cli {
    /// Data directory. Default: $LALIA_DATA_DIR, or the platform's data
    /// directory followed by "lalia".
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Check that the core answers.
    Ping,
    /// Show counts for the data directory.
    Status,
    /// Import mail from an mbox file, a Thunderbird folder tree or a
    /// Maildir. The source is only read. Prints a report with counts.
    Import {
        path: PathBuf,
        /// mbox, mbox-tree or maildir. Detected when left out.
        #[arg(long, value_parser = parse_kind)]
        kind: Option<ImportKind>,
        /// Read, parse and count what would be imported without writing
        /// anything.
        #[arg(long)]
        dry_run: bool,
        /// Stop after this many messages: a sample of a large store.
        #[arg(long)]
        limit: Option<u64>,
    },
    /// Search with the query language, such as
    /// `from:anna has:attachment after:2024 group:sender`.
    Search {
        query: String,
        #[command(flatten)]
        page: PageArgs,
        #[command(flatten)]
        scope: organize::ScopeArgs,
    },
    /// List, show, save, delete and run views.
    #[command(subcommand)]
    Views(ViewsCmd),
    /// Boxes: the places received mail is sorted into.
    #[command(subcommand, name = "box", alias = "boxes")]
    Boxes(organize::BoxCmd),
    /// Filters: one ordered list of rules that put mail in boxes and add
    /// tags.
    #[command(subcommand, name = "rule", alias = "rules")]
    Rules(organize::RuleCmd),
    /// Tags, which follow the mail to servers as IMAP keywords.
    #[command(subcommand, name = "tag", alias = "tags")]
    Tags(organize::TagCmd),
    /// The addresses found in mail: list, hide, add to the address book.
    #[command(subcommand)]
    People(organize::PeopleCmd),
    /// Find duplicates, and move the extra copies to the trash.
    #[command(subcommand, alias = "dup")]
    Duplicates(DuplicatesCmd),
    /// Act on all messages a query selects: trash, restore, mark read or
    /// unread, flag, unflag, move to a box or the Inbox, add or remove a
    /// tag. Undoable.
    #[command(subcommand)]
    Bulk(BulkCmd),
    /// The address book: contacts, groups, suggestions, vCard.
    #[command(subcommand)]
    Contacts(ContactsCmd),
    /// Save attachments and make thumbnails.
    #[command(subcommand, alias = "att")]
    Attachments(AttachmentsCmd),
    /// Empty the trash.
    #[command(subcommand)]
    Trash(TrashCmd),
    /// Mail accounts. Passwords go to the OS keyring.
    #[command(subcommand)]
    Accounts(AccountsCmd),
    /// Check mail: sync with the IMAP server, one account or all. The
    /// report says which new mail is worth announcing (`new_mail`).
    Sync {
        #[arg(long, conflicts_with = "due")]
        account: Option<String>,
        /// Only the accounts whose automatic check is due (see `accounts
        /// add --check-interval`).
        #[arg(long)]
        due: bool,
    },
    /// Do what the app does while it is open: check the accounts when they
    /// are due, watch the servers so that new mail is here when it arrives
    /// (IMAP IDLE), and send changes made in this data directory by this
    /// program as they are made. Prints one line of JSON for every check
    /// (`check`), for every report of a watcher (`watch`) and whenever a
    /// watcher starts doing something else (`state`). Runs until
    /// interrupted.
    Watch {
        /// Stop after this many seconds.
        #[arg(long = "for", value_name = "SECONDS")]
        seconds: Option<u64>,
    },
    /// List an account's folders.
    Folders { account: String },
    /// Server changes waiting to be sent: list, retry failed, cancel.
    #[command(subcommand)]
    Ops(OpsCmd),
    /// Keep boxes, filters, tags, views and contacts the same on all your
    /// devices, through a folder on one account's server.
    #[command(subcommand)]
    DeviceSync(DeviceSyncCmd),
    /// Send a message, from flags or from a draft in JSON. Use --dry-run to
    /// check it first.
    Send(SendArgs),
    /// Print the draft (JSON) a mail link asks for. Sends nothing.
    Mailto { link: String },
    /// Print a draft (JSON) that replies to or forwards a message; edit it
    /// and pass it to `send --draft`.
    Reply {
        message: i64,
        /// Reply to all recipients.
        #[arg(long, conflicts_with = "forward")]
        all: bool,
        #[arg(long)]
        forward: bool,
        #[arg(long)]
        account: Option<String>,
    },
    /// Show one message: headers, text and attachments.
    Show {
        id: i64,
        /// Load remote pictures in the HTML (with --json).
        #[arg(long)]
        allow_remote: bool,
        /// HTML in the skin's style (with --json). Left out, it is as the
        /// settings say.
        #[arg(long)]
        restyled: bool,
        /// HTML as it was sent (with --json).
        #[arg(long, conflicts_with = "restyled")]
        as_sent: bool,
        /// Print everything the reader gets, as JSON, with sanitized HTML.
        #[arg(long)]
        json: bool,
    },
    /// Mark messages read, unread, flagged or unflagged (no undo record).
    Mark {
        #[arg(required = true)]
        ids: Vec<i64>,
        #[arg(long, conflicts_with = "unread")]
        read: bool,
        #[arg(long)]
        unread: bool,
        #[arg(long, conflicts_with = "unflag")]
        flag: bool,
        #[arg(long)]
        unflag: bool,
    },
    /// Move mail between this device and the server. Changes on the
    /// server are queued and carried out at the next sync.
    #[command(subcommand, name = "move")]
    Move(MoveCmd),
    /// Show or change settings.
    #[command(subcommand)]
    Settings(SettingsCmd),
    /// Parse query text into a syntax tree, or print a tree as text.
    #[command(subcommand)]
    Query(QueryCmd),
    /// Send a raw API command as JSON (or "-" to read it from stdin) and
    /// print the reply as JSON.
    Api { json: String },
    /// Development tools: fixtures, test servers.
    #[command(subcommand)]
    Dev(dev::DevCmd),
}

#[derive(clap::Args)]
struct PageArgs {
    /// List attachments instead of messages.
    #[arg(long)]
    attachments: bool,
    #[arg(long, default_value_t = 0)]
    offset: u64,
    /// Rows to show; 0 shows only the counts.
    #[arg(long, default_value_t = 50)]
    limit: u64,
    /// Print the full result as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum ViewsCmd {
    /// List all views.
    List,
    /// Show one view (id or built-in key such as inbox) as JSON.
    Show { id: String },
    /// Create a view, or change it with --id. Prints the saved view.
    Save {
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        name: String,
        /// Query text; group: and sort: are stored as the view's grouping
        /// and sort.
        #[arg(long, default_value = "")]
        query: String,
        /// The view lists attachments.
        #[arg(long)]
        attachments: bool,
        /// Layout settings as a JSON object.
        #[arg(long, default_value = "{}")]
        layout: String,
    },
    /// Delete a saved view.
    Delete { id: String },
    /// Run a view, optionally narrowed by --query.
    Run {
        id: String,
        #[arg(long)]
        query: Option<String>,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long, default_value_t = 50)]
        limit: u64,
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        scope: organize::ScopeArgs,
    },
}

/// Run a command and print its response as JSON.
async fn dispatch_print(core: &Arc<Core>, cmd: Command) -> Result<()> {
    match dispatch(core, cmd).await? {
        Response::Done => Ok(()),
        Response::Count { count } => {
            println!("{count}");
            Ok(())
        }
        r => {
            // Print the response's data without the type tag.
            let v = serde_json::to_value(&r)?;
            print_json(&v["data"])
        }
    }
}

#[derive(Subcommand)]
enum DuplicatesCmd {
    /// List duplicate groups as JSON.
    Find {
        /// Only groups with a message matching this query.
        #[arg(long)]
        query: Option<String>,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long, default_value_t = 100)]
        limit: u64,
    },
    /// Move separate duplicates to the trash, keeping one of each group.
    Trash {
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum BulkCmd {
    /// Run an action: trash, restore, mark-read, mark-unread, flag, unflag,
    /// move-to-box (with --box), to-inbox, add-tag or remove-tag (with
    /// --tag).
    Run {
        action: String,
        query: String,
        #[arg(long = "box", value_name = "BOX")]
        target: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Undo an action by its id.
    Undo { action_id: i64 },
    /// Recent actions.
    Log {
        #[arg(long, default_value_t = 20)]
        limit: u64,
    },
}

#[derive(Subcommand)]
enum ContactsCmd {
    /// List contacts, optionally those matching TEXT or in --group.
    List {
        #[arg(default_value = "")]
        text: String,
        #[arg(long)]
        group: Option<String>,
        /// name, or recent for the newest mail first.
        #[arg(long, default_value = "name", value_parser = organize::parse_sort)]
        sort: PeopleSort,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long, default_value_t = 100)]
        limit: u64,
    },
    /// Show one contact as JSON.
    Show { id: String },
    /// Add a contact.
    Add {
        #[arg(long, default_value = "")]
        name: String,
        #[arg(long = "email")]
        emails: Vec<String>,
        #[arg(long = "group")]
        groups: Vec<String>,
        #[arg(long, default_value = "")]
        notes: String,
    },
    /// Delete a contact.
    Delete { id: String },
    /// Merge contacts into TARGET.
    Merge {
        target: String,
        #[arg(required = true)]
        others: Vec<String>,
    },
    /// Sets of contacts that look like the same person.
    Candidates,
    /// List groups.
    Groups,
    /// Create a group, or rename one with --id.
    SaveGroup {
        name: String,
        #[arg(long)]
        id: Option<String>,
    },
    /// Delete a group (its contacts stay).
    DeleteGroup { group: String },
    /// Add contacts to a group, or remove them with --remove.
    Members {
        group: String,
        #[arg(required = true)]
        contact_ids: Vec<String>,
        #[arg(long)]
        remove: bool,
    },
    /// Addresses from mail offered as new contacts.
    Suggestions {
        #[arg(long, default_value_t = 50)]
        limit: u64,
    },
    /// Make a contact from a suggested address.
    Accept { address: String },
    /// Count the addresses in mail again.
    Harvest,
    /// Import a vCard file.
    Import {
        path: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
    /// Export contacts to a vCard file.
    Export {
        path: PathBuf,
        /// Replace the file if it exists.
        #[arg(long)]
        replace: bool,
    },
}

#[derive(Subcommand)]
enum AttachmentsCmd {
    /// Save attachments (their ids from `search --attachments`) into a
    /// folder, each under its own name, or one of them to a file.
    Save {
        #[arg(required_unless_present = "message")]
        ids: Vec<i64>,
        /// Save every file of this message.
        #[arg(long, conflicts_with = "ids")]
        message: Option<i64>,
        /// Folder, or for one attachment also a file. Default: the current
        /// folder.
        #[arg(long, default_value = ".")]
        out: PathBuf,
        /// Replace the file given with --out if it exists.
        #[arg(long)]
        replace: bool,
    },
    /// Make thumbnails for images that have none.
    Thumbnails {
        #[arg(long, default_value_t = 1000)]
        limit: u64,
    },
}

#[derive(clap::Args)]
struct SendArgs {
    /// A draft as JSON, from a file or "-" for stdin. Other flags are
    /// ignored when this is given, except --dry-run.
    #[arg(long)]
    draft: Option<String>,
    #[arg(long)]
    account: Option<String>,
    /// Recipient, as an address or "Name <address>". Repeat for more, or
    /// give a list as `lalia people recipients` prints it.
    #[arg(long)]
    to: Vec<String>,
    #[arg(long)]
    cc: Vec<String>,
    #[arg(long)]
    bcc: Vec<String>,
    #[arg(long, default_value = "")]
    subject: String,
    /// The text, or "-" to read it from stdin.
    #[arg(long, default_value = "")]
    text: String,
    /// A file to attach. Repeat for more.
    #[arg(long)]
    attach: Vec<String>,
    /// The id of the message this answers.
    #[arg(long)]
    in_reply_to: Option<i64>,
    #[arg(long)]
    dry_run: bool,
    /// Send nothing if the app would ask first: the report then has
    /// `ask_bcc`, because many recipients would see each other's addresses.
    #[arg(long)]
    careful: bool,
}

/// What is given with --to, --cc or --bcc: each may hold several.
fn recipients(list: &[String]) -> Vec<lalia_api::Recipient> {
    list.iter()
        .flat_map(|s| lalia_core::people::parse_recipients(s))
        .map(|p| lalia_api::Recipient {
            name: p.name,
            address: p.address,
        })
        .collect()
}

fn draft_from(a: SendArgs) -> Result<lalia_api::Draft> {
    if let Some(src) = a.draft {
        let text = if src == "-" {
            read_arg(src)?
        } else {
            std::fs::read_to_string(&src).with_context(|| format!("read {src}"))?
        };
        return serde_json::from_str(&text).context("the draft is not valid JSON");
    }
    Ok(lalia_api::Draft {
        account: a.account.context("--account is needed (or --draft)")?,
        to: recipients(&a.to),
        cc: recipients(&a.cc),
        bcc: recipients(&a.bcc),
        subject: a.subject,
        text: read_arg(a.text)?,
        html: None,
        in_reply_to: a.in_reply_to,
        attachments: a
            .attach
            .into_iter()
            .map(|path| lalia_api::DraftAttachment::File { path })
            .collect(),
    })
}

#[derive(clap::Args)]
struct AccountArgs {
    /// Mail address.
    #[arg(long)]
    email: String,
    /// Display name. Default: the address.
    #[arg(long, default_value = "")]
    name: String,
    /// Login name. Default: the address.
    #[arg(long, default_value = "")]
    username: String,
    #[arg(long)]
    imap_host: Option<String>,
    #[arg(long, default_value_t = 993)]
    imap_port: u16,
    /// tls, starttls, or none (only for servers on this machine).
    #[arg(long, default_value = "tls", value_parser = parse_security)]
    imap_security: lalia_api::Security,
    #[arg(long)]
    smtp_host: Option<String>,
    #[arg(long, default_value_t = 465)]
    smtp_port: u16,
    #[arg(long, default_value = "tls", value_parser = parse_security)]
    smtp_security: lalia_api::Security,
    /// SHA-256 of a self-signed server certificate to trust.
    #[arg(long)]
    tls_pin: Option<String>,
    /// Read the password from the first line of standard input. It is
    /// never taken from the command line.
    #[arg(long)]
    password_stdin: bool,
    /// Do not check this account's mail automatically.
    #[arg(long)]
    no_auto_check: bool,
    /// Minutes between automatic checks.
    #[arg(long, default_value_t = lalia_core::accounts::DEFAULT_CHECK_INTERVAL)]
    check_interval: u32,
    /// Do not announce this account's new mail.
    #[arg(long)]
    no_notify: bool,
}

#[derive(Subcommand)]
enum AccountsCmd {
    List,
    Show {
        id: String,
    },
    Add {
        #[command(flatten)]
        args: AccountArgs,
    },
    /// Change an account. Settings not given are reset to their defaults,
    /// except the password, which is kept unless --password-stdin is given.
    Set {
        id: String,
        #[command(flatten)]
        args: AccountArgs,
    },
    /// Remove an account. Mail only on its server goes to the trash; the
    /// server is not touched.
    Delete {
        id: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Log in to check the settings. Prints the number of folders.
    Test {
        id: String,
    },
}

#[derive(Subcommand)]
enum OpsCmd {
    List {
        #[arg(long)]
        account: Option<String>,
    },
    /// Queue failed changes again.
    Retry {
        #[arg(long)]
        account: Option<String>,
    },
    Cancel {
        id: i64,
    },
}

#[derive(Subcommand)]
enum DeviceSyncCmd {
    /// Whether it is on, through which account, and how the last sync went.
    Status,
    /// Turn it on through this account's server.
    On { account: String },
    /// Turn it off. The folder on the server is left alone.
    Off,
    /// Sync now. Mail sync of the account does this too.
    Run,
}

#[derive(Subcommand)]
enum MoveCmd {
    /// Keep matching mail on this device and remove it from the server
    /// (after verifying the local copy).
    Device {
        query: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Put matching mail kept on this device on a server folder.
    Server {
        query: String,
        #[arg(long)]
        account: String,
        #[arg(long, default_value = "INBOX")]
        folder: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Move matching mail to another folder of the same account.
    Folder {
        query: String,
        #[arg(long)]
        account: String,
        #[arg(long)]
        folder: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Delete matching mail from the server; the local copy goes to the
    /// trash.
    Delete {
        query: String,
        #[arg(long)]
        dry_run: bool,
    },
}

fn parse_security(s: &str) -> Result<lalia_api::Security, String> {
    match s {
        "tls" => Ok(lalia_api::Security::Tls),
        "starttls" => Ok(lalia_api::Security::Starttls),
        "none" => Ok(lalia_api::Security::None),
        _ => Err("expected tls, starttls or none".into()),
    }
}

fn account_input(id: Option<String>, a: AccountArgs) -> Result<lalia_api::AccountInput> {
    let password = if a.password_stdin {
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .context("read the password")?;
        Some(line.trim_end_matches(['\r', '\n']).to_string())
    } else {
        None
    };
    let server = |h: Option<String>, port, security| {
        h.map(|host| lalia_api::ServerSettings {
            host,
            port,
            security,
        })
    };
    Ok(lalia_api::AccountInput {
        id,
        name: a.name,
        email: a.email,
        imap: server(a.imap_host, a.imap_port, a.imap_security),
        smtp: server(a.smtp_host, a.smtp_port, a.smtp_security),
        username: a.username,
        auth_method: Default::default(),
        tls_pin: a.tls_pin,
        password,
        check_automatically: !a.no_auto_check,
        check_interval_minutes: a.check_interval,
        notify_new_mail: !a.no_notify,
    })
}

#[derive(Subcommand)]
enum TrashCmd {
    /// Remove for good what has been in the trash longer than the retention
    /// period.
    Empty {
        #[arg(long)]
        older_than_days: Option<u32>,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum SettingsCmd {
    Show,
    Set {
        #[arg(long)]
        trash_retention_days: Option<u32>,
        /// How the app looks.
        #[arg(long, value_enum)]
        skin: Option<SkinArg>,
        /// How HTML mail opens: as the skin does it, in the skin's style,
        /// or as it was sent.
        #[arg(long, value_enum)]
        html_mail: Option<HtmlMailArg>,
        /// Scanlines and glow, in the skins that have them.
        #[arg(long)]
        screen_effects: Option<bool>,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum SkinArg {
    Standard,
    Amber,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum HtmlMailArg {
    Skin,
    Restyled,
    AsSent,
}

fn bulk_action(name: &str, target: Option<String>, tag: Option<String>) -> Result<BulkAction> {
    let tag = || tag.context("this action needs --tag");
    Ok(match name {
        "trash" => BulkAction::Trash,
        "restore" => BulkAction::Restore,
        "mark-read" | "read" => BulkAction::MarkRead,
        "mark-unread" | "unread" => BulkAction::MarkUnread,
        "flag" => BulkAction::Flag,
        "unflag" => BulkAction::Unflag,
        "move-to-box" => BulkAction::MoveToBox {
            target: target.context("this action needs --box")?,
        },
        "to-inbox" => BulkAction::ToInbox,
        "add-tag" => BulkAction::AddTag { tag: tag()? },
        "remove-tag" => BulkAction::RemoveTag { tag: tag()? },
        _ => bail!(
            "unknown action '{name}': use trash, restore, mark-read, mark-unread, flag, unflag, move-to-box, to-inbox, add-tag or remove-tag"
        ),
    })
}

#[derive(Subcommand)]
enum QueryCmd {
    /// Print the syntax tree of query text as JSON.
    Parse { text: String },
    /// Read a syntax tree as JSON (or "-" for stdin) and print query text.
    Print { json: String },
}

fn read_arg(s: String) -> Result<String> {
    if s == "-" {
        let mut out = String::new();
        std::io::stdin().read_to_string(&mut out)?;
        Ok(out)
    } else {
        Ok(s)
    }
}

/// A short date for result lists: YYYY-MM-DD in UTC.
fn short_date(ts: i64) -> String {
    let (y, m, d) = lalia_core::time::civil_from_days(ts.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

fn print_result(r: &lalia_api::SearchResult, json: bool) -> Result<()> {
    if json {
        return print_json(r);
    }
    println!("{} matching", r.total);
    for g in &r.groups {
        println!("  {:30} {}", clip(&g.key, 30), g.count);
    }
    let mut group: Option<&str> = None;
    for m in &r.messages {
        if m.group.as_deref() != group {
            group = m.group.as_deref();
            println!("== {}", group.unwrap_or(""));
        }
        let from = if m.from_name.is_empty() {
            &m.from_addr
        } else {
            &m.from_name
        };
        println!(
            "{:>7} {} {}{} {:24} {}",
            m.id,
            short_date(m.date),
            if m.is_read { ' ' } else { '*' },
            if m.has_attachments { '@' } else { ' ' },
            clip(from, 24),
            clip(&m.subject, 70)
        );
    }
    for a in &r.attachments {
        if a.group.as_deref() != group {
            group = a.group.as_deref();
            println!("== {}", group.unwrap_or(""));
        }
        println!(
            "{:>7} {} {:>9} {:24} {}",
            a.message_id,
            short_date(a.date),
            a.size,
            clip(&a.mime_type, 24),
            clip(&a.filename, 60)
        );
    }
    Ok(())
}

fn print_message(m: &lalia_api::MessageDetail) {
    let list = |v: &[lalia_api::HeaderAddress]| {
        v.iter()
            .map(|a| {
                if a.name.is_empty() {
                    a.address.clone()
                } else {
                    format!("{} <{}>", a.name, a.address)
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    for (k, v) in [("From", &m.from), ("To", &m.to), ("Cc", &m.cc)] {
        if !v.is_empty() {
            println!("{k}: {}", list(v));
        }
    }
    println!("Date: {}", short_date(m.date));
    println!("Subject: {}", m.subject);
    let place = match (m.kept, m.places.is_empty()) {
        (true, true) => "this device".to_owned(),
        (true, false) => "this device and server".to_owned(),
        (false, false) => "server".to_owned(),
        (false, true) => "cache only".to_owned(),
    };
    println!("Location: {place}");
    for p in &m.places {
        println!("  {} / {}", p.account_name, p.folder);
    }
    if let Some(b) = &m.placement {
        println!("Box: {}", b.name);
    }
    if !m.tags.is_empty() {
        let names: Vec<&str> = m.tags.iter().map(|t| t.name.as_str()).collect();
        println!("Tags: {}", names.join(", "));
    }
    println!();
    if m.available {
        println!("{}", m.text.trim_end());
    } else {
        println!("(the body has not been downloaded)");
    }
    if !m.attachments.is_empty() {
        println!();
        for a in &m.attachments {
            println!(
                "[{}] {} ({}, {} bytes{})",
                a.id,
                if a.filename.is_empty() {
                    "(no name)"
                } else {
                    &a.filename
                },
                a.mime_type,
                a.size,
                if a.is_inline { ", inline" } else { "" }
            );
        }
    }
}

fn parse_kind(s: &str) -> Result<ImportKind, String> {
    match s {
        "mbox" => Ok(ImportKind::Mbox),
        "mbox-tree" | "thunderbird" => Ok(ImportKind::MboxTree),
        "maildir" => Ok(ImportKind::Maildir),
        _ => Err("expected mbox, mbox-tree or maildir".into()),
    }
}

fn open_core(data_dir: Option<PathBuf>) -> Result<Arc<Core>> {
    let dir = match data_dir {
        Some(d) => d,
        None => lalia_core::paths::default_data_dir()
            .context("no data directory: pass --data-dir or set LALIA_DATA_DIR")?,
    };
    Ok(Arc::new(Core::open(&dir)?))
}

fn print_json<T: serde::Serialize>(v: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

/// `lalia watch`: the checks at intervals and the watch over the servers,
/// as lines of JSON, until interrupted or for `limit`.
async fn watch(core: &Arc<Core>, limit: Option<std::time::Duration>) -> Result<()> {
    use std::io::Write;
    use std::time::{Duration, Instant};
    // How often the core is asked whether a check is due, as in the app.
    const DUE_EVERY: Duration = Duration::from_secs(30);
    let line = |v: serde_json::Value| -> Result<()> {
        let mut out = std::io::stdout().lock();
        writeln!(out, "{v}")?;
        // Whoever reads the lines gets each one when it is written.
        out.flush()?;
        Ok(())
    };
    let outcomes =
        |r: Response| -> Result<serde_json::Value> { Ok(serde_json::to_value(&r)?["data"].take()) };
    let end = limit.map(|d| Instant::now() + d);
    let over = |extra: Duration| end.is_some_and(|e| Instant::now() + extra >= e);
    let interrupted = tokio::signal::ctrl_c();
    tokio::pin!(interrupted);
    // The first call starts the watch and says where its news begins.
    let Response::Watch(start) = dispatch(core, Command::Watch { after: None }).await? else {
        bail!("unexpected answer to watch");
    };
    let mut after = start.seq;
    let mut states = Vec::new();
    let mut startup = true;
    let mut due_at = Instant::now();
    loop {
        if Instant::now() >= due_at {
            let checked = tokio::select! {
                r = dispatch(core, Command::SyncDue { startup }) => r?,
                _ = &mut interrupted => break,
            };
            startup = false;
            due_at = Instant::now() + DUE_EVERY;
            let checked = outcomes(checked)?;
            if checked.as_array().is_some_and(|a| !a.is_empty()) {
                line(serde_json::json!({"check": checked}))?;
            }
        }
        let now = core.watch_states();
        if now != states {
            for s in now.iter().filter(|s| !states.contains(s)) {
                line(serde_json::json!({"state": s}))?;
            }
            states = now;
        }
        if over(Duration::ZERO) {
            break;
        }
        let news = tokio::select! {
            n = core.watch_news(Some(after), Duration::from_millis(250)) => n,
            _ = &mut interrupted => break,
        };
        after = news.seq;
        for report in news.reports {
            line(serde_json::json!({"watch": report}))?;
        }
    }
    core.stop_watch().await;
    Ok(())
}

async fn run(cli: Cli) -> Result<()> {
    match cli.cmd {
        Cmd::Ping => {
            let core = open_core(cli.data_dir)?;
            match dispatch(&core, Command::Ping).await? {
                Response::Pong { version } => println!("pong {version}"),
                r => bail!("unexpected response {r:?}"),
            }
        }
        Cmd::Status => {
            let core = open_core(cli.data_dir)?;
            match dispatch(&core, Command::Status).await? {
                Response::Status(s) => print_json(&s)?,
                r => bail!("unexpected response {r:?}"),
            }
        }
        Cmd::Import {
            path,
            kind,
            dry_run,
            limit,
        } => {
            let core = open_core(cli.data_dir)?;
            let cmd = Command::Import {
                path: path.to_string_lossy().into_owned(),
                kind,
                dry_run,
                limit,
            };
            match dispatch(&core, cmd).await? {
                Response::Import(r) => print_json(&r)?,
                r => bail!("unexpected response {r:?}"),
            }
        }
        Cmd::Search { query, page, scope } => {
            let core = open_core(cli.data_dir)?;
            let scope = scope.resolve(&core)?;
            let cmd = Command::Search {
                query,
                target: if page.attachments {
                    SearchTarget::Attachments
                } else {
                    SearchTarget::Messages
                },
                offset: page.offset,
                limit: page.limit,
                counts: true,
                scope,
            };
            match dispatch(&core, cmd).await? {
                Response::Search(r) => print_result(&r, page.json)?,
                r => bail!("unexpected response {r:?}"),
            }
        }
        Cmd::Views(cmd) => {
            let core = open_core(cli.data_dir)?;
            match cmd {
                ViewsCmd::List => match dispatch(&core, Command::ListViews).await? {
                    Response::Views(vs) => {
                        for v in vs {
                            let id = v.builtin.clone().unwrap_or(v.id);
                            let mut q = v.query;
                            if let Some(g) = v.grouping {
                                q = format!("{q} group:{g}").trim().to_owned();
                            }
                            if let Some(s) = v.sort {
                                q = format!("{q} sort:{s}").trim().to_owned();
                            }
                            println!("{id:36}  {:24} {q}", clip(&v.name, 24));
                        }
                    }
                    r => bail!("unexpected response {r:?}"),
                },
                ViewsCmd::Show { id } => match dispatch(&core, Command::GetView { id }).await? {
                    Response::View(v) => print_json(&v)?,
                    r => bail!("unexpected response {r:?}"),
                },
                ViewsCmd::Save {
                    id,
                    name,
                    query,
                    attachments,
                    layout,
                } => {
                    let layout = serde_json::from_str(&layout).context("--layout is not JSON")?;
                    let input = ViewInput {
                        id,
                        name,
                        target: if attachments {
                            SearchTarget::Attachments
                        } else {
                            SearchTarget::Messages
                        },
                        query,
                        grouping: None,
                        sort: None,
                        layout,
                    };
                    match dispatch(&core, Command::SaveView(input)).await? {
                        Response::View(v) => print_json(&v)?,
                        r => bail!("unexpected response {r:?}"),
                    }
                }
                ViewsCmd::Delete { id } => {
                    dispatch(&core, Command::DeleteView { id }).await?;
                }
                ViewsCmd::Run {
                    id,
                    query,
                    offset,
                    limit,
                    json,
                    scope,
                } => {
                    let cmd = Command::RunView {
                        id,
                        query,
                        offset,
                        limit,
                        scope: scope.resolve(&core)?,
                    };
                    match dispatch(&core, cmd).await? {
                        Response::Search(r) => print_result(&r, json)?,
                        r => bail!("unexpected response {r:?}"),
                    }
                }
            }
        }
        Cmd::Boxes(cmd) => organize::boxes(&open_core(cli.data_dir)?, cmd).await?,
        Cmd::Rules(cmd) => organize::rules(&open_core(cli.data_dir)?, cmd).await?,
        Cmd::Tags(cmd) => organize::tags(&open_core(cli.data_dir)?, cmd).await?,
        Cmd::People(cmd) => organize::people(&open_core(cli.data_dir)?, cmd).await?,
        Cmd::Duplicates(cmd) => {
            let core = open_core(cli.data_dir)?;
            let cmd = match cmd {
                DuplicatesCmd::Find {
                    query,
                    offset,
                    limit,
                } => Command::FindDuplicates(DuplicateOptions {
                    query,
                    offset,
                    limit,
                }),
                DuplicatesCmd::Trash { query, dry_run } => {
                    Command::TrashDuplicates { query, dry_run }
                }
            };
            dispatch_print(&core, cmd).await?;
        }
        Cmd::Bulk(cmd) => {
            let core = open_core(cli.data_dir)?;
            let cmd = match cmd {
                BulkCmd::Run {
                    action,
                    query,
                    target,
                    tag,
                    dry_run,
                } => Command::Bulk(BulkRequest {
                    action: bulk_action(&action, target, tag)?,
                    query,
                    scope: Scope::default(),
                    dry_run,
                }),
                BulkCmd::Undo { action_id } => Command::UndoBulk { action_id },
                BulkCmd::Log { limit } => Command::ListBulkActions { limit },
            };
            dispatch_print(&core, cmd).await?;
        }
        Cmd::Contacts(cmd) => {
            let core = open_core(cli.data_dir)?;
            let cmd = match cmd {
                ContactsCmd::List {
                    text,
                    group,
                    sort,
                    offset,
                    limit,
                } => {
                    match dispatch(
                        &core,
                        Command::ListContacts {
                            text,
                            group,
                            sort,
                            offset,
                            limit,
                        },
                    )
                    .await?
                    {
                        Response::Contacts(l) => {
                            println!("{} contacts", l.total);
                            for c in l.contacts {
                                let addrs: Vec<&str> =
                                    c.addresses.iter().map(|a| a.address.as_str()).collect();
                                println!(
                                    "{}  {:28} {}",
                                    c.id,
                                    clip(&c.display_name, 28),
                                    addrs.join(", ")
                                );
                            }
                        }
                        r => bail!("unexpected response {r:?}"),
                    }
                    return Ok(());
                }
                ContactsCmd::Show { id } => Command::GetContact { id },
                ContactsCmd::Add {
                    name,
                    emails,
                    groups,
                    notes,
                } => Command::SaveContact(ContactInput {
                    id: None,
                    display_name: name,
                    notes,
                    addresses: emails
                        .into_iter()
                        .map(|address| ContactAddress {
                            address,
                            label: String::new(),
                        })
                        .collect(),
                    groups,
                    extra: Vec::new(),
                }),
                ContactsCmd::Delete { id } => Command::DeleteContact { id },
                ContactsCmd::Merge { target, others } => Command::MergeContacts { target, others },
                ContactsCmd::Candidates => Command::MergeCandidates,
                ContactsCmd::Groups => Command::ListContactGroups,
                ContactsCmd::SaveGroup { name, id } => Command::SaveContactGroup { id, name },
                ContactsCmd::DeleteGroup { group } => Command::DeleteContactGroup { id: group },
                ContactsCmd::Members {
                    group,
                    contact_ids,
                    remove,
                } => Command::SetGroupMembers {
                    group,
                    contact_ids,
                    remove,
                },
                ContactsCmd::Suggestions { limit } => Command::ContactSuggestions { limit },
                ContactsCmd::Accept { address } => Command::AcceptSuggestion { address },
                ContactsCmd::Harvest => Command::HarvestAddresses,
                ContactsCmd::Import { path, dry_run } => Command::ImportVcards {
                    path: path.to_string_lossy().into_owned(),
                    dry_run,
                },
                ContactsCmd::Export { path, replace } => Command::ExportVcards {
                    path: path.to_string_lossy().into_owned(),
                    ids: None,
                    replace,
                },
            };
            dispatch_print(&core, cmd).await?;
        }
        Cmd::Attachments(cmd) => {
            let core = open_core(cli.data_dir)?;
            let cmd = match cmd {
                AttachmentsCmd::Save {
                    ids,
                    message,
                    out,
                    replace,
                } => {
                    let out = out.to_string_lossy().into_owned();
                    match (message, ids.as_slice()) {
                        (None, &[id]) => Command::SaveAttachment {
                            id,
                            path: out,
                            replace,
                        },
                        (None, _) => Command::SaveAttachments { ids, folder: out },
                        (Some(m), _) => Command::SaveAttachments {
                            ids: core
                                .read_message(m, false)?
                                .attachments
                                .iter()
                                .filter(|a| !a.in_body)
                                .map(|a| a.id)
                                .collect(),
                            folder: out,
                        },
                    }
                }
                AttachmentsCmd::Thumbnails { limit } => Command::MakeThumbnails { limit },
            };
            dispatch_print(&core, cmd).await?;
        }
        Cmd::Accounts(cmd) => {
            let core = open_core(cli.data_dir)?;
            let cmd = match cmd {
                AccountsCmd::List => Command::ListAccounts,
                AccountsCmd::Show { id } => Command::GetAccount { id },
                AccountsCmd::Add { args } => Command::SaveAccount(account_input(None, args)?),
                AccountsCmd::Set { id, args } => {
                    Command::SaveAccount(account_input(Some(id), args)?)
                }
                AccountsCmd::Delete { id, dry_run } => Command::DeleteAccount { id, dry_run },
                AccountsCmd::Test { id } => Command::TestAccount { id },
            };
            dispatch_print(&core, cmd).await?;
        }
        Cmd::Sync { account, due } => {
            let core = open_core(cli.data_dir)?;
            let cmd = if due {
                Command::SyncDue { startup: false }
            } else {
                Command::Sync { account }
            };
            let r = dispatch(&core, cmd).await?;
            let failed = matches!(&r, Response::Sync(v) if v.iter().any(|o| o.error.is_some()));
            let v = serde_json::to_value(&r)?;
            print_json(&v["data"])?;
            if failed {
                bail!("sync failed for at least one account");
            }
        }
        Cmd::Watch { seconds } => {
            let core = open_core(cli.data_dir)?;
            watch(&core, seconds.map(std::time::Duration::from_secs)).await?;
        }
        Cmd::Folders { account } => {
            let core = open_core(cli.data_dir)?;
            dispatch_print(&core, Command::ListFolders { account }).await?;
        }
        Cmd::Ops(cmd) => {
            let core = open_core(cli.data_dir)?;
            let cmd = match cmd {
                OpsCmd::List { account } => Command::ListPendingOps { account },
                OpsCmd::Retry { account } => Command::RetryPendingOps { account },
                OpsCmd::Cancel { id } => Command::CancelPendingOp { id },
            };
            dispatch_print(&core, cmd).await?;
        }
        Cmd::DeviceSync(cmd) => {
            let core = open_core(cli.data_dir)?;
            let cmd = match cmd {
                DeviceSyncCmd::Status => Command::DeviceSyncStatus,
                DeviceSyncCmd::On { account } => Command::SetDeviceSync {
                    account: Some(account),
                },
                DeviceSyncCmd::Off => Command::SetDeviceSync { account: None },
                DeviceSyncCmd::Run => Command::DeviceSync,
            };
            dispatch_print(&core, cmd).await?;
        }
        Cmd::Send(args) => {
            let core = open_core(cli.data_dir)?;
            let (dry_run, careful) = (args.dry_run, args.careful);
            let draft = draft_from(args)?;
            dispatch_print(
                &core,
                Command::Send {
                    draft,
                    dry_run,
                    careful,
                },
            )
            .await?;
        }
        Cmd::Mailto { link } => {
            let core = open_core(cli.data_dir)?;
            dispatch_print(&core, Command::ParseMailto { link }).await?;
        }
        Cmd::Reply {
            message,
            all,
            forward,
            account,
        } => {
            let core = open_core(cli.data_dir)?;
            let kind = if forward {
                lalia_api::ReplyKind::Forward
            } else if all {
                lalia_api::ReplyKind::ReplyAll
            } else {
                lalia_api::ReplyKind::Reply
            };
            dispatch_print(
                &core,
                Command::ReplyDraft {
                    message,
                    kind,
                    account,
                },
            )
            .await?;
        }
        Cmd::Show {
            id,
            allow_remote,
            restyled,
            as_sent,
            json,
        } => {
            let core = open_core(cli.data_dir)?;
            let read = Command::ReadMessage {
                id,
                allow_remote,
                restyled: (restyled || as_sent).then_some(restyled),
            };
            let Response::Message(m) = dispatch(&core, read).await? else {
                anyhow::bail!("unexpected reply");
            };
            if json {
                print_json(&m)?;
            } else {
                print_message(&m);
            }
        }
        Cmd::Mark {
            ids,
            read,
            unread,
            flag,
            unflag,
        } => {
            let core = open_core(cli.data_dir)?;
            let pick = |yes: bool, no: bool| (yes || no).then_some(yes);
            let change = lalia_api::FlagChange {
                ids,
                read: pick(read, unread),
                flagged: pick(flag, unflag),
            };
            if change.read.is_none() && change.flagged.is_none() {
                anyhow::bail!("give --read, --unread, --flag or --unflag");
            }
            dispatch_print(&core, Command::SetFlags(change)).await?;
        }
        Cmd::Move(cmd) => {
            let core = open_core(cli.data_dir)?;
            let cmd = match cmd {
                MoveCmd::Device { query, dry_run } => Command::MoveToDevice {
                    query,
                    scope: Scope::default(),
                    dry_run,
                },
                MoveCmd::Server {
                    query,
                    account,
                    folder,
                    dry_run,
                } => Command::MoveToServer {
                    query,
                    scope: Scope::default(),
                    account,
                    folder,
                    dry_run,
                },
                MoveCmd::Folder {
                    query,
                    account,
                    folder,
                    dry_run,
                } => Command::MoveOnServer {
                    query,
                    scope: Scope::default(),
                    account,
                    folder,
                    dry_run,
                },
                MoveCmd::Delete { query, dry_run } => Command::DeleteFromServer {
                    query,
                    scope: Scope::default(),
                    dry_run,
                },
            };
            dispatch_print(&core, cmd).await?;
        }
        Cmd::Trash(TrashCmd::Empty {
            older_than_days,
            dry_run,
        }) => {
            let core = open_core(cli.data_dir)?;
            dispatch_print(
                &core,
                Command::EmptyTrash {
                    older_than_days,
                    dry_run,
                },
            )
            .await?;
        }
        Cmd::Settings(cmd) => {
            let core = open_core(cli.data_dir)?;
            match cmd {
                SettingsCmd::Show => dispatch_print(&core, Command::GetSettings).await?,
                SettingsCmd::Set {
                    trash_retention_days,
                    skin,
                    html_mail,
                    screen_effects,
                } => {
                    let mut s = match dispatch(&core, Command::GetSettings).await? {
                        Response::Settings(s) => s,
                        r => bail!("unexpected response {r:?}"),
                    };
                    if let Some(d) = trash_retention_days {
                        s.trash_retention_days = d;
                    }
                    if let Some(k) = skin {
                        s.skin = match k {
                            SkinArg::Standard => Skin::Standard,
                            SkinArg::Amber => Skin::Amber,
                        };
                    }
                    if let Some(h) = html_mail {
                        s.html_mail = match h {
                            HtmlMailArg::Skin => HtmlMail::Skin,
                            HtmlMailArg::Restyled => HtmlMail::Restyled,
                            HtmlMailArg::AsSent => HtmlMail::AsSent,
                        };
                    }
                    if let Some(e) = screen_effects {
                        s.screen_effects = e;
                    }
                    dispatch(&core, Command::SaveSettings(s.clone())).await?;
                    print_json(&s)?;
                }
            }
        }
        Cmd::Query(cmd) => {
            let core = open_core(cli.data_dir)?;
            match cmd {
                QueryCmd::Parse { text } => {
                    match dispatch(&core, Command::ParseQuery { text }).await? {
                        Response::Query(q) => print_json(&q)?,
                        r => bail!("unexpected response {r:?}"),
                    }
                }
                QueryCmd::Print { json } => {
                    let query = serde_json::from_str(&read_arg(json)?)
                        .context("not a query syntax tree")?;
                    match dispatch(&core, Command::PrintQuery { query }).await? {
                        Response::QueryText { text } => println!("{text}"),
                        r => bail!("unexpected response {r:?}"),
                    }
                }
            }
        }
        Cmd::Api { json } => {
            let core = open_core(cli.data_dir)?;
            let json = read_arg(json)?;
            let out = dispatch_json(&core, &json).await;
            println!("{out}");
            if matches!(serde_json::from_str::<Reply>(&out), Ok(Reply::Err(_))) {
                std::process::exit(1);
            }
        }
        #[cfg(feature = "dev-bridge")]
        Cmd::Dev(dev::DevCmd::Bridge { port, static_dir }) => {
            let core = open_core(cli.data_dir)?;
            bridge::serve(core, port, static_dir).await?;
        }
        Cmd::Dev(dev::DevCmd::Bench { runs, json }) => {
            let core = open_core(cli.data_dir)?;
            let timings = bench::run(core, runs).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&timings)?);
            } else {
                bench::print(&timings);
            }
        }
        Cmd::Dev(dev::DevCmd::Organize) => pretend::organize(&open_core(cli.data_dir)?)?,
        Cmd::Dev(cmd) => dev::run(cmd).await?,
    }
    Ok(())
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli).await {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}
