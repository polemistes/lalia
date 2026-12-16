// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! `lalia dev ...`: fixtures and local test servers. These never touch a
//! real account: the generators write files, and the servers listen only on
//! 127.0.0.1.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use lalia_testkit::dovecot::{Dovecot, User};
use lalia_testkit::fixtures::maildir::{MaildirOptions, write_maildir};
use lalia_testkit::fixtures::mbox::{LineEnding, MboxOptions, write_mbox, write_thunderbird_tree};
use lalia_testkit::fixtures::{Config, Fixture, Message, generate};
use lalia_testkit::imap_fill;
use lalia_testkit::smtp_sink::SmtpSink;

#[derive(Args, Clone)]
pub struct GenArgs {
    /// Number of messages, duplicates included.
    #[arg(long, default_value_t = 10_000)]
    count: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Every n-th message gets a 5.5 MB attachment; 0 for none.
    #[arg(long, default_value_t = 2000)]
    large_every: usize,
    /// Also write the manifest (ground truth) as JSON to this file.
    #[arg(long)]
    manifest: Option<PathBuf>,
}

impl GenArgs {
    fn generate(&self) -> Result<Fixture> {
        let t = Instant::now();
        let fx = generate(&Config {
            count: self.count,
            seed: self.seed,
            large_every: self.large_every,
        });
        if let Some(path) = &self.manifest {
            let f = std::fs::File::create(path)
                .with_context(|| format!("create {}", path.display()))?;
            serde_json::to_writer(std::io::BufWriter::new(f), &fx.manifest)?;
        }
        eprintln!(
            "generated {} messages ({} expunged extra) in {:.1}s",
            fx.messages.len(),
            fx.expunged.len(),
            t.elapsed().as_secs_f64()
        );
        Ok(fx)
    }
}

#[derive(Subcommand)]
pub enum DevCmd {
    /// Write a fixture as one mbox file.
    GenMbox {
        #[command(flatten)]
        gen_args: GenArgs,
        #[arg(long)]
        out: PathBuf,
        /// CRLF line endings instead of LF.
        #[arg(long)]
        crlf: bool,
        /// Leave out Thunderbird's status headers.
        #[arg(long)]
        plain: bool,
    },
    /// Write a fixture as a Thunderbird "Local Folders" tree.
    GenThunderbird {
        #[command(flatten)]
        gen_args: GenArgs,
        #[arg(long)]
        out: PathBuf,
    },
    /// Write a fixture as a Maildir++ tree (Dovecot layout).
    GenMaildir {
        #[command(flatten)]
        gen_args: GenArgs,
        #[arg(long)]
        out: PathBuf,
        /// Folder names in UTF-8 instead of modified UTF-7.
        #[arg(long)]
        utf8_names: bool,
    },
    /// Write mail broken in known ways (and, with --damaged, fixture mail
    /// damaged at random) as `mail.mbox` and a Maildir in `maildir/`, for
    /// testing that nothing crashes on it.
    GenMalformed {
        #[arg(long)]
        out: PathBuf,
        /// Also write this many randomly damaged fixture messages.
        #[arg(long, default_value_t = 0)]
        damaged: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
    },
    /// Give a data directory with generated mail three accounts (without
    /// servers), boxes, filters and tags. Refuses one that has accounts.
    Organize,
    /// Append a fixture to an IMAP account on this machine (test servers
    /// only: the host must be a loopback address).
    ImapFill {
        #[command(flatten)]
        gen_args: GenArgs,
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long)]
        port: u16,
        #[arg(long)]
        user: String,
        #[arg(long)]
        password: String,
    },
    /// Append one message (a file as it would be sent: headers, an empty
    /// line, the body) to a folder of an IMAP account on this machine, as
    /// new mail arriving. Test servers only.
    ImapAppend {
        file: PathBuf,
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long)]
        port: u16,
        #[arg(long)]
        user: String,
        #[arg(long)]
        password: String,
        #[arg(long, default_value = "INBOX")]
        folder: String,
        /// Mark it as read.
        #[arg(long)]
        seen: bool,
    },
    /// Be another program at an IMAP account on this machine: find the
    /// messages of a folder by subject, set or clear flags on them (as a
    /// phone that marks mail read), and print the flags each has after
    /// that, as JSON. Test servers only.
    ImapFlags {
        /// Text in the subject of the messages.
        subject: String,
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long)]
        port: u16,
        #[arg(long)]
        user: String,
        #[arg(long)]
        password: String,
        #[arg(long, default_value = "INBOX")]
        folder: String,
        /// A flag or keyword to set, such as `\Seen`.
        #[arg(long)]
        add: Vec<String>,
        /// A flag or keyword to clear.
        #[arg(long)]
        remove: Vec<String>,
    },
    /// Run the test Dovecot until interrupted. Users are NAME:PASSWORD.
    Dovecot {
        #[arg(long = "user", default_value = "tester:test-password")]
        users: Vec<String>,
        /// Fill the first user's account with a fixture of this many
        /// messages.
        #[arg(long)]
        fill: Option<usize>,
    },
    /// Run the SMTP sink until interrupted. Optional login NAME:PASSWORD.
    SmtpSink {
        #[arg(long)]
        user: Option<String>,
    },
    /// Time what the UI asks of the core (searches, views, the reader,
    /// duplicates) on the mail in the data directory.
    Bench {
        /// Runs of each case; the median is reported.
        #[arg(long, default_value_t = 5)]
        runs: usize,
        #[arg(long)]
        json: bool,
    },
    /// Serve the UI and the API over HTTP on 127.0.0.1, for running the UI
    /// in a browser during development and in UI tests. Prints the URL and
    /// the access token.
    #[cfg(feature = "dev-bridge")]
    Bridge {
        /// 0 picks a free port.
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// The built UI (app/dist).
        #[arg(long = "static")]
        static_dir: Option<PathBuf>,
    },
}

fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(p) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(p)?;
    }
    Ok(())
}

fn split_user(s: &str) -> Result<(String, String)> {
    match s.split_once(':') {
        Some((u, p)) if !u.is_empty() => Ok((u.to_string(), p.to_string())),
        _ => bail!("expected NAME:PASSWORD"),
    }
}

fn is_loopback(host: &str) -> bool {
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

pub async fn run(cmd: DevCmd) -> Result<()> {
    match cmd {
        DevCmd::GenMalformed { out, damaged, seed } => {
            use lalia_testkit::fixtures::malformed;
            let corpus = malformed::corpus();
            let mut raws: Vec<Vec<u8>> = corpus.iter().map(|b| b.raw.clone()).collect();
            raws.extend(malformed::damaged(damaged, seed));
            malformed::write(&out, &raws)?;
            println!(
                "wrote {} broken messages ({} kinds, {damaged} damaged) to {}",
                raws.len(),
                corpus.len(),
                out.display()
            );
        }
        DevCmd::GenMbox {
            gen_args,
            out,
            crlf,
            plain,
        } => {
            let fx = gen_args.generate()?;
            ensure_parent(&out)?;
            let msgs: Vec<&Message> = fx.messages.iter().collect();
            let exp: Vec<&Message> = if plain {
                Vec::new()
            } else {
                fx.expunged.iter().collect()
            };
            let opts = MboxOptions {
                line_ending: if crlf {
                    LineEnding::Crlf
                } else {
                    LineEnding::Lf
                },
                thunderbird_headers: !plain,
            };
            write_mbox(std::fs::File::create(&out)?, &msgs, &exp, opts)?;
            eprintln!("wrote {}", out.display());
        }
        DevCmd::GenThunderbird { gen_args, out } => {
            let fx = gen_args.generate()?;
            std::fs::create_dir_all(&out)?;
            write_thunderbird_tree(&out, &fx, MboxOptions::default())?;
            eprintln!("wrote {}", out.display());
        }
        DevCmd::GenMaildir {
            gen_args,
            out,
            utf8_names,
        } => {
            let fx = gen_args.generate()?;
            std::fs::create_dir_all(&out)?;
            write_maildir(&out, &fx, MaildirOptions { utf8_names })?;
            eprintln!("wrote {}", out.display());
        }
        DevCmd::ImapFill {
            gen_args,
            host,
            port,
            user,
            password,
        } => {
            if !is_loopback(&host) {
                bail!("imap-fill only works against a test server on this machine");
            }
            let fx = gen_args.generate()?;
            let mut s = imap_fill::login(&host, port, &user, &password).await?;
            let t = Instant::now();
            let r = imap_fill::fill(&mut s, &fx).await?;
            s.logout().await.ok();
            eprintln!(
                "appended {} messages to {} folders in {:.1}s",
                r.appended,
                r.folders.len(),
                t.elapsed().as_secs_f64()
            );
        }
        DevCmd::ImapAppend {
            file,
            host,
            port,
            user,
            password,
            folder,
            seen,
        } => {
            if !is_loopback(&host) {
                bail!("imap-append only works against a test server on this machine");
            }
            let raw = std::fs::read(&file).with_context(|| format!("read {}", file.display()))?;
            // IMAP wants CRLF line ends.
            let raw = lalia_core::mail::canonicalize(&raw);
            let mut s = imap_fill::login(&host, port, &user, &password).await?;
            s.append(
                imap_fill::mailbox_name(&folder),
                seen.then_some("(\\Seen)"),
                None,
                &raw,
            )
            .await
            .context("append")?;
            s.logout().await.ok();
            eprintln!("appended 1 message to {folder}");
        }
        DevCmd::ImapFlags {
            subject,
            host,
            port,
            user,
            password,
            folder,
            add,
            remove,
        } => {
            if !is_loopback(&host) {
                bail!("imap-flags only works against a test server on this machine");
            }
            let mut s = imap_fill::login(&host, port, &user, &password).await?;
            let found = imap_fill::flags(&mut s, &folder, &subject, &add, &remove).await?;
            s.logout().await.ok();
            let out: Vec<serde_json::Value> = found
                .into_iter()
                .map(|(uid, flags)| serde_json::json!({"uid": uid, "flags": flags}))
                .collect();
            println!("{}", serde_json::Value::Array(out));
        }
        DevCmd::Dovecot { users, fill } => {
            let users: Vec<User> = users
                .iter()
                .map(|u| split_user(u).map(|(n, p)| User::new(&n, &p)))
                .collect::<Result<_>>()?;
            let dv = Dovecot::start(&users)?;
            println!("IMAP {}:{} (plain text, loopback only)", dv.host, dv.port);
            for u in &users {
                println!("user {} password {}", u.name, u.password);
            }
            if let (Some(n), Some(u)) = (fill, users.first()) {
                let fx = generate(&Config {
                    count: n,
                    ..Config::default()
                });
                let mut s = imap_fill::login(&dv.host, dv.port, &u.name, &u.password).await?;
                let r = imap_fill::fill(&mut s, &fx).await?;
                s.logout().await.ok();
                println!("filled {} messages", r.appended);
            }
            println!("press Ctrl-C to stop");
            tokio::signal::ctrl_c().await?;
            drop(dv);
        }
        DevCmd::SmtpSink { user } => {
            let creds = user.as_deref().map(split_user).transpose()?;
            let sink = SmtpSink::start(creds).await?;
            println!(
                "SMTP {}:{} (loopback only, never relays)",
                sink.host, sink.port
            );
            println!("press Ctrl-C to stop");
            // Each delivery is reported as it arrives, so a test driving the
            // UI can wait for it.
            let mut shown = 0;
            let mut tick = tokio::time::interval(std::time::Duration::from_millis(100));
            let stop = tokio::signal::ctrl_c();
            tokio::pin!(stop);
            loop {
                tokio::select! {
                    r = &mut stop => { r?; break; }
                    _ = tick.tick() => {}
                }
                let all = sink.deliveries();
                for d in &all[shown..] {
                    println!(
                        "delivered {} bytes from {} to {} recipient(s)",
                        d.data.len(),
                        d.mail_from,
                        d.rcpt_to.len()
                    );
                }
                shown = all.len();
            }
        }
        DevCmd::Bench { .. } => unreachable!("the bench needs the data directory; main runs it"),
        DevCmd::Organize => unreachable!("needs the data directory; main runs it"),
        #[cfg(feature = "dev-bridge")]
        DevCmd::Bridge { .. } => unreachable!("the bridge needs the data directory; main runs it"),
    }
    Ok(())
}
