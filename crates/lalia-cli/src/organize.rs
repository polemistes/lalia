// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The commands that organize mail: boxes, filters (`rule`), tags and the
//! people in the address books (`people`), and the "Show only" options of
//! the view and search commands.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use lalia_api::{
    AddressFilter, Command, FoundKind, MailBoxInput, PeopleSort, Recipient, Response, RuleInput,
    Scope, ScopeLocation, TagInput, dispatch,
};
use lalia_core::Core;
use lalia_core::people::format_recipients;

use crate::{clip, dispatch_print, short_date};

/// "Show only": narrows what a view or a search shows.
#[derive(Args, Default)]
pub struct ScopeArgs {
    /// Where the mail is: anywhere, server (only on a server), device (only
    /// on this device) or both.
    #[arg(long, value_parser = parse_location, default_value = "anywhere")]
    location: ScopeLocation,
    /// Only this account's mail (name, address or id), or "none" for mail
    /// that belongs to no account. Repeat for more.
    #[arg(long = "account")]
    accounts: Vec<String>,
    /// Only mail from or to this address. Repeat for more.
    #[arg(long = "person", value_name = "ADDRESS")]
    people: Vec<String>,
    /// Only mail from or to this contact (its id). Repeat for more.
    #[arg(long = "contact", value_name = "ID")]
    contacts: Vec<String>,
    /// Only mail from or to the members of this contact group. Repeat for
    /// more.
    #[arg(long = "group", value_name = "NAME")]
    groups: Vec<String>,
    /// Only mail with this tag. Repeat for more.
    #[arg(long = "tag", value_name = "NAME")]
    tags: Vec<String>,
}

fn parse_location(s: &str) -> Result<ScopeLocation, String> {
    match s {
        "anywhere" => Ok(ScopeLocation::Anywhere),
        "server" | "server-only" => Ok(ScopeLocation::ServerOnly),
        "device" | "device-only" => Ok(ScopeLocation::DeviceOnly),
        "both" => Ok(ScopeLocation::Both),
        _ => Err("expected anywhere, server, device or both".into()),
    }
}

impl ScopeArgs {
    pub fn resolve(&self, core: &Core) -> Result<Scope> {
        Ok(core.resolve_scope(
            self.location,
            &self.accounts,
            &self.people,
            &self.contacts,
            &self.groups,
            &self.tags,
        )?)
    }
}

#[derive(Subcommand)]
pub enum BoxCmd {
    /// List boxes with counts.
    List,
    /// Create a box, or change it with --id.
    Save {
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        name: String,
        /// A colour such as #336699.
        #[arg(long)]
        color: Option<String>,
        /// Show the box's mail in the Inbox too, until it is read.
        #[arg(long)]
        stay_until_read: bool,
        /// Do not announce new mail that goes into the box.
        #[arg(long)]
        no_notify: bool,
    },
    /// Delete a box (id or name). Its mail is in the Inbox again.
    Delete {
        #[arg(value_name = "BOX")]
        target: String,
    },
    /// Set the order: the boxes named come first.
    Order {
        #[arg(required = true, value_name = "BOX")]
        boxes: Vec<String>,
    },
    /// Move messages into a box by hand; filters leave them there.
    Move {
        #[arg(value_name = "BOX")]
        target: String,
        #[arg(required = true)]
        message_ids: Vec<i64>,
    },
    /// Move messages back to the Inbox by hand; filters leave them there.
    ToInbox {
        #[arg(required = true)]
        message_ids: Vec<i64>,
    },
}

