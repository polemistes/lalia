// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// The frame: panes resized by dragging, how the list tells read from
// unread, the toolbar's buttons and menu. And checking mail: automatic
// checks, and new mail announced unless the account or a filter says no.

import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import type { Locator, Page } from "@playwright/test";

import { count, expect, menu, openApp, rows, search, shot, test, writeMbox, type Dovecot, type Lalia } from "./fixtures";

const box = async (l: Locator) => (await l.boundingBox())!;

/**
 * Drag the line between two panes by (dx, dy), with the browser's own
 * mouse input. Not with page.mouse: while a button is down, Playwright
 * runs a script in every frame to see whether something is being dragged
 * and dropped, and the frame that shows a mail never answers, since
 * scripts are off in it.
 */
async function drag(page: Page, line: Locator, dx: number, dy: number) {
  const b = await box(line);
  const [x, y] = [b.x + b.width / 2, b.y + b.height / 2];
  const cdp = await page.context().newCDPSession(page);
  // As a real mouse reports it: while the button is held, a move names it.
  const mouse = (type: "mouseMoved" | "mousePressed" | "mouseReleased", px: number, py: number, held: boolean) =>
    cdp.send("Input.dispatchMouseEvent", { type, x: px, y: py, button: held || type !== "mouseMoved" ? "left" : "none", buttons: held ? 1 : 0, clickCount: type === "mouseMoved" ? 0 : 1 });
  await mouse("mouseMoved", x, y, false);
  await mouse("mousePressed", x, y, true);
  for (let i = 1; i <= 8; i++) await mouse("mouseMoved", x + (dx * i) / 8, y + (dy * i) / 8, true);
  await mouse("mouseReleased", x + dx, y + dy, false);
  await cdp.detach();
}

const panes = async (l: Lalia) => (await l.api({ cmd: "get_settings" })).ui.panes ?? {};

test("panes: the sidebar, the list and the reader are resized by dragging, and keep their sizes", async ({ page, lalia }) => {
  // The newest mail is an HTML one, shown in a frame: dragging across a
  // frame is the hard case, since a frame takes the pointer for itself.
  const dir = mkdtempSync(join(tmpdir(), "lalia-panes-"));
  const mbox = writeMbox(dir, "html.mbox", [
    ["From: News <news@shop.example.com>", "To: me@example.org", "Subject: A page of offers", "Message-ID: <panes-1@shop.example.com>", "Date: Sat, 05 Dec 2026 12:00:00 +0000", "MIME-Version: 1.0", "Content-Type: text/html; charset=utf-8", "", "<h1>Offers</h1><p>All week.</p>", ""].join("\n"),
  ]);
  await lalia.api({ cmd: "import", args: { path: mbox } });
  await openApp(page, lalia);
  await rows(page).first().click();
  const sidebar = page.locator(".sidebar");
  const list = page.locator(".pane-list");
  const reader = page.getByTestId("reader");
  await expect(reader.locator(".subject")).toHaveText("A page of offers");
  await expect(reader.locator("iframe.mail-frame")).toBeVisible();
  expect((await box(sidebar)).width).toBe(230);

  // The sidebar.
  const sideLine = page.getByRole("separator", { name: "Width of the sidebar" });
  await drag(page, sideLine, 90, 0);
  expect((await box(sidebar)).width).toBe(320);
  await expect.poll(async () => (await panes(lalia)).sidebar).toBe(320);

  // The list and the reader, side by side. The reader's frame must not
  // swallow the pointer on the way.
  const listLine = page.getByRole("separator", { name: "Width of the message list" });
  const before = (await box(list)).width;
  const readerBefore = (await box(reader)).width;
  await drag(page, listLine, 150, 0);
  expect(Math.abs((await box(list)).width - (before + 150))).toBeLessThan(3);
  expect(Math.abs((await box(reader)).width - (readerBefore - 150))).toBeLessThan(3);
  await drag(page, listLine, -260, 0);
  const narrow = (await box(list)).width;
  expect(Math.abs(narrow - (before - 110))).toBeLessThan(3);
  await expect.poll(async () => (await panes(lalia)).right).toBeGreaterThan(0);
  await shot(page, "panes-resized");

  // From the keyboard too.
  await listLine.focus();
  await page.keyboard.press("ArrowRight");
  expect(Math.abs((await box(list)).width - (narrow + 16))).toBeLessThan(3);
  await page.keyboard.press("ArrowLeft");

  // A pane cannot be dragged away: both keep a usable size.
  await drag(page, listLine, 2000, 0);
  expect((await box(reader)).width).toBeGreaterThanOrEqual(259);
  await drag(page, listLine, -2000, 0);
  expect((await box(list)).width).toBeGreaterThanOrEqual(219);
  await drag(page, listLine, narrow - (await box(list)).width, 0);
  await expect.poll(async () => Math.abs((await box(list)).width - narrow)).toBeLessThan(3);
  const kept = (await panes(lalia)).right;

  // The sizes are kept when the app is opened again.
  await expect.poll(async () => (await panes(lalia)).right).toBe(kept);
  await page.reload();
  await expect(page.locator(".sidebar [data-view=inbox]")).toBeVisible();
  await rows(page).first().click();
  await expect(reader.locator("iframe.mail-frame")).toBeVisible();
  expect((await box(sidebar)).width).toBe(320);
  expect(Math.abs((await box(list)).width - narrow)).toBeLessThan(3);

  // The reader below the list: the line between them moves up and down,
  // with a size of its own.
  await page.getByRole("button", { name: "Layout…" }).click();
  await page.getByLabel("Reader position").selectOption("bottom");
  await page.getByRole("button", { name: "Save layout" }).click();
  const rowLine = page.getByRole("separator", { name: "Height of the message list" });
  await expect(rowLine).toBeVisible();
  await expect(page.getByTestId("layout-editor")).toHaveCount(0);
  const height = (await box(list)).height;
  await drag(page, rowLine, 0, -120);
  expect(Math.abs((await box(list)).height - (height - 120))).toBeLessThan(3);
  await expect.poll(async () => (await panes(lalia)).bottom).toBeGreaterThan(0);
  expect((await panes(lalia)).right).toBe(kept);
  await shot(page, "panes-reader-below");

  // A double click gives the usual size back.
  await rowLine.dblclick();
  await expect.poll(async () => Math.abs((await box(list)).height - height)).toBeLessThan(3);
  await sideLine.dblclick();
  await expect.poll(async () => (await box(sidebar)).width).toBe(230);
  await expect.poll(async () => (await panes(lalia)).sidebar).toBe(230);
});

