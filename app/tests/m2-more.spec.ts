// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// The rest of M2: compose and reply, the address book, keyboard shortcuts,
// multi-select, and remote content in HTML mail.

import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { clickToClose, count, expect, listStatus, menu, openApp, rows, search, shot, test, writeMbox, writing, type Lalia } from "./fixtures";

async function sendingAccount(l: Lalia) {
  const sink = await l.smtp();
  await l.api({
    cmd: "save_account",
    args: { name: "Me", email: "me@example.org", username: "me", password: "sink-password", auth_method: "password", smtp: { host: "127.0.0.1", port: sink.port, security: "none" } },
  });
  return sink;
}

test("compose: write with address completion, check, send to the test sink; reply", async ({ page, lalia }) => {
  const sink = await sendingAccount(lalia);
  await lalia.api({ cmd: "save_contact", args: { display_name: "Bo Berg", notes: "", addresses: [{ address: "bo@example.net", label: "" }], groups: [], extra: [] } });
  await openApp(page, lalia);
  await page.locator(".scope-title h2").click();
  let c = await writing(page, () => page.keyboard.press("c"));
  await c.getByRole("combobox", { name: "To" }).fill("Bo B");
  await expect(c.locator(".suggestions [role=option]").first()).toHaveText(/Bo Berg\s*bo@example\.net/);
  await c.getByRole("combobox", { name: "To" }).press("Enter");
  await expect(c.locator("[data-field=to] [data-address]")).toHaveText(/Bo Berg/);
  await c.getByLabel("Subject").fill("Lunch");
  await c.getByLabel("Message text").fill("Lunch on Friday?");
  await c.getByRole("button", { name: "Check" }).click();
  await expect(c.getByTestId("compose-check")).toContainText("Ready: 1 recipient");
  await shot(c, "m2-compose");
  await clickToClose(c, c.getByRole("button", { name: "Send" }));
  await expect(page.getByText("Sent to 1 recipient")).toBeVisible();
  await expect.poll(() => sink.delivered().length).toBe(1);

  // Reply from the reader.
  await page.locator(".sidebar [data-view=all]").click();
  await search(page, "subject:Rehearsal");
  await rows(page).first().click();
  c = await writing(page, () => page.getByTestId("reader").getByRole("button", { name: "Reply", exact: true }).click());
  await expect(c.getByLabel("Subject")).toHaveValue(/^Re: /);
  await expect(c.getByLabel("Message text")).toHaveValue(/wrote:/);
  await clickToClose(c, c.getByRole("button", { name: "Send" }));
  await expect(page.getByText(/Sent to 1 recipient/).last()).toBeVisible();
  await expect.poll(() => sink.delivered().length).toBe(2);
});

test("address book: suggestions from mail, edit, groups, and the mail of a contact", async ({ page, lalia }) => {
  await lalia.api({ cmd: "harvest_addresses" });
  await openApp(page, lalia);
  await menu(page, "Address book");
  const ab = page.getByTestId("address-book");
  await ab.getByRole("tab", { name: "From your mail" }).click();
  const first = ab.locator("tbody tr").first();
  const address = (await first.locator("td").nth(1).textContent())!.trim();
  await first.getByRole("button", { name: "Add" }).click();
  await ab.getByRole("tab", { name: /Contacts/ }).click();
  await ab.getByLabel("Find a contact").fill(address);
  await ab.locator(".pick-list button", { hasText: address }).click();
  const ed = ab.getByTestId("contact-editor");
  await ed.getByLabel("Contact name").fill("Test Person");
  await ed.getByLabel("New group").fill("Friends");
  await ed.getByLabel("Notes").fill("Met at the bird count.");
  await ed.getByRole("button", { name: "Save contact" }).click();
  await expect(ab.getByLabel("Group", { exact: true })).toContainText("Friends (1)");
  await shot(page, "m2-address-book");
  await ed.getByRole("button", { name: "Show messages" }).click();
  const n = await count(lalia, `contact:${address}`);
  expect(n).toBeGreaterThan(0);
  await expect(listStatus(page)).toHaveText(`${n} message${n === 1 ? "" : "s"}`);
  expect(await count(lalia, "contact-group:Friends")).toBe(n);
});

