// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The scale check of milestone M3 (PLAN.md section 8): import 200,000
//! generated messages and time what the UI asks of the core. It takes a few
//! minutes, so it runs only when asked for:
//!
//! ```sh
//! cargo test --release -p lalia-cli --test scale -- --ignored --nocapture
//! ```
//!
//! `LALIA_SCALE_COUNT` changes the number of messages and
//! `LALIA_SCALE_SLACK` multiplies the time limits (CI uses 3). The data
//! directory is left in `target/tmp/scale/data` for the UI scale scenario.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const IMPORT_LIMIT: Duration = Duration::from_secs(240);
const MEMORY_LIMIT_KB: u64 = 300 * 1024;
const CASE_LIMIT_MS: f64 = 300.0;
const DUPLICATES_LIMIT_MS: f64 = 3000.0;
/// It follows the typing.
const SUGGEST_LIMIT_MS: f64 = 50.0;

fn lalia() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_lalia"));
    c.env_remove("LALIA_DATA_DIR");
    c
}

fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Run `lalia` to the end; its output, and its peak memory where the
/// system tells (Linux).
fn run_measured(c: &mut Command) -> (String, Duration, Option<u64>) {
    let start = Instant::now();
    let child = c
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run lalia");
    let status_file = PathBuf::from(format!("/proc/{}/status", child.id()));
    let watcher = std::thread::spawn(move || {
        let mut peak = None;
        while let Ok(s) = std::fs::read_to_string(&status_file) {
            if s.contains("State:\tZ") {
                break;
            }
            if let Some(kb) = s
                .lines()
                .find_map(|l| l.strip_prefix("VmHWM:"))
                .and_then(|v| v.trim().trim_end_matches(" kB").trim().parse::<u64>().ok())
            {
                peak = Some(kb);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        peak
    });
    let out = child.wait_with_output().expect("wait for lalia");
    let took = start.elapsed();
    let peak = watcher.join().unwrap();
    assert!(
        out.status.success(),
        "lalia failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    (String::from_utf8(out.stdout).unwrap(), took, peak)
}

fn import(data: &Path, mbox: &Path) -> (Value, Duration, Option<u64>) {
    let (out, took, peak) =
        run_measured(lalia().arg("--data-dir").arg(data).arg("import").arg(mbox));
    (
        serde_json::from_str(&out).expect("import report"),
        took,
        peak,
    )
}

#[test]
#[ignore = "takes minutes; run with --ignored (PLAN.md, M3)"]
fn two_hundred_thousand_messages() {
    let count: u64 = env_or("LALIA_SCALE_COUNT", 200_000);
    let slack: f64 = env_or("LALIA_SCALE_SLACK", 1.0);
    // On disk under target/, not in a temporary directory: that is often
    // in memory, where syncing files costs nothing.
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("scale");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let mbox = root.join("fixture.mbox");
    let data = root.join("data");

    let (_, took, _) = run_measured(
        lalia()
            .args(["dev", "gen-mbox", "--count", &count.to_string(), "--out"])
            .arg(&mbox),
    );
    println!("generated {count} messages in {:.1} s", took.as_secs_f64());

    let (report, took, peak) = import(&data, &mbox);
    let imported = report["imported"].as_u64().unwrap();
    println!(
        "imported {imported} of {} in {:.1} s ({:.0} messages/s), peak memory {}",
        report["messages"],
        took.as_secs_f64(),
        imported as f64 / took.as_secs_f64(),
        peak.map(|kb| format!("{} MB", kb / 1024))
            .unwrap_or_else(|| "unknown".into())
    );
    assert_eq!(report["errors"], serde_json::json!({}), "import errors");
    assert!(
        imported as f64 > count as f64 * 0.95,
        "the fixture plants a few duplicates, no more"
    );
    assert!(
        took.as_secs_f64() < IMPORT_LIMIT.as_secs_f64() * slack,
        "import took {took:?}"
    );
    if let Some(kb) = peak {
        assert!(kb < MEMORY_LIMIT_KB, "import used {} MB", kb / 1024);
    }

    let (again, took, _) = import(&data, &mbox);
    println!("second import in {:.1} s", took.as_secs_f64());
    assert_eq!(again["imported"], 0, "a second import adds nothing");

    // Three accounts, boxes with filters, and tags, on all of it.
    let (_, took, _) = run_measured(
        lalia()
            .arg("--data-dir")
            .arg(&data)
            .args(["dev", "organize"]),
    );
    println!("organized in {:.1} s", took.as_secs_f64());

    let (out, _, peak) = run_measured(
        lalia()
            .arg("--data-dir")
            .arg(&data)
            .args(["dev", "bench", "--runs", "3", "--json"]),
    );
    let cases: Vec<Value> = serde_json::from_str(&out).unwrap();
    let mut slow = Vec::new();
    println!(
        "{:<44} {:>9} {:>9} {:>8}",
        "case", "first", "median", "limit"
    );
    for c in &cases {
        let name = c["name"].as_str().unwrap();
        let median = c["median_ms"].as_f64().unwrap();
        let limit = if name == "duplicates" {
            DUPLICATES_LIMIT_MS
        } else if name.starts_with("a recipient") {
            SUGGEST_LIMIT_MS
        } else {
            CASE_LIMIT_MS
        } * slack;
        println!(
            "{name:<44} {:>9.1} {median:>9.1} {limit:>8.0}",
            c["first_ms"].as_f64().unwrap()
        );
        if median > limit {
            slow.push(format!("{name}: {median:.0} ms"));
        }
    }
    if let Some(kb) = peak {
        println!("bench peak memory {} MB", kb / 1024);
        assert!(kb < MEMORY_LIMIT_KB, "queries used {} MB", kb / 1024);
    }
    assert!(slow.is_empty(), "too slow: {slow:?}");
    // The fixture is not needed any more; the data directory stays for
    // the UI scale scenario.
    std::fs::remove_file(&mbox).unwrap();
}
