// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Test fixtures: every test gets its own data directory (a copy of one
// made from a generated mailbox) and its own dev bridge, and can start a
// private Dovecot and SMTP sink. Nothing here touches real mail or the
// system keyring.

import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

import { test as base, expect, type Locator, type Page } from "@playwright/test";

const here = dirname(fileURLToPath(import.meta.url));
export const root = resolve(here, "../..");
export const lalia = process.env.LALIA_BIN ?? join(root, "target/release/lalia");
const dist = join(root, "app/dist");
const work = join(root, ".devdata/e2e");
export const shots = join(root, ".devdata/e2e/shots");

/**
 * The base data directory: a generated mailbox of `count` messages,
 * imported once per run. `organized`: with accounts (without servers),
 * boxes, filters and tags, as `lalia dev organize` makes them.
 */
export function baseData(count = 400, organized = false): string {
  const dir = join(work, `base-${count}${organized ? "-organized" : ""}`);
  if (existsSync(join(dir, "ready"))) return dir;
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  const mbox = join(dir, "fixture.mbox");
  const run = (args: string[]) => {
    const r = spawnSync(lalia, args, { encoding: "utf8" });
    if (r.status !== 0) throw new Error(`lalia ${args.join(" ")}: ${r.stderr}`);
    return r.stdout;
  };
  run(["dev", "gen-mbox", "--count", String(count), "--seed", "7", "--large-every", "0", "--out", mbox]);
  run(["--data-dir", join(dir, "data"), "import", mbox]);
  if (organized) run(["--data-dir", join(dir, "data"), "dev", "organize"]);
  writeFileSync(join(dir, "ready"), "");
  return dir;
}

/** Start a process and wait for a line matching `ready`; returns the process and the match. */
async function startAndWait(cmd: string, args: string[], ready: RegExp, env: NodeJS.ProcessEnv = {}): Promise<{ proc: ChildProcess; match: RegExpMatchArray; lines: string[] }> {
  const proc = spawn(cmd, args, { env: { ...process.env, ...env }, stdio: ["ignore", "pipe", "pipe"] });
  const lines: string[] = [];
  const rl = createInterface({ input: proc.stdout! });
  let stderr = "";
  proc.stderr!.on("data", (d) => (stderr += d));
  const match = await new Promise<RegExpMatchArray>((res, rej) => {
    const t = setTimeout(() => rej(new Error(`${cmd} did not start: ${stderr}`)), 30_000);
    rl.on("line", (l) => {
      lines.push(l);
      const m = l.match(ready);
      if (m) {
        clearTimeout(t);
        res(m);
      }
    });
    proc.on("exit", (c) => rej(new Error(`${cmd} exited with ${c}: ${stderr}`)));
  });
  return { proc, match, lines };
}

export interface Dovecot {
  port: number;
  user: string;
  password: string;
  /** New mail arrives: a message (headers and body as text) is put in a folder. */
  deliver: (message: string, folder?: string) => void;
  /**
   * Another program at the account, such as a phone: sets or clears flags
   * on the Inbox mail with this subject, and says which flags it has then.
   */
  flags: (subject: string, change?: { add?: string[]; remove?: string[] }) => string[];
}

export interface Lalia {
  url: string;
  dataDir: string;
  /** Run an API command through the bridge. */
  api: (cmd: unknown) => Promise<any>;
  /** Start a private Dovecot filled with `fill` messages. */
  dovecot: (fill?: number) => Promise<Dovecot>;
  /** Start the SMTP sink; `delivered()` returns the lines it printed about deliveries. */
  smtp: () => Promise<{ port: number; delivered: () => string[] }>;
}