test("keyboard: move, flag, trash with undo, go to views, help", async ({ page, lalia }) => {
  await openApp(page, lalia);
  await page.locator(".scope-title h2").click();
  await page.keyboard.press("j");
  const current = page.locator("[data-testid=message-list] .msg.current");
  await expect(current).toHaveCount(1);
  const first = await current.getAttribute("data-id");
  await page.keyboard.press("j");
  await expect(current).not.toHaveAttribute("data-id", first!);
  await page.keyboard.press("k");
  await expect(current).toHaveAttribute("data-id", first!);
  const id = Number(first);

  await page.keyboard.press("s");
  await expect.poll(async () => (await lalia.api({ cmd: "read_message", args: { id } })).is_flagged).toBe(true);
  const before = await count(lalia, "in:inbox");
  await page.keyboard.press("Delete");
  await expect(page.locator(".notice", { hasText: "Moved 1 to the trash" })).toBeVisible();
  await expect.poll(() => count(lalia, "in:trash")).toBe(1);
  await page.locator(".notice", { hasText: "Moved 1 to the trash" }).getByRole("button", { name: "Undo" }).click();
  await expect.poll(() => count(lalia, "in:trash")).toBe(0);
  expect(await count(lalia, "in:inbox")).toBe(before);

  await page.keyboard.press("g");
  await page.keyboard.press("t");
  await expect(page.locator(".scope-title h2")).toHaveText("Attachments");
  await page.keyboard.press("g");
  await page.keyboard.press("i");
  await expect(page.locator(".scope-title h2")).toHaveText("Inbox");
  await page.keyboard.press("?");
  await expect(page.getByTestId("help-dialog")).toContainText("Make a filter from this mail");
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("help-dialog")).toHaveCount(0);
});

test("several messages selected at once: mark read, put in a box, with undo", async ({ page, lalia }) => {
  await lalia.api({ cmd: "save_box", args: { name: "Picked", stay_until_read: true, notify: true } });
  await openApp(page, lalia);
  await search(page, "is:unread");
  const n = await count(lalia, "in:inbox is:unread");
  expect(n).toBeGreaterThan(3);
  await rows(page).nth(0).click();
  await rows(page).nth(2).click({ modifiers: ["Shift"] });
  const bar = page.getByTestId("selection-bar");
  await expect(bar).toContainText("3 selected");
  const intoBox = async () => {
    await bar.getByRole("button", { name: "Box", exact: true }).click();
    await page.getByRole("menu", { name: "Box" }).getByRole("menuitem", { name: "Picked" }).click();
  };
  await intoBox();
  const notice = page.locator(".notice", { hasText: "Moved 3 messages to Picked" });
  await expect(notice).toBeVisible();
  expect(await count(lalia, "box:Picked")).toBe(3);
  await notice.getByRole("button", { name: "Undo" }).click();
  await expect.poll(() => count(lalia, "box:Picked")).toBe(0);
  await intoBox();
  await expect.poll(() => count(lalia, "box:Picked")).toBe(3);
  await bar.getByRole("button", { name: "Mark read" }).click();
  await expect.poll(() => count(lalia, "in:inbox is:unread")).toBe(n - 3);
});

test("HTML mail: no scripts, remote pictures blocked until allowed", async ({ page, lalia }) => {
  const dir = mkdtempSync(join(tmpdir(), "lalia-html-"));
  const mbox = writeMbox(dir, "html.mbox", [
    [
      "From: News <news@shop.example.com>",
      "To: me@example.org",
      "Subject: Our autumn offers",
      "Message-ID: <html-1@shop.example.com>",
      "Date: Fri, 04 Dec 2026 12:00:00 +0000",
      "MIME-Version: 1.0",
      "Content-Type: text/html; charset=utf-8",
      "",
      '<h1 onclick="alert(1)">Autumn offers</h1><script>document.title="pwned"</script>',
      '<p>See <a href="https://shop.example.com/">the shop</a>.</p><img src="https://tracker.example.com/open.gif" width="1" height="1">',
      "",
    ].join("\n"),
  ]);
  await lalia.api({ cmd: "import", args: { path: mbox } });
  await openApp(page, lalia);
  await search(page, "subject:autumn");
  await rows(page).first().click();
  const banner = page.getByTestId("remote-banner");
  await expect(banner).toContainText("1 remote picture blocked");
  const frame = page.frameLocator("iframe.mail-frame");
  await expect(frame.locator("h1")).toHaveText("Autumn offers");
  await expect(frame.locator("script")).toHaveCount(0);
  await expect(frame.locator("img[src^=http]")).toHaveCount(0);
  await expect(frame.locator("a")).toHaveAttribute("rel", /noopener/);
  expect(await page.title()).toBe("Lalia");
  await shot(page, "m2-html-blocked");
  await banner.getByRole("button", { name: "Load them" }).click();
  await expect(frame.locator("img[src^=http]")).toHaveCount(1);
  await expect(banner).toHaveCount(0);
});

test("a narrow window (the smallest the app allows): every toolbar button is on screen", async ({ page, lalia }) => {
  await page.setViewportSize({ width: 800, height: 500 });
  await openApp(page, lalia);
  for (const [name, el] of [
    ["Write", page.locator(".toolbar").getByRole("button", { name: "Write", exact: true })],
    ["Check mail", page.getByRole("button", { name: "Check mail", exact: true })],
    ["More", page.getByRole("button", { name: "More", exact: true })],
  ] as const) {
    const box = await el.boundingBox();
    expect(box, name).not.toBeNull();
    expect(box!.x + box!.width, name).toBeLessThanOrEqual(800);
  }
  await expect(rows(page).first()).toBeVisible();
  await shot(page, "m2-narrow");
});
