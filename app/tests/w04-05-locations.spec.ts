// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Workflows 4 and 5: server and device, against a private Dovecot.

import type { Page } from "@playwright/test";

import { count, expect, listStatus, menu, openApp, rows, search, shot, sidebarLocation, test, type Lalia } from "./fixtures";

/** Add the test account through the accounts dialog and check its mail. */
async function addAccountAndSync(page: Page, lalia: Lalia) {
  const dv = await lalia.dovecot(30);
  await menu(page, "Accounts…");
  const dlg = page.getByTestId("accounts-dialog");
  await dlg.getByLabel("Email address").fill("tester@example.org");
  await dlg.getByLabel("User name").fill(dv.user);
  await dlg.getByLabel("Password").fill(dv.password);
  await dlg.getByLabel("imap server").fill("127.0.0.1");
  await dlg.getByLabel("imap security").selectOption("none");
  await dlg.getByLabel("imap port").fill(String(dv.port));
  await dlg.getByRole("button", { name: "Save and test" }).click();
  await expect(dlg.getByTestId("account-status")).toHaveText(/Connected: \d+ folders on the server\./);
  await shot(page, "w04-account");
  await dlg.getByRole("button", { name: "Close dialog" }).click();
  // The account is new, so an automatic check may come first; either way
  // its mail is here after this.
  await page.getByRole("button", { name: "Check mail" }).click();
  await expect(page.getByText(/Mail checked: (\d+ new messages|no new mail)/)).toBeVisible({ timeout: 30_000 });
  await expect.poll(() => count(lalia, "location:server-only")).toBeGreaterThan(0);
}

/** The id of the message open in the reader. */
async function openId(page: Page): Promise<number> {
  return Number(await page.locator("[data-testid=message-list] .msg.current").getAttribute("data-id"));
}

test("4. move mail from the server to this device and back", async ({ page, lalia }) => {
  await openApp(page, lalia);
  await addAccountAndSync(page, lalia);

  await sidebarLocation(page, "server_only").click();
  await expect(rows(page).first()).toBeVisible();
  await rows(page).first().click();
  const id = await openId(page);
  const where = page.getByTestId("where");
  await expect(where.locator(".loc")).toHaveAttribute("data-location", "server");

  // Server → this device: preview, then do it; the server changes at the next sync.
  await where.getByRole("button", { name: "Keep on this device only" }).click();
  const bulk = page.getByTestId("bulk-dialog");
  await expect(bulk.getByLabel("Action")).toHaveValue("move_to_device");
  await expect(bulk.getByRole("button", { name: "Do it" })).toBeDisabled();
  await bulk.getByRole("button", { name: "Preview" }).click();
  await expect(bulk.getByTestId("bulk-outcome")).toContainText("Would change: 1 message");
  await shot(page, "w04-move-preview");
  await bulk.getByRole("button", { name: "Do it" }).click();
  await expect(bulk.getByTestId("bulk-outcome")).toContainText("Queued");
  await bulk.getByRole("button", { name: "Close", exact: true }).click();
  await page.getByRole("button", { name: "Check mail" }).click();
  await expect(page.getByText(/Mail checked:/)).toBeVisible({ timeout: 30_000 });

  await sidebarLocation(page, "device_only").click();
  await search(page, `id:${id}`);
  await expect(listStatus(page)).toHaveText("1 message");
  await rows(page).first().click();
  await expect(where.locator(".loc")).toHaveAttribute("data-location", "device");

  // This device → server.
  await where.getByRole("button", { name: "Put on the server…" }).click();
  await expect(bulk.getByLabel("Action")).toHaveValue("move_to_server");
  await expect(bulk.getByLabel("Folder")).not.toHaveValue("");
  await bulk.getByRole("button", { name: "Preview" }).click();
  await expect(bulk.getByTestId("bulk-outcome")).toContainText("Would change: 1 message");
  await bulk.getByRole("button", { name: "Do it" }).click();
  await expect(bulk.getByTestId("bulk-outcome")).toContainText("Queued");
  await bulk.getByRole("button", { name: "Close", exact: true }).click();
  await page.getByRole("button", { name: "Check mail" }).click();
  await expect(page.getByText(/Mail checked:/).last()).toBeVisible({ timeout: 30_000 });
  await expect.poll(async () => (await lalia.api({ cmd: "read_message", args: { id } })).places.length, { timeout: 30_000 }).toBeGreaterThan(0);
});