export const test = base.extend<{ lalia: Lalia; fresh: boolean; organized: boolean; count: number; scaleData: string | null }>({
  fresh: [false, { option: true }],
  /** Start from mail that is sorted into boxes, with accounts and tags. */
  organized: [false, { option: true }],
  count: [400, { option: true }],
  /** A large data directory to use instead of the base data: its database
   * is copied and its message store linked, which is too big to copy. */
  scaleData: [null, { option: true }],
  lalia: async ({ fresh, organized, count, scaleData }, use, info) => {
    const dir = mkdtempSync(join(tmpdir(), "lalia-e2e-"));
    const dataDir = join(dir, "data");
    if (scaleData) {
      mkdirSync(dataDir);
      for (const f of ["lalia.db", "lalia.db-wal", "lalia.db-shm"]) if (existsSync(join(scaleData, f))) cpSync(join(scaleData, f), join(dataDir, f));
      for (const d of ["messages", "thumbnails"]) if (existsSync(join(scaleData, d))) symlinkSync(join(scaleData, d), join(dataDir, d));
    } else if (!fresh) cpSync(join(baseData(count, organized), "data"), dataDir, { recursive: true });
    const env = { LALIA_TEST_SECRETS_FILE: join(dir, "secrets.json") };
    const bridge = await startAndWait(lalia, ["--data-dir", dataDir, "dev", "bridge", "--static", dist], /^bridge (\S+) token (\S+)$/, env);
    const url = bridge.match[1];
    const token = bridge.match[2];
    const others: ChildProcess[] = [];
    const api = async (cmd: unknown) => {
      const r = await fetch(`${url}api`, { method: "POST", headers: { "content-type": "application/json", "x-lalia-token": token }, body: JSON.stringify(cmd) });
      const reply = await r.json();
      if (reply.err) throw new Error(`${reply.err.kind}: ${reply.err.message}`);
      return reply.ok.data;
    };
    const dovecot = async (fill = 30) => {
      const d = await startAndWait(lalia, ["dev", "dovecot", "--fill", String(fill)], /^press Ctrl-C/);
      others.push(d.proc);
      const port = Number(/IMAP [^:]+:(\d+)/.exec(d.lines.join("\n"))![1]);
      const [, user, password] = /user (\S+) password (\S+)/.exec(d.lines.join("\n"))!;
      const deliver = (message: string, folder = "INBOX") => {
        const file = join(dir, `new-${Date.now()}-${Math.random().toString(36).slice(2)}.eml`);
        writeFileSync(file, message);
        const r = spawnSync(lalia, ["dev", "imap-append", file, "--port", String(port), "--user", user, "--password", password, "--folder", folder], { encoding: "utf8" });
        if (r.status !== 0) throw new Error(`imap-append: ${r.stderr}`);
      };
      const flags = (subject: string, change: { add?: string[]; remove?: string[] } = {}) => {
        const args = ["dev", "imap-flags", subject, "--port", String(port), "--user", user, "--password", password];
        for (const f of change.add ?? []) args.push("--add", f);
        for (const f of change.remove ?? []) args.push("--remove", f);
        const r = spawnSync(lalia, args, { encoding: "utf8" });
        if (r.status !== 0) throw new Error(`imap-flags: ${r.stderr}`);
        const found = JSON.parse(r.stdout) as { uid: number; flags: string[] }[];
        if (found.length !== 1) throw new Error(`imap-flags: ${found.length} messages with "${subject}" in the subject`);
        return found[0].flags;
      };
      return { port, user, password, deliver, flags };
    };
    const smtp = async () => {
      const d = await startAndWait(lalia, ["dev", "smtp-sink"], /^press Ctrl-C/);
      others.push(d.proc);
      const port = Number(/SMTP [^:]+:(\d+)/.exec(d.lines.join("\n"))![1]);
      return { port, delivered: () => d.lines.filter((l) => l.startsWith("delivered")) };
    };
    await use({ url, dataDir, api, dovecot, smtp });
    for (const p of others) p.kill("SIGINT");
    bridge.proc.kill("SIGTERM");
    await Promise.all(others.map((p) => new Promise((r) => (p.exitCode !== null ? r(null) : p.on("exit", r)))));
    if (info.status === info.expectedStatus) rmSync(dir, { recursive: true, force: true });
  },
});

export { expect };

/** Open the app and wait until the views have loaded. */
export async function openApp(page: Page, l: Lalia) {
  await page.goto(l.url);
  await expect(page.locator(".sidebar [data-view=inbox]")).toBeVisible();
}

/** A screenshot for review, kept out of the repository. */
export async function shot(page: Page, name: string) {
  mkdirSync(shots, { recursive: true });
  await page.screenshot({ path: join(shots, `${name}.png`) });
}

/** Do something that opens a window to write in, and return that window. */
export async function writing(page: Page, open: () => Promise<unknown>): Promise<Page> {
  const [w] = await Promise.all([page.waitForEvent("popup"), open()]);
  await expect(w.getByTestId("compose").getByLabel("Message text")).toBeVisible();
  return w;
}

/**
 * Click something that closes the window `w`, and wait until it has closed.
 * The window may be gone before the click is reported as done, which
 * Playwright takes for an error.
 */
export async function clickToClose(w: Page, button: Locator) {
  const closed = w.waitForEvent("close");
  await button.click().catch((e) => {
    if (!w.isClosed()) throw e;
  });
  await closed;
}

/** The list rows currently rendered. */
export const rows = (page: Page) => page.locator("[data-testid=message-list] .msg");

/** Search with the search box. */
export async function search(page: Page, q: string) {
  await page.locator("#search").fill(q);
  await page.locator("#search").press("Enter");
}

/** The status line above the list ("24 messages"). */
export const listStatus = (page: Page) => page.locator("[data-testid=message-list] .list-status");

/** Open the "More" menu and pick an item. */
export async function menu(page: Page, item: string | RegExp) {
  await page.getByRole("button", { name: "More", exact: true }).click();
  await page.getByRole("menu", { name: "More" }).getByRole("menuitem", { name: item }).click();
}

/** A box in the sidebar. */
export const sidebarBox = (page: Page, name: string) => page.locator(`.sidebar [data-box="${name}"]`);

/** A tag in the sidebar. */
export const sidebarTag = (page: Page, name: string) => page.locator(`.sidebar [data-tag="${name}"]`);

/** A location in the sidebar: `anywhere`, `server_only`, `device_only` or `both`. */
export const sidebarLocation = (page: Page, where: string) => page.locator(`.sidebar [data-location-filter=${where}]`);

/** The number at the end of a row of the sidebar: how much mail there is in all. */
export const total = (row: Locator) => row.locator(".count").last();

/** Count messages matching a query, through the API. */
export async function count(l: Lalia, query: string, scope?: object): Promise<number> {
  const all = { location: "anywhere", accounts: [], people: [], tags: [] };
  return (await l.api({ cmd: "search", args: { query, target: "messages", limit: 0, scope: { ...all, ...scope } } })).total;
}

/** Write a small mbox with these messages (headers and body as text) and return its path. */
export function writeMbox(dir: string, name: string, messages: string[]): string {
  const p = join(dir, name);
  writeFileSync(p, messages.map((m) => `From MAILER-DAEMON Sat Dec  5 10:00:00 2026\n${m.replace(/\r\n/g, "\n")}\n`).join(""));
  return p;
}