test("the list: senders are bold, unread mail has a grey background", async ({ page, lalia }) => {
  await openApp(page, lalia);
  await page.locator(".sidebar [data-view=all]").click();
  const style = (l: Locator, prop: "fontWeight" | "backgroundColor") => l.evaluate((e, p) => getComputedStyle(e)[p], prop);
  const rgb = (c: string) => c.match(/\d+/g)!.slice(0, 3).map(Number);
  const check = async (from: string, subject: string) => {
    const unread = page.locator(".msg.unread").first();
    const read = page.locator(".msg.read").first();
    await expect(unread).toBeVisible();
    await expect(read).toBeVisible();
    // The sender is bold whether the mail is read or not.
    expect(Number(await style(read.locator(from), "fontWeight"))).toBeGreaterThanOrEqual(600);
    expect(Number(await style(unread.locator(from), "fontWeight"))).toBeGreaterThanOrEqual(600);
    if (subject) {
      expect(Number(await style(read.locator(subject), "fontWeight"))).toBeLessThan(600);
      expect(Number(await style(unread.locator(subject), "fontWeight"))).toBeGreaterThanOrEqual(600);
    }
    // Unread: grey, and clearly not the background of read mail.
    const [u, r] = [rgb(await style(unread, "backgroundColor")), rgb(await style(read, "backgroundColor"))];
    expect(Math.max(...u) - Math.min(...u), `grey: ${u}`).toBeLessThan(12);
    expect(Math.abs(u[0] - r[0]), `unread ${u} against read ${r}`).toBeGreaterThan(12);
  };
  await check(".from", ".subject");
  await shot(page, "list-unread-grey");
  await page.getByRole("radio", { name: "Table" }).click();
  await check(".cell-from", ".cell-subject");
  await page.getByRole("radio", { name: "Conversations" }).click();
  await check(".from", "");
  await page.getByRole("radio", { name: "List" }).click();
});

