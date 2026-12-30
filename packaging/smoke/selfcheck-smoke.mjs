// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Start-up smoke test of a built Lalia app through its own self-check
// (PLAN.md section 8, M5), for the platforms where WebDriver cannot reach
// the web view: macOS and Windows. It also runs on Linux.
//
//   node packaging/smoke/selfcheck-smoke.mjs APP LALIA_CLI
//
// APP is the desktop app's executable, LALIA_CLI the command line. 50
// generated messages are imported into a temporary data directory, the app
// is started with LALIA_SMOKE_REPORT set, and its report must say that the
// window's page loaded, listed the imported messages, opened one, and that
// the watch over the servers answered. The app is started with a mail link,
// and once more with another: the second start hands its link over and ends,
// and each link opens a message to write.
// Nothing outside a temporary directory is touched.

import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [app, cli] = process.argv.slice(2);
if (!app || !cli) {
  console.error("usage: selfcheck-smoke.mjs APP LALIA_CLI");
  process.exit(2);
}
// On Linux the app must not open on the user's desktop: no Wayland, only
// the X display it is given (xvfb-run's virtual one).
if (process.platform === "linux" && !process.env.DISPLAY) {
  console.error("no DISPLAY: run this under xvfb-run");
  process.exit(2);
}

const dir = mkdtempSync(join(tmpdir(), "lalia-smoke-"));
const data = join(dir, "data");
const reportFile = join(dir, "report.json");
let failed = false;
let child;
try {
  const run = (args) => {
    const r = spawnSync(resolve(cli), args, { encoding: "utf8" });
    if (r.status !== 0) throw new Error(`lalia ${args.join(" ")}: ${r.stderr || r.error}`);
    return r.stdout;
  };
  run(["dev", "gen-mbox", "--count", "50", "--seed", "3", "--large-every", "0", "--out", join(dir, "m.mbox")]);
  const expected = JSON.parse(run(["--data-dir", data, "import", join(dir, "m.mbox")])).imported;
  // In the skin that brings its own fonts, which this web view must take.
  run(["--data-dir", data, "settings", "set", "--skin", "amber"]);
  const want = `${expected} message${expected === 1 ? "" : "s"}`;

  const env = { ...process.env, LALIA_DATA_DIR: data, LALIA_SMOKE_REPORT: reportFile, LALIA_SMOKE_EXPECT: want, LALIA_SMOKE_LINKS: "2" };
  if (process.platform === "linux") {
    env.GDK_BACKEND = "x11";
    delete env.WAYLAND_DISPLAY;
  }
  child = spawn(resolve(app), ["mailto:anna@example.org?subject=First"], { env, stdio: ["ignore", "inherit", "inherit"] });
  const finished = new Promise((res, rej) => {
    const timer = setTimeout(() => rej(new Error("the app did not finish its self-check within 120 s")), 120_000);
    child.on("error", (e) => {
      clearTimeout(timer);
      rej(e);
    });
    child.on("exit", (code, signal) => {
      clearTimeout(timer);
      res(code ?? signal);
    });
  });
  // The first has the data directory from its very start.
  await new Promise((r) => setTimeout(r, 4000));
  const second = spawnSync(resolve(app), ["mailto:bo@example.net?subject=Second"], { env, encoding: "utf8", timeout: 30_000 });
  if (second.status !== 0) throw new Error(`the second start did not hand its link over: ${second.status ?? second.error} ${second.stderr}`);
  const exit = await finished;
  child = undefined;
  if (!existsSync(reportFile)) throw new Error(`the app exited (${exit}) without a report`);
  const report = JSON.parse(readFileSync(reportFile, "utf8"));
  console.log(`report: ${JSON.stringify(report)}`);
  if (exit !== 0) throw new Error(`the app exited with ${exit}`);
  if (!report.ok) throw new Error(`self-check stopped at "${report.stage}": ${report.error}`);
  if (report.title !== "Lalia") throw new Error(`page title is "${report.title}"`);
  if (!report.inbox.includes("Inbox")) throw new Error("no Inbox in the sidebar");
  if (report.status !== want) throw new Error(`the list says "${report.status}", not "${want}"`);
  if (expected > 0 && !report.opened) throw new Error("no message was opened");
  if (report.links !== 2) throw new Error(`${report.links} messages opened by mail links, not 2`);
  if (report.skin !== "amber") throw new Error(`the skin is ${report.skin}`);
  for (const f of ["Chakra Petch", "VT323"]) if (!report.fonts.includes(f)) throw new Error(`the font ${f} was not loaded, only ${report.fonts}`);
  if (!report.watch) throw new Error("the watch over the servers did not answer");
  console.log(`smoke test passed: the app started, showed its window and ${want}`);
} catch (e) {
  failed = true;
  console.error(`smoke test failed: ${e.message}`);
} finally {
  if (child) child.kill();
  rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 500 });
}
process.exit(failed ? 1 : 0);