#[derive(Subcommand)]
pub enum RuleCmd {
    /// List the filters in order.
    List,
    /// Add a filter at the end of the list. It applies to new mail; use
    /// `run` for the mail already there.
    Add {
        query: String,
        #[command(flatten)]
        effect: Effect,
        /// Save it turned off.
        #[arg(long)]
        off: bool,
    },
    /// Change a filter. What is not given stays as it is.
    Set {
        id: String,
        #[arg(long)]
        query: Option<String>,
        #[command(flatten)]
        effect: Effect,
        /// Put the mail in no box.
        #[arg(long, conflicts_with = "target")]
        no_box: bool,
        /// Add no tags.
        #[arg(long, conflicts_with = "tags")]
        no_tags: bool,
        #[arg(long, conflicts_with = "off")]
        on: bool,
        #[arg(long)]
        off: bool,
    },
    /// Delete a filter. Its tags stay on the mail.
    Delete {
        id: String,
        /// Take the mail it put in a box out of the box.
        #[arg(long)]
        remove_members: bool,
    },
    /// Set the order: the filters given come first.
    Order {
        #[arg(required = true)]
        ids: Vec<String>,
    },
    /// Run one filter, or all, on existing mail: adds tags, and places mail
    /// that is in no box and was never placed by hand.
    Run {
        id: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Show what a filter would match and do, without saving it.
    Preview {
        query: String,
        #[command(flatten)]
        effect: Effect,
    },
    /// Suggest queries from one message's sender, domain, list, subject and
    /// recipient.
    Suggest { message_id: i64 },
}

/// What a filter does with the mail it matches.
#[derive(Args)]
pub struct Effect {
    /// Put the mail in this box (id or name).
    #[arg(long = "box", value_name = "BOX")]
    target: Option<String>,
    /// Add this tag (id or name). Repeat for more.
    #[arg(long = "tag", value_name = "TAG")]
    tags: Vec<String>,
}

#[derive(Subcommand)]
pub enum TagCmd {
    /// List tags with counts and their keywords on servers.
    List,
    /// Create a tag, or change it with --id.
    Save {
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        name: String,
        /// A colour such as #336699.
        #[arg(long)]
        color: Option<String>,
    },
    /// Delete a tag (id or name), also from mail on servers.
    Delete {
        tag: String,
        /// Count the messages and the copies on servers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Set the order: the tags named come first.
    Order {
        #[arg(required = true)]
        tags: Vec<String>,
    },
    /// Give messages a tag.
    Add {
        tag: String,
        #[arg(required = true)]
        message_ids: Vec<i64>,
    },
    /// Take a tag off messages; filters will not put it back.
    Remove {
        tag: String,
        #[arg(required = true)]
        message_ids: Vec<i64>,
    },
    /// Keywords found in mail that are not tags.
    Keywords,
    /// Make a tag of such a keyword.
    Adopt {
        keyword: String,
        /// The tag's name. Default: from the keyword.
        #[arg(long)]
        name: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum PeopleCmd {
    /// List the addresses found in mail.
    List {
        #[arg(long, default_value = "name", value_parser = parse_sort)]
        sort: PeopleSort,
        /// List the hidden addresses instead.
        #[arg(long)]
        hidden: bool,
        #[command(flatten)]
        filter: FilterArgs,
        #[arg(long, default_value_t = 100)]
        limit: u64,
        #[arg(long, default_value_t = 0)]
        offset: u64,
    },
    /// Hide one address, or with --where every address the options find.
    Hide(HideArgs),
    /// Show hidden addresses again: one, or with --where every one the
    /// options find.
    Unhide(HideArgs),
    /// Add an address to the personal address book.
    Add { address: String },
    /// Who may be meant by a piece of a name or an address: contacts,
    /// collected addresses and groups, the likeliest first. This is what
    /// the app offers while a recipient is typed.
    Suggest {
        text: String,
        #[arg(long, default_value_t = 8)]
        limit: u64,
    },
    /// Print people as a list of recipients, ready to paste in a message or
    /// give to `lalia send --to`.
    Recipients {
        #[command(flatten)]
        who: Selection,
        /// Only the addresses, without names.
        #[arg(long = "addresses")]
        bare: bool,
    },
    /// Read a list of recipients as people write it ("-" for stdin), and
    /// print it as JSON with what is wrong with each.
    Parse { text: String },
    /// Print who to write to about messages: their senders, or everyone in
    /// them, without yourself.
    InMail {
        #[arg(required = true)]
        ids: Vec<i64>,
        #[arg(long)]
        everyone: bool,
    },
    /// Print a query for the mail from people, to make a filter from.
    Query {
        #[command(flatten)]
        who: Selection,
    },
    /// Put people in a contact group; a new name makes one. Addresses that
    /// are not contacts become contacts.
    Group {
        name: String,
        #[command(flatten)]
        who: Selection,
    },
    /// The account you last wrote to these addresses from.
    Account {
        #[arg(required = true)]
        addresses: Vec<String>,
    },
}

/// Some people: addresses, contacts and groups.
#[derive(Args)]
pub struct Selection {
    #[arg(required_unless_present_any = ["contacts", "groups"])]
    addresses: Vec<String>,
    /// A contact (its id). Repeat for more.
    #[arg(long = "contact", value_name = "ID")]
    contacts: Vec<String>,
    /// The members of a contact group. Repeat for more.
    #[arg(long = "group", value_name = "NAME")]
    groups: Vec<String>,
}

impl Selection {
    fn people(self) -> Result<Vec<String>> {
        if let Some(a) = self.addresses.iter().find(|a| !a.contains('@')) {
            bail!("not an address: '{a}'");
        }
        Ok([self.addresses, self.contacts, self.groups].concat())
    }
}

/// Which addresses. All the options given must hold.
#[derive(Args)]
pub struct FilterArgs {
    /// In the name or the address.
    #[arg(long, default_value = "")]
    search: String,
    /// Addresses at this domain or below it.
    #[arg(long)]
    domain: Option<String>,
    /// Automatic senders (no-reply and the like).
    #[arg(long)]
    automatic: bool,
    /// Addresses you never wrote to.
    #[arg(long)]
    never_written: bool,
    /// Addresses seen in fewer mails than this.
    #[arg(long, value_name = "N")]
    fewer: Option<u64>,
    /// Addresses in no mail since this date (2024, 2024-05 or 2024-05-17).
    #[arg(long, value_name = "DATE")]
    not_seen_since: Option<String>,
}

#[derive(Args)]
pub struct HideArgs {
    #[arg(required_unless_present = "matching", conflicts_with = "matching")]
    address: Option<String>,
    /// Every address the options below find.
    #[arg(long = "where")]
    matching: bool,
    #[command(flatten)]
    filter: FilterArgs,
    /// With --where: only count.
    #[arg(long, requires = "matching")]
    dry_run: bool,
}

pub fn parse_sort(s: &str) -> Result<PeopleSort, String> {
    match s {
        "name" => Ok(PeopleSort::Name),
        "recent" => Ok(PeopleSort::Recent),
        _ => Err("expected name or recent".into()),
    }
}

impl FilterArgs {
    fn filter(self, hidden: bool) -> Result<AddressFilter> {
        let since = self
            .not_seen_since
            .map(|d| lalia_core::query::compile::parse_date_range(&d))
            .transpose()?;
        Ok(AddressFilter {
            text: self.search,
            domain: self.domain,
            automatic: self.automatic,
            never_written: self.never_written,
            seen_fewer: self.fewer,
            not_seen_since: since.map(|(start, _)| start),
            hidden,
        })
    }
}

pub async fn boxes(core: &Arc<Core>, cmd: BoxCmd) -> Result<()> {
    let cmd = match cmd {
        BoxCmd::List => {
            let Response::MailBoxes(list) = dispatch(core, Command::ListBoxes).await? else {
                bail!("unexpected response");
            };
            for b in list {
                println!(
                    "{}  {:24} {:>7} {:>7} unread{}{}",
                    b.id,
                    clip(&b.name, 24),
                    b.total,
                    b.unread,
                    if b.stay_until_read {
                        "  in the Inbox until read"
                    } else {
                        ""
                    },
                    if b.notify { "" } else { "  quiet" }
                );
            }
            return Ok(());
        }
        BoxCmd::Save {
            id,
            name,
            color,
            stay_until_read,
            no_notify,
        } => Command::SaveBox(MailBoxInput {
            id,
            name,
            color,
            stay_until_read,
            notify: !no_notify,
        }),
        BoxCmd::Delete { target } => Command::DeleteBox { id: target },
        BoxCmd::Order { boxes } => Command::OrderBoxes {
            ids: boxes
                .iter()
                .map(|b| Ok(core.get_box(b)?.id))
                .collect::<Result<_>>()?,
        },
        BoxCmd::Move {
            target,
            message_ids,
        } => Command::MoveToBox {
            target,
            message_ids,
        },
        BoxCmd::ToInbox { message_ids } => Command::ToInbox { message_ids },
    };
    dispatch_print(core, cmd).await
}

pub async fn rules(core: &Arc<Core>, cmd: RuleCmd) -> Result<()> {
    let input = |query: String, effect: Effect, enabled: bool| RuleInput {
        id: None,
        query,
        box_id: effect.target,
        tags: effect.tags,
        enabled,
    };
    let cmd = match cmd {
        RuleCmd::List => {
            let boxes: HashMap<String, String> = core
                .list_boxes()?
                .into_iter()
                .map(|b| (b.id, b.name))
                .collect();
            let tags: HashMap<String, String> = core
                .list_tags()?
                .into_iter()
                .map(|t| (t.id, t.name))
                .collect();
            let Response::Rules(list) = dispatch(core, Command::ListRules).await? else {
                bail!("unexpected response");
            };
            for r in list {
                let mut does = Vec::new();
                if let Some(b) = r.box_id.as_ref().and_then(|b| boxes.get(b)) {
                    does.push(format!("to {b}"));
                }
                for t in r.tags.iter().filter_map(|t| tags.get(t)) {
                    does.push(format!("+{t}"));
                }
                println!(
                    "{}{}  {}  →  {}",
                    r.id,
                    if r.enabled { "" } else { "  (off)" },
                    r.query,
                    does.join(" ")
                );
            }
            return Ok(());
        }
        RuleCmd::Add { query, effect, off } => Command::SaveRule(input(query, effect, !off)),
        RuleCmd::Set {
            id,
            query,
            effect,
            no_box,
            no_tags,
            on,
            off,
        } => {
            let now = core.get_rule(&id)?;
            Command::SaveRule(RuleInput {
                id: Some(id),
                query: query.unwrap_or(now.query),
                box_id: if no_box {
                    None
                } else {
                    effect.target.or(now.box_id)
                },
                tags: if no_tags || !effect.tags.is_empty() {
                    effect.tags
                } else {
                    now.tags
                },
                enabled: on || (now.enabled && !off),
            })
        }
        RuleCmd::Delete { id, remove_members } => Command::DeleteRule { id, remove_members },
        RuleCmd::Order { ids } => {
            for id in &ids {
                core.get_rule(id)?;
            }
            Command::OrderRules { ids }
        }
        RuleCmd::Run { id, dry_run } => Command::RunRules { rule: id, dry_run },
        RuleCmd::Preview { query, effect } => Command::PreviewRule(input(query, effect, true)),
        RuleCmd::Suggest { message_id } => Command::SuggestRules { message_id },
    };
    dispatch_print(core, cmd).await
}

pub async fn tags(core: &Arc<Core>, cmd: TagCmd) -> Result<()> {
    let cmd = match cmd {
        TagCmd::List => {
            let Response::Tags(list) = dispatch(core, Command::ListTags).await? else {
                bail!("unexpected response");
            };
            for t in list {
                println!(
                    "{}  {:24} {:>7} {:>7} unread  {}",
                    t.id,
                    clip(&t.name, 24),
                    t.total,
                    t.unread,
                    t.keyword
                );
            }
            return Ok(());
        }
        TagCmd::Save { id, name, color } => Command::SaveTag(TagInput { id, name, color }),
        TagCmd::Delete { tag, dry_run } => Command::DeleteTag { id: tag, dry_run },
        TagCmd::Order { tags } => Command::OrderTags {
            ids: tags
                .iter()
                .map(|t| Ok(core.get_tag(t)?.id))
                .collect::<Result<_>>()?,
        },
        TagCmd::Add { tag, message_ids } => Command::TagMessages { tag, message_ids },
        TagCmd::Remove { tag, message_ids } => Command::UntagMessages { tag, message_ids },
        TagCmd::Keywords => {
            let Response::UnknownKeywords(list) = dispatch(core, Command::UnknownKeywords).await?
            else {
                bail!("unexpected response");
            };
            for k in list {
                println!("{:>7}  {}", k.messages, k.keyword);
            }
            return Ok(());
        }
        TagCmd::Adopt { keyword, name } => Command::AdoptKeyword { keyword, name },
    };
    dispatch_print(core, cmd).await
}

pub async fn people(core: &Arc<Core>, cmd: PeopleCmd) -> Result<()> {
    let cmd = match cmd {
        PeopleCmd::List {
            sort,
            hidden,
            filter,
            limit,
            offset,
        } => {
            let cmd = Command::ListAddresses {
                filter: filter.filter(hidden)?,
                sort,
                offset,
                limit,
            };
            let Response::Addresses(list) = dispatch(core, cmd).await? else {
                bail!("unexpected response");
            };
            println!("{} addresses", list.total);
            for a in list.addresses {
                println!(
                    "{}  {:>5} from {:>5} to  {}{} {}",
                    a.last_seen.map(short_date).unwrap_or_default(),
                    a.seen_from,
                    a.seen_to,
                    if a.contact_id.is_some() { "* " } else { "  " },
                    a.address,
                    a.name
                );
            }
            return Ok(());
        }
        PeopleCmd::Hide(a) if a.matching => Command::HideAddresses {
            filter: a.filter.filter(false)?,
            dry_run: a.dry_run,
        },
        PeopleCmd::Unhide(a) if a.matching => Command::UnhideAddresses {
            filter: a.filter.filter(true)?,
            dry_run: a.dry_run,
        },
        PeopleCmd::Hide(a) => Command::HideAddress {
            address: a.address.context("which address?")?,
        },
        PeopleCmd::Unhide(a) => Command::UnhideAddress {
            address: a.address.context("which address?")?,
        },
        PeopleCmd::Add { address } => Command::AcceptSuggestion { address },
        PeopleCmd::Suggest { text, limit } => {
            let cmd = Command::SuggestRecipients {
                text,
                exclude: Vec::new(),
                limit,
            };
            let Response::FoundRecipients(list) = dispatch(core, cmd).await? else {
                bail!("unexpected response");
            };
            for f in list {
                let kind = match f.kind {
                    FoundKind::Contact => "contact",
                    FoundKind::Collected => "collected",
                    FoundKind::Own => "yours",
                    FoundKind::Group => "group",
                };
                let what = if f.kind == FoundKind::Group {
                    format!("{} ({} members)", f.name, f.members)
                } else {
                    format_recipients(&[Recipient {
                        name: f.name,
                        address: f.address,
                    }])
                };
                println!("{kind:9}  {what}");
            }
            return Ok(());
        }
        PeopleCmd::Recipients { who, bare } => {
            let cmd = Command::RecipientsOf {
                people: who.people()?,
                recipients: Vec::new(),
            };
            let Response::PeopleRecipients(r) = dispatch(core, cmd).await? else {
                bail!("unexpected response");
            };
            if r.without_address > 0 {
                eprintln!("{} without an address", r.without_address);
            }
            println!("{}", if bare { r.addresses } else { r.text });
            return Ok(());
        }
        PeopleCmd::Parse { text } => Command::ParseRecipients {
            text: crate::read_arg(text)?,
        },
        PeopleCmd::InMail { ids, everyone } => {
            let cmd = Command::PeopleInMail {
                message_ids: ids,
                everyone,
            };
            let Response::Recipients(list) = dispatch(core, cmd).await? else {
                bail!("unexpected response");
            };
            println!("{}", format_recipients(&list));
            return Ok(());
        }
        PeopleCmd::Query { who } => {
            let cmd = Command::PeopleQuery {
                people: who.people()?,
            };
            let Response::QueryText { text } = dispatch(core, cmd).await? else {
                bail!("unexpected response");
            };
            println!("{text}");
            return Ok(());
        }
        PeopleCmd::Group { name, who } => Command::AddToGroup {
            group: name,
            people: who.people()?,
            recipients: Vec::new(),
        },
        PeopleCmd::Account { addresses } => {
            let Response::AccountId { id } =
                dispatch(core, Command::AccountFor { addresses }).await?
            else {
                bail!("unexpected response");
            };
            println!("{}", id.unwrap_or_default());
            return Ok(());
        }
    };
    dispatch_print(core, cmd).await
}