test("the toolbar: Write and the filter button look like the others; More opens under its button", async ({ page, lalia }) => {
  await openApp(page, lalia);
  const looks = (l: Locator) => l.evaluate((e) => [getComputedStyle(e).backgroundColor, getComputedStyle(e).color, getComputedStyle(e).borderColor].join(" "));
  const write = page.getByRole("button", { name: "Write", exact: true });
  expect(await looks(write)).toBe(await looks(page.getByRole("button", { name: "Check mail", exact: true })));
  await rows(page).first().click();
  const actions = page.getByRole("toolbar", { name: "Message actions" });
  expect(await looks(actions.getByRole("button", { name: "Filter mail like this…" }))).toBe(await looks(actions.getByRole("button", { name: "Reply", exact: true })));

  // The menu hangs under More, from its left edge, at the size the window
  // opens with.
  const more = page.getByRole("button", { name: "More", exact: true });
  const items = page.getByRole("menu", { name: "More" });
  await more.click();
  await expect(more).toHaveAttribute("aria-expanded", "true");
  const [b, m] = [await box(more), await box(items)];
  expect(Math.abs(m.x - b.x)).toBeLessThan(2);
  expect(m.y).toBeGreaterThanOrEqual(b.y + b.height);
  expect(m.y - (b.y + b.height)).toBeLessThan(12);
  await shot(page, "more-menu");

  // It closes on a click elsewhere, on Escape, and when an item is chosen.
  await page.locator(".scope-title").click();
  await expect(items).toHaveCount(0);
  await more.click();
  await page.keyboard.press("ArrowDown");
  await expect(items.getByRole("menuitem").first()).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(items).toHaveCount(0);
  await expect(more).toBeFocused();
  await menu(page, "Keyboard shortcuts");
  await expect(items).toHaveCount(0);
  await page.getByRole("button", { name: "Close dialog" }).click();

  // Where the window ends before the menu would, it stays inside, hung
  // from the button's other edge.
  for (const width of [1250, 1100, 800]) {
    await page.setViewportSize({ width, height: 600 });
    await more.click();
    const [b2, m2] = [await box(more), await box(items)];
    expect(m2.x, `at ${width}`).toBeGreaterThanOrEqual(0);
    expect(m2.x + m2.width, `at ${width}`).toBeLessThanOrEqual(width);
    expect(Math.min(Math.abs(m2.x - b2.x), Math.abs(m2.x + m2.width - (b2.x + b2.width))), `at ${width}`).toBeLessThan(2);
    await page.keyboard.press("Escape");
  }
});

const mail = (from: string, subject: string) => `From: ${from}\nTo: tester@example.org\nSubject: ${subject}\nDate: Sat, 05 Dec 2026 10:00:00 +0000\nMessage-ID: <${subject.replace(/\W+/g, "-")}@new.example>\n\nHello.\n`;

/** An account on the test server, made and checked once (a first check announces nothing). */
async function account(l: Lalia, dv: Dovecot): Promise<string> {
  const a = await l.api({
    cmd: "save_account",
    args: { email: "tester@example.org", username: dv.user, password: dv.password, imap: { host: "127.0.0.1", port: dv.port, security: "none" } },
  });
  const out = await l.api({ cmd: "sync", args: {} });
  expect(out[0].report.new_messages).toBeGreaterThan(0);
  expect(out[0].report.new_mail.count).toBe(0);
  return a.id;
}