test("5. server, device and both are told apart, and searches work across them", async ({ page, lalia }) => {
  await openApp(page, lalia);
  await addAccountAndSync(page, lalia);

  // Lalia never keeps mail in both places by itself.
  expect(await count(lalia, "", { location: "both" })).toBe(0);
  await page.locator(".sidebar [data-view=all]").click();
  for (const [where, state] of [
    ["server_only", "server"],
    ["device_only", "device"],
  ]) {
    await sidebarLocation(page, where).click();
    await expect(rows(page).first()).toBeVisible();
    await expect
      .poll(async () => [...new Set(await page.locator("[data-testid=message-list] .msg [data-location]").evaluateAll((els) => els.map((e) => e.getAttribute("data-location"))))])
      .toEqual([state]);
    const n = await count(lalia, "", { location: where });
    await expect(listStatus(page)).toHaveText(`${n} messages`);
    await expect(page.getByTestId("show-only")).toContainText(where === "server_only" ? "Only on the server" : "Only on this device");
  }
  await sidebarLocation(page, "both").click();
  await expect(listStatus(page)).toHaveText("0 messages");

  // One search over all mail finds mail in both places.
  await sidebarLocation(page, "anywhere").click();
  await expect(page.getByTestId("show-only")).toHaveCount(0);
  await search(page, "has:attachment");
  await expect(rows(page).first()).toBeVisible();
  const total = (await lalia.api({ cmd: "search", args: { query: "has:attachment", target: "messages", limit: 500 } })).messages;
  const kinds = new Set(total.map((m: { location: string }) => m.location));
  expect(kinds.has("server")).toBe(true);
  expect(kinds.has("device")).toBe(true);
  // ...and can be narrowed to one place with the query language.
  await search(page, "has:attachment location:server");
  const n = total.filter((m: { location: string }) => m.location === "server" || m.location === "both").length;
  await expect(listStatus(page)).toHaveText(`${n} messages`);
  await shot(page, "w05-locations");
});

test("M6. sync between devices is turned on for an account", async ({ page, lalia }) => {
  await openApp(page, lalia);
  await addAccountAndSync(page, lalia);
  await lalia.api({ cmd: "save_box", args: { name: "Projects", stay_until_read: true, notify: true } });

  await menu(page, "Accounts…");
  const dlg = page.getByTestId("accounts-dialog");
  await dlg.getByRole("button", { name: /tester@example.org/ }).click();
  const box = dlg.getByTestId("device-sync");
  await expect(box).toContainText("Lalia-Settings");
  await box.getByLabel("Sync between devices through this account").check();
  await expect(box).toContainText("Last synced");
  await shot(page, "m6-device-sync");
  await dlg.getByRole("button", { name: "Close dialog" }).click();

  // It runs with mail sync; the settings folder is not a mail folder.
  await page.getByRole("button", { name: "Check mail" }).click();
  await expect(page.getByText(/Mail checked: no new mail/)).toBeVisible({ timeout: 30_000 });
  const accounts = await lalia.api({ cmd: "list_accounts" });
  const folders = await lalia.api({ cmd: "list_folders", args: { account: accounts[0].id } });
  expect(folders.map((f: { path: string }) => f.path)).not.toContain("Lalia-Settings");
  const st = await lalia.api({ cmd: "device_sync_status" });
  expect(st.account).toBe(accounts[0].id);
  expect(st.last_error ?? null).toBeNull();
});
