// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Workflows 6-9: import, organizing a lot of mail, duplicates, archive and purge.

import { spawnSync } from "node:child_process";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { count, expect, lalia as laliaBin, listStatus, menu, openApp, rows, search, shot, sidebarCategory, test } from "./fixtures";

function gen(kind: "gen-mbox" | "gen-thunderbird" | "gen-maildir", n: number, seed: number): string {
  const dir = mkdtempSync(join(tmpdir(), "lalia-import-"));
  const out = join(dir, kind === "gen-mbox" ? "mail.mbox" : "store");
  const r = spawnSync(laliaBin, ["dev", kind, "--count", String(n), "--seed", String(seed), "--large-every", "0", "--out", out], { encoding: "utf8" });
  expect(r.status, r.stderr).toBe(0);
  return out;
}

test.describe("import", () => {
  test.use({ fresh: true });

  test("6. import from Thunderbird (mbox tree) and Maildir: check first, then import, never twice", async ({ page, lalia }) => {
    await openApp(page, lalia);
    await expect(listStatus(page)).toHaveText("0 messages");

    for (const [kind, label] of [
      ["gen-thunderbird", "Thunderbird folder tree (mbox with .sbd folders)"],
      ["gen-maildir", "Maildir (Evolution, Dovecot, …)"],
    ] as const) {
      const path = gen(kind, 60, kind === "gen-thunderbird" ? 11 : 12);
      await menu(page, "Import mail…");
      const dlg = page.getByTestId("import-wizard");
      await expect(dlg.getByRole("button", { name: "2. Import" })).toBeDisabled();
      await dlg.getByLabel("Mail to import").fill(path);
      await dlg.getByLabel("Import kind").selectOption({ label });
      await dlg.getByRole("button", { name: "1. Check" }).click();
      await expect(dlg.getByTestId("import-report")).toContainText(/Check: \d+ messages in \d+ folders/);
      await dlg.getByRole("button", { name: "2. Import" }).click();
      await expect(dlg.getByTestId("import-report")).toContainText(/Imported: \d+ messages/);
      if (kind === "gen-thunderbird") await shot(page, "w06-import");
      await dlg.getByRole("button", { name: "Close", exact: true }).click();
    }
    const total = await count(lalia, "");
    expect(total).toBeGreaterThan(100);
    await page.locator(".sidebar [data-view=all]").click();
    await expect(listStatus(page)).toHaveText(`${total} messages`);

    // A second import adds nothing.
    const path = gen("gen-maildir", 60, 12);
    await menu(page, "Import mail…");
    const dlg = page.getByTestId("import-wizard");
    await dlg.getByLabel("Mail to import").fill(path);
    await dlg.getByRole("button", { name: "1. Check" }).click();
    await dlg.getByRole("button", { name: "2. Import" }).click();
    await expect(dlg.getByTestId("import-report")).toContainText("0 new messages");
    expect(await count(lalia, "")).toBe(total);
  });
});

test("7. organize a lot of mail: a view by year, and a whole decade into a category", async ({ page, lalia }) => {
  const old = await count(lalia, "before:2010-01-01");
  expect(old).toBeGreaterThan(20);
  await openApp(page, lalia);

  // A category for it, made in the sidebar.
  await page.getByRole("button", { name: "New category" }).click();
  const cat = page.getByTestId("category-dialog");
  await cat.getByLabel("Category name").fill("Before 2010");
  await cat.getByRole("radio", { name: "Never show in the inbox" }).check();
  await cat.getByRole("button", { name: "Save" }).click();
  await expect(sidebarCategory(page, "Before 2010")).toBeVisible();

  // All of it in one bulk action, previewed first.
  await page.locator(".sidebar [data-view=all]").click();
  await menu(page, "Bulk actions…");
  const bulk = page.getByTestId("bulk-dialog");
  await bulk.getByLabel("Bulk query").fill("before:2010-01-01");
  await bulk.getByLabel("Action").selectOption("assign_category");
  await bulk.getByLabel("Category").selectOption({ label: "Before 2010" });
  await bulk.getByRole("button", { name: "Preview" }).click();
  await expect(bulk.getByTestId("bulk-outcome")).toContainText(`${old} messages match; would change ${old}`);
  await bulk.getByRole("button", { name: "Do it" }).click();
  await expect(bulk.getByTestId("bulk-outcome")).toContainText(`changed ${old}`);
  await bulk.getByRole("button", { name: "Close", exact: true }).click();
  await expect(sidebarCategory(page, "Before 2010").locator(".count").last()).toHaveText(String(old));
  // With "never", it has left the inbox.
  await page.locator(".sidebar [data-view=inbox]").click();
  await search(page, "before:2010-01-01");
  await expect(listStatus(page)).toHaveText("0 messages");
  await page.getByRole("button", { name: "Clear search" }).click();

  // A view of all mail by year.
  await page.getByRole("button", { name: "New view" }).click();
  const vb = page.getByTestId("view-builder");
  await vb.getByLabel("View name").fill("By year");
  await vb.getByLabel("Group by").selectOption("year");
  await vb.getByRole("button", { name: "Save view" }).click();
  await expect(page.locator(".scope-title h2")).toHaveText("By year");
  const heads = page.locator("[data-testid=message-list] .group-head");
  await expect(heads.first()).toContainText("2026");
  await shot(page, "w07-by-year");
});

