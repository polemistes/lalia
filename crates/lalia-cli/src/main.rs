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
use lalia_api::{Command, ImportKind, Reply, Response, dispatch, dispatch_json};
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
    /// Send a raw API command as JSON (or "-" to read it from stdin) and
    /// print the reply as JSON.
    Api { json: String },
    /// Development tools: fixtures, test servers.
    #[command(subcommand)]
    Dev(dev::DevCmd),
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
        Cmd::Api { json } => {
            let core = open_core(cli.data_dir)?;
            let json = if json == "-" {
                let mut s = String::new();
                std::io::stdin().read_to_string(&mut s)?;
                s
            } else {
                json
            };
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