test("checking mail: new mail is fetched without asking and announced, unless a filter or the account says no", async ({ page, lalia }) => {
  const dv = await lalia.dovecot(20);
  const id = await account(lalia, dv);
  await openApp(page, lalia);

  // A filter made from a mail, with its notification turned off.
  dv.deliver(mail("Shop News <news@shop.example>", "Offers this week"));
  await page.getByRole("button", { name: "Check mail" }).click();
  await expect(page.getByText("Mail checked: 1 new message")).toBeVisible({ timeout: 30_000 });
  await search(page, "from:news@shop.example");
  await rows(page).first().click();
  await page.getByRole("button", { name: "Filter mail like this…" }).click();
  const filter = page.getByTestId("filter-dialog");
  await filter.getByLabel("A new category").check();
  await filter.getByLabel("New category name").fill("Shops");
  const quiet = filter.getByLabel("Show a notification when new mail like this arrives");
  await expect(quiet).toBeChecked();
  await quiet.uncheck();
  await shot(page, "filter-no-notification");
  await filter.getByRole("button", { name: "Save rule" }).click();
  await expect(filter).toHaveCount(0);
  const rule = async () => (await lalia.api({ cmd: "list_categories" })).find((c: any) => c.name === "Shops").rules[0];
  expect((await rule()).notify).toBe(false);

  // New mail arrives while the app is closed. When it opens, it checks
  // the account by itself, announces the one and keeps quiet about the
  // other, which is sorted all the same.
  dv.deliver(mail("Anna Berg <anna@friends.example>", "Lunch on Friday"));
  dv.deliver(mail("Shop News <news@shop.example>", "More offers"));
  await page.reload();
  await expect(page.getByText("New mail from Anna Berg: Lunch on Friday")).toBeVisible({ timeout: 30_000 });
  await expect(page.locator(".notice").filter({ hasText: "More offers" })).toHaveCount(0);
  await shot(page, "new-mail-notice");
  expect(await count(lalia, "category:Shops")).toBe(2);
  // The list shows it without being asked.
  await expect(rows(page).filter({ hasText: "Anna Berg" }).first()).toBeVisible();

  // The rule's notification is turned on again in the category.
  await page.locator('.sidebar [aria-label="Edit category Shops"]').click();
  const cat = page.getByTestId("category-dialog");
  const notify = cat.getByLabel("Notify about new mail");
  await expect(notify).not.toBeChecked();
  await notify.check();
  await expect.poll(async () => (await rule()).notify).toBe(true);
  await cat.getByRole("button", { name: "Cancel" }).click();

  // The account's settings: checked automatically every ten minutes and
  // announced, unless changed.
  await menu(page, "Accounts…");
  const dlg = page.getByTestId("accounts-dialog");
  await dlg.getByRole("button", { name: /tester@example\.org/ }).first().click();
  const checking = dlg.getByTestId("checking-mail");
  const auto = checking.getByLabel("Check for new mail automatically, every");
  const minutes = checking.getByLabel("Minutes between checks");
  const announce = checking.getByLabel("Show a notification when new mail arrives");
  await expect(auto).toBeChecked();
  await expect(minutes).toHaveValue("10");
  await expect(announce).toBeChecked();
  await expect(checking).toContainText("Last checked");
  await minutes.fill("25");
  await announce.uncheck();
  await shot(page, "account-checking-mail");
  await dlg.getByRole("button", { name: "Save", exact: true }).click();
  await expect(dlg.getByTestId("account-status")).toHaveText("Saved.");
  let a = await lalia.api({ cmd: "get_account", args: { id } });
  expect([a.check_automatically, a.check_interval_minutes, a.notify_new_mail, a.has_password]).toEqual([true, 25, false, true]);
  await dlg.getByRole("button", { name: "Close dialog" }).click();

  // No announcement now; the mail still comes in at the next start.
  dv.deliver(mail("Bo Dahl <bo@friends.example>", "Quiet account"));
  await page.reload();
  await expect.poll(() => count(lalia, "from:bo@friends.example"), { timeout: 30_000 }).toBe(1);
  await expect(rows(page).filter({ hasText: "Bo Dahl" }).first()).toBeVisible();
  await expect(page.locator(".notice").filter({ hasText: "New mail" })).toHaveCount(0);

  // Not checked automatically: only when asked.
  await menu(page, "Accounts…");
  await dlg.getByRole("button", { name: /tester@example\.org/ }).first().click();
  await auto.uncheck();
  await expect(minutes).toBeDisabled();
  await dlg.getByRole("button", { name: "Save", exact: true }).click();
  await expect(dlg.getByTestId("account-status")).toHaveText("Saved.");
  a = await lalia.api({ cmd: "get_account", args: { id } });
  expect(a.check_automatically).toBe(false);
  await dlg.getByRole("button", { name: "Close dialog" }).click();
  dv.deliver(mail("Cleo Eng <cleo@friends.example>", "Only when asked"));
  await page.reload();
  await expect(page.locator(".sidebar [data-view=inbox]")).toBeVisible();
  expect(await lalia.api({ cmd: "sync_due", args: { startup: true } })).toEqual([]);
  expect(await count(lalia, "from:cleo@friends.example")).toBe(0);
  await page.getByRole("button", { name: "Check mail" }).click();
  await expect(page.getByText("Mail checked: 1 new message")).toBeVisible({ timeout: 30_000 });
  expect(await count(lalia, "from:cleo@friends.example")).toBe(1);
});
