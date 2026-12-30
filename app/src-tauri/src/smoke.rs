// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Start-up self-check, for testing a built app where no WebDriver can
//! reach its web view (macOS, and the same way on Windows): PLAN.md, M5.
//!
//! When the app is started with `LALIA_SMOKE_REPORT=<file>`, the page gets
//! a script that waits for the sidebar, opens "All mail", waits for the
//! message count (`LALIA_SMOKE_EXPECT`, such as "49 messages", if given),
//! opens the first message and asks the watch over the servers for its
//! news, which starts it. With `LALIA_SMOKE_LINKS=<n>` it also waits for n
//! messages to write, which the test asks for with mail links. What it saw is written to the file as JSON
//! and the app exits. `packaging/smoke/selfcheck-smoke.mjs` runs this and
//! judges the report. Without the variable none of this is active.
//!
//! On Android, where an app gets no environment, a file
//! `smoke-request.json` in the data directory (`{"expect": "50 messages",
//! "links": 1}`) does the same; the report goes to `smoke-report.json` next to it. The
//! request is removed when it is read, so it starts one self-check only.
//! Only something that can write into the app's own storage can ask for
//! it (`packaging/smoke/android-smoke.sh` does, through `adb run-as` on a
//! debug build).

use std::path::{Path, PathBuf};

/// Set when the app was started for a self-check.
pub struct Smoke {
    report: PathBuf,
    expect: Option<String>,
    /// Also store a made-up password in the system's keyring and remove it
    /// again (Android: `{"keyring": true}` in the request).
    keyring: bool,
    /// How many messages mail links will open.
    links: u64,
}

