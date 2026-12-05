// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! `lalia`: the command-line interface to the Lalia core. Every feature is
//! reachable from here, through the same dispatch function the UI uses.

mod dev;

use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use lalia_api::{
    Command, ImportKind, Reply, Response, SearchTarget, ViewInput, dispatch, dispatch_json,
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
        /// Count what would be imported without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Search with the query language, such as
    /// `from:anna has:attachment after:2024 group:sender`.
    Search {
        query: String,
        #[command(flatten)]
        page: PageArgs,
    },
    /// List, show, save, delete and run views.
    #[command(subcommand)]
    Views(ViewsCmd),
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
    },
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
        } => {
            let core = open_core(cli.data_dir)?;
            let cmd = Command::Import {
                path: path.to_string_lossy().into_owned(),
                kind,
                dry_run,
            };
            match dispatch(&core, cmd).await? {
                Response::Import(r) => print_json(&r)?,
                r => bail!("unexpected response {r:?}"),
            }
        }
        Cmd::Search { query, page } => {
            let core = open_core(cli.data_dir)?;
            let cmd = Command::Search {
                query,
                target: if page.attachments {
                    SearchTarget::Attachments
                } else {
                    SearchTarget::Messages
                },
                offset: page.offset,
                limit: page.limit,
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
                } => {
                    let cmd = Command::RunView {
                        id,
                        query,
                        offset,
                        limit,
                    };
                    match dispatch(&core, cmd).await? {
                        Response::Search(r) => print_result(&r, json)?,
                        r => bail!("unexpected response {r:?}"),
                    }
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
