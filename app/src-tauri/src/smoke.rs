// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Start-up self-check, for testing a built app where no WebDriver can
//! reach its web view (macOS, and the same way on Windows): PLAN.md, M5.
//!
//! When the app is started with `LALIA_SMOKE_REPORT=<file>`, the page gets
//! a script that waits for the sidebar, opens "All mail", waits for the
//! message count (`LALIA_SMOKE_EXPECT`, such as "49 messages", if given)
//! and opens the first message. What it saw is written to the file as JSON
//! and the app exits. `packaging/smoke/selfcheck-smoke.mjs` runs this and
//! judges the report. Without the variable none of this is active.

use std::path::PathBuf;

/// Set when the app was started for a self-check.
pub struct Smoke {
    report: PathBuf,
    expect: Option<String>,
}

impl Smoke {
    pub fn from_env() -> Option<Smoke> {
        let report = std::env::var_os("LALIA_SMOKE_REPORT").filter(|v| !v.is_empty())?;
        Some(Smoke {
            report: report.into(),
            expect: std::env::var("LALIA_SMOKE_EXPECT")
                .ok()
                .filter(|v| !v.is_empty()),
        })
    }

    /// The script that drives the page and reports back.
    pub fn script(&self) -> String {
        let expect = serde_json::to_string(&self.expect).expect("a string or null");
        SCRIPT.replace("__EXPECT__", &expect)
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