impl Smoke {
    pub fn from_env() -> Option<Smoke> {
        let report = std::env::var_os("LALIA_SMOKE_REPORT").filter(|v| !v.is_empty())?;
        Some(Smoke {
            report: report.into(),
            expect: std::env::var("LALIA_SMOKE_EXPECT")
                .ok()
                .filter(|v| !v.is_empty()),
            keyring: false,
            links: std::env::var("LALIA_SMOKE_LINKS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
        })
    }

    /// A self-check asked for by a request file in the data directory.
    pub fn from_request(dir: &Path) -> Option<Smoke> {
        let request = dir.join("smoke-request.json");
        let text = std::fs::read_to_string(&request).ok()?;
        let _ = std::fs::remove_file(&request);
        let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        Some(Smoke {
            report: dir.join("smoke-report.json"),
            expect: v
                .get("expect")
                .and_then(|e| e.as_str())
                .filter(|e| !e.is_empty())
                .map(String::from),
            keyring: v.get("keyring").and_then(|k| k.as_bool()) == Some(true),
            links: v.get("links").and_then(|n| n.as_u64()).unwrap_or(0),
        })
    }

    /// The script that drives the page and reports back.
    pub fn script(&self) -> String {
        let expect = serde_json::to_string(&self.expect).expect("a string or null");
        SCRIPT
            .replace("__EXPECT__", &expect)
            .replace("__LINKS__", &self.links.to_string())
            .replace("__KEYRING__", if self.keyring { "true" } else { "false" })
    }

    /// Write the report where the test asked for it: first to a temporary
    /// name, so the test never reads half a file.
    pub fn write(&self, report: &str) -> std::io::Result<()> {
        let mut tmp = self.report.clone().into_os_string();
        tmp.push(".part");
        std::fs::write(&tmp, report)?;
        std::fs::rename(&tmp, &self.report)
    }
}

const SCRIPT: &str = r#"
(async () => {
  if (window.top !== window) return;
  const expect = __EXPECT__;
  const keyring = __KEYRING__;
  const links = __LINKS__;
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const until = async (what, f) => {
    const end = Date.now() + 60000;
    for (;;) {
      const v = f();
      if (v) return v;
      if (Date.now() > end) throw new Error("timed out waiting for " + what);
      await sleep(100);
    }
  };
  const report = { ok: false, stage: "start" };
  try {
    const inbox = await until("the sidebar", () => document.querySelector(".sidebar [data-view=inbox]"));
    report.stage = "sidebar";
    report.title = document.title;
    report.inbox = inbox.textContent.trim();
    document.querySelector(".sidebar [data-view=all]").click();
    report.status = await until("the message count", () => {
      const e = document.querySelector("[data-testid=message-list] .list-status");
      const t = e ? e.textContent.trim() : "";
      return (expect === null ? /^\d+ messages?$/.test(t) : t === expect) ? t : null;
    });
    report.stage = "list";
    if (document.querySelector("[data-testid=message-list] .msg")) {
      // The list may still be replacing its rows: click until one opens.
      let tries = 0;
      report.opened = await until("the reader", () => {
        const h = document.querySelector("[data-testid=reader] h1, [data-testid=reader] h2");
        if (h && h.textContent.trim().length > 0) return true;
        const first = document.querySelector("[data-testid=message-list] .msg");
        if (first && tries++ % 10 === 0) first.click();
        return false;
      });
      report.stage = "reader";
    }
    // The skin, and the fonts it has loaded.
    await document.fonts.ready;
    report.skin = document.documentElement.dataset.skin;
    report.fonts = [...new Set([...document.fonts].filter((f) => f.status === "loaded").map((f) => f.family.replaceAll('"', "")))].sort().join(", ");
    report.stage = "skin";
    // The watch over the servers is started by the first who asks for its
    // news, in the app's own runtime, and answers at once where the news
    // begins. No account, so no server is asked anything.
    const ask = async (cmd) => JSON.parse(await window.__TAURI_INTERNALS__.invoke("dispatch", { json: JSON.stringify(cmd) }));
    const news = await Promise.race([ask({ cmd: "watch", args: {} }), sleep(30000).then(() => null)]);
    if (!news || !news.ok || news.ok.type !== "watch") throw new Error("watch: " + JSON.stringify(news));
    report.watch = true;
    report.stage = "watch";
    if (keyring) {
      // A made-up account, never connected to: its password goes to the
      // keyring and goes again with the account.
      const saved = await ask({ cmd: "save_account", args: { name: "Self-check", email: "selfcheck@example.invalid", username: "selfcheck", auth_method: "password", password: "self-check-not-a-secret" } });
      if (!saved.ok) throw new Error("keyring: " + JSON.stringify(saved.err));
      report.keyring = saved.ok.data.has_password === true;
      const gone = await ask({ cmd: "delete_account", args: { id: saved.ok.data.id, dry_run: false } });
      if (!gone.ok) throw new Error("keyring: " + JSON.stringify(gone.err));
      if (!report.keyring) throw new Error("keyring: the password was not stored");
      report.stage = "keyring";
    }
    if (links > 0) {
      // Each in a window of its own, or over the list on a phone.
      const end = Date.now() + 60000;
      for (;;) {
        const here = document.querySelectorAll("[data-testid=compose] [data-field=to] [data-address]").length;
        const windows = here ? [] : (await window.__TAURI_INTERNALS__.invoke("plugin:window|get_all_windows")).filter((w) => String(w.label ?? w).startsWith("compose-"));
        report.links = here + windows.length;
        if (report.links >= links) break;
        if (Date.now() > end) throw new Error("timed out waiting for the messages of mail links");
        await sleep(100);
      }
      report.stage = "links";
    }
    report.ok = true;
  } catch (e) {
    report.error = String((e && e.message) || e);
    const e2 = document.querySelector("[data-testid=message-list] .list-status");
    report.lastStatus = e2 ? e2.textContent.trim() : null;
  }
  report.userAgent = navigator.userAgent;
  await until("the bridge to the app", () => window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke);
  await window.__TAURI_INTERNALS__.invoke("smoke_report", { report: JSON.stringify(report) });
})();
"#;