test("8. duplicates are found at three levels and the extra copies go to the trash, with undo", async ({ page, lalia }) => {
  const report = await lalia.api({ cmd: "find_duplicates", args: { offset: 0, limit: 10 } });
  expect(report.message_id + report.content).toBeGreaterThan(0);
  await openApp(page, lalia);
  await menu(page, "Duplicates…");
  const dlg = page.getByTestId("duplicates-dialog");
  await expect(dlg.getByTestId("dup-summary")).toContainText(`${report.message_id} with the same Message-ID`);
  await expect(dlg.getByTestId("dup-summary")).toContainText(`${report.content} with the same sender, date and text`);
  await expect(dlg.getByTestId("dup-summary")).toContainText(`${report.identical} identical copies`);
  await dlg.getByRole("button", { name: "Preview cleanup" }).click();
  const n = report.message_id + report.content;
  await expect(dlg.getByTestId("dup-preview")).toContainText(`Would move ${n} duplicate`);
  await shot(page, "w08-duplicates");
  await dlg.getByRole("button", { name: "Move duplicates to trash" }).click();
  const notice = page.locator(".notice", { hasText: "duplicate" });
  await expect(notice).toContainText(`Moved ${n} duplicate`);
  await dlg.getByRole("button", { name: "Close dialog" }).click();
  await page.locator(".sidebar [data-view=trash]").click();
  await expect(listStatus(page)).toHaveText(`${n} message${n === 1 ? "" : "s"}`);
  await notice.getByRole("button", { name: "Undo" }).click();
  await expect(listStatus(page)).toHaveText("0 messages");
});

test("9. archive and purge by criteria: preview, trash, undo, and the trash keeps mail for its retention time", async ({ page, lalia }) => {
  const q = "before:2008-01-01";
  const n = await count(lalia, q);
  expect(n).toBeGreaterThan(5);
  await openApp(page, lalia);
  await page.locator(".sidebar [data-view=all]").click();
  await search(page, q);
  await expect(listStatus(page)).toHaveText(`${n} messages`);
  await page.locator("#search").blur();
  await page.keyboard.press("b");
  const bulk = page.getByTestId("bulk-dialog");
  await expect(bulk.getByLabel("Bulk query")).toHaveValue(q);
  await bulk.getByLabel("Action").selectOption("trash");
  await bulk.getByRole("button", { name: "Preview" }).click();
  await expect(bulk.getByTestId("bulk-outcome")).toContainText(`${n} messages match; would change ${n}`);
  await bulk.getByRole("button", { name: "Do it" }).click();
  await expect(bulk.getByTestId("bulk-outcome")).toContainText("Done");
  await shot(page, "w09-bulk-done");
  await bulk.getByRole("button", { name: "Close", exact: true }).click();
  await expect(listStatus(page)).toHaveText("0 messages");
  await page.getByRole("button", { name: "Clear search" }).click();
  await page.locator(".sidebar [data-view=trash]").click();
  await expect(listStatus(page)).toHaveText(`${n} messages`);

  // Emptying the trash removes only mail older than the retention time.
  await menu(page, "Settings…");
  const settings = page.getByTestId("settings-dialog");
  await settings.getByRole("button", { name: "Check the trash" }).click();
  await expect(settings.getByTestId("trash-status")).toContainText(`0 messages (0 B) are due to be removed; ${n} are not yet due`);
  await settings.getByRole("button", { name: "Cancel" }).click();

  // Undo from the log of recent actions.
  await menu(page, "Bulk actions…");
  await bulk.locator("details.log summary").click();
  await bulk.locator("details.log").getByRole("button", { name: "Undo" }).first().click();
  await expect(page.getByText(`Undone: ${n} messages back as they were`)).toBeVisible();
  await bulk.getByRole("button", { name: "Close", exact: true }).click();
  await expect(listStatus(page)).toHaveText("0 messages");
  expect(await count(lalia, q)).toBe(n);
  await expect(rows(page)).toHaveCount(0);
});
