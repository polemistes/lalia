// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! `lalia dev bench`: times what the UI asks of the core, through the same
//! dispatch function and JSON encoding, on the mail in the data directory.
//! The queries name things in the generated fixture (a mailing list, words
//! in the text); on other mail they still run, with other counts.

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Result, bail};
use lalia_core::Core;
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Serialize)]
pub struct Timing {
    pub name: String,
    /// The first run, with cold caches in SQLite.
    pub first_ms: f64,
    /// The median of all runs.
    pub median_ms: f64,
    /// The total the command reported, when it reports one.
    pub total: Option<u64>,
}

fn search(query: &str) -> Value {
    json!({ "cmd": "search", "args": { "query": query, "target": "messages", "limit": 200 } })
}

fn attachments(query: &str) -> Value {
    json!({ "cmd": "search", "args": { "query": query, "target": "attachments", "limit": 200 } })
}

/// The cases, in the order the UI tends to need them.
fn cases(core: &Arc<Core>) -> Result<Vec<(&'static str, Vec<Value>)>> {
    let all = core.search("", &Default::default())?;
    let last = all.total.saturating_sub(200);
    let first_id = all.messages.first().map(|m| m.id).unwrap_or(0);
    Ok(vec![
        (
            "sidebar: views, categories, status",
            vec![
                json!({ "cmd": "list_views" }),
                json!({ "cmd": "list_categories" }),
                json!({ "cmd": "status" }),
            ],
        ),
        ("all mail, first page", vec![search("")]),
        (
            "all mail, last page",
            vec![
                json!({ "cmd": "search", "args": { "query": "", "target": "messages", "offset": last, "limit": 200 } }),
            ],
        ),
        (
            "all mail, a later page (no counts)",
            vec![
                json!({ "cmd": "search", "args": { "query": "", "target": "messages", "offset": last / 2, "limit": 200, "counts": false } }),
            ],
        ),
        ("inbox", vec![search("in:inbox")]),
        ("unread in the inbox", vec![search("in:inbox is:unread")]),
        (
            "open a message",
            vec![
                json!({ "cmd": "read_message", "args": { "id": first_id, "allow_remote": false } }),
            ],
        ),
        ("text: one word", vec![search("heron")]),
        ("text: two words", vec![search("budget meeting")]),
        ("sender", vec![search("from:anna")]),
        ("subject", vec![search("subject:meeting")]),
        (
            "mailing list",
            vec![search("list:rust-users.lists.example.org")],
        ),
        (
            "one year",
            vec![search("after:2015-01-01 before:2016-01-01")],
        ),
        ("big attachments", vec![search("has:attachment larger:1M")]),
        (
            "by year, attachment size",
            vec![search("group:year sort:attachment-size-desc")],
        ),
        ("by sender", vec![search("group:sender")]),
        ("conversations", vec![search("group:thread sort:date")]),
        (
            "conversations, a later page (no counts)",
            vec![
                json!({ "cmd": "search", "args": { "query": "group:thread sort:date", "target": "messages", "offset": last / 2, "limit": 200, "counts": false } }),
            ],
        ),
        (
            "attachments by type, size",
            vec![attachments("group:type sort:size-desc")],
        ),
        (
            "PDF attachments",
            vec![attachments("attachment:type:application/pdf")],
        ),
        (
            "duplicates",
            vec![json!({ "cmd": "find_duplicates", "args": { "offset": 0, "limit": 50 } })],
        ),
    ])
}

fn total_of(reply: &Value) -> Option<u64> {
    let data = &reply["ok"]["data"];
    data["total"].as_u64().or_else(|| data["count"].as_u64())
}

pub async fn run(core: Arc<Core>, runs: usize) -> Result<Vec<Timing>> {
    let runs = runs.max(1);
    let mut out = Vec::new();
    for (name, cmds) in cases(&core)? {
        let mut times = Vec::with_capacity(runs);
        let mut total = None;
        for _ in 0..runs {
            let start = Instant::now();
            for cmd in &cmds {
                let reply: Value =
                    serde_json::from_str(&lalia_api::dispatch_json(&core, &cmd.to_string()).await)?;
                if let Some(err) = reply.get("err") {
                    bail!("{name}: {err}");
                }
                total = total_of(&reply).or(total);
            }
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        let first_ms = times[0];
        times.sort_by(f64::total_cmp);
        out.push(Timing {
            name: name.into(),
            first_ms,
            median_ms: times[times.len() / 2],
            total,
        });
    }
    Ok(out)
}

pub fn print(timings: &[Timing]) {
    println!(
        "{:<42} {:>10} {:>10} {:>9}",
        "case", "first ms", "median ms", "rows"
    );
    for t in timings {
        let total = t.total.map(|n| n.to_string()).unwrap_or_default();
        println!(
            "{:<42} {:>10.1} {:>10.1} {:>9}",
            t.name, t.first_ms, t.median_ms, total
        );
    }
}
