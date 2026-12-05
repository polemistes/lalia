// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Workflows 1-3: filters from any mail, adding to categories, the inbox policy.

import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import type { Locator } from "@playwright/test";

import { count, expect, listStatus, openApp, rows, search, shot, sidebarCategory, test, writeMbox } from "./fixtures";

async function uncheckAll(scope: Locator) {
  const checked = scope.getByRole("checkbox", { checked: true });
  await expect(scope.getByRole("checkbox").first()).toBeVisible();
  while ((await checked.count()) > 0) await checked.first().uncheck();
}

const RUST = "rust-users.lists.example.org";
const BIRDS = "birdwatch.groups.example.net";

test("1. filter new mail: a rule from one mail puts matching mail, old and new, in a new category", async ({ page, lalia }) => {
  const before = await count(lalia, `list:${RUST}`);
  expect(before).toBeGreaterThan(5);
  await openApp(page, lalia);
  await search(page, `list:${RUST}`);
  await rows(page).first().click();
  await page.getByRole("button", { name: "Filter mail like this…" }).click();

  const dlg = page.getByTestId("filter-dialog");
  await uncheckAll(dlg.getByRole("group", { name: "Match mail" }));
  await dlg.getByRole("checkbox", { name: /From this mailing list/ }).check();
  await expect(dlg.getByLabel("Rule query")).toHaveValue(new RegExp(`list:${RUST.replace(/\./g, "\\.")}`));
  await expect(dlg.getByTestId("rule-preview")).toHaveText(`Matches ${before} messages now.`);
  await dlg.getByRole("radio", { name: "A new category" }).check();
  await dlg.getByLabel("New category name").fill("Rust");
  await shot(page, "w01-filter-dialog");
  await dlg.getByRole("button", { name: "Save rule" }).click();
  await expect(page.getByText(`Rule saved in Rust; ${before} messages added`)).toBeVisible();

  await expect(sidebarCategory(page, "Rust").locator(".count").last()).toHaveText(String(before));
  await page.getByRole("button", { name: "Clear search" }).click();
  await sidebarCategory(page, "Rust").click();
  await expect(listStatus(page)).toHaveText(`${before} messages`);

  // New mail from the list is sorted by the rule as it arrives.
  const dir = mkdtempSync(join(tmpdir(), "lalia-w1-"));
  const mbox = writeMbox(dir, "new.mbox", [
    `From: New Person <new@example.org>\nTo: rust-users@lists.example.org\nList-Id: Rust users <${RUST}>\nSubject: A brand new question\nMessage-ID: <new-w1@example.org>\nDate: Sat, 05 Dec 2026 09:00:00 +0000\n\nHello list.\n`,
  ]);
  await lalia.api({ cmd: "import", args: { path: mbox } });
  await page.reload();
  await expect(sidebarCategory(page, "Rust").locator(".count").last()).toHaveText(String(before + 1));
  await sidebarCategory(page, "Rust").click();
  await expect(listStatus(page)).toHaveText(`${before + 1} messages`);
  await expect(rows(page).first()).toContainText("A brand new question");
  await shot(page, "w01-category");
});

test("2. add a feature of a mail to an existing category", async ({ page, lalia }) => {
  const cat = await lalia.api({ cmd: "save_category", args: { name: "Hobbies", inbox_policy: "until_read" } });
  await lalia.api({ cmd: "save_rule", args: { category_id: cat.id, query: "list:kor-nytt.example.com", enabled: true } });
  await lalia.api({ cmd: "run_rules", args: { category: cat.id } });
  const start = await count(lalia, "category:Hobbies");
  const birds = await count(lalia, `list:${BIRDS}`);

  await openApp(page, lalia);
  await expect(sidebarCategory(page, "Hobbies").locator(".count").last()).toHaveText(String(start));
  await search(page, `list:${BIRDS}`);
  await rows(page).first().click();
  await page.getByRole("button", { name: "Filter mail like this…" }).click();
  const dlg = page.getByTestId("filter-dialog");
  await uncheckAll(dlg.getByRole("group", { name: "Match mail" }));
  await dlg.getByRole("checkbox", { name: /From this mailing list/ }).check();
  await dlg.getByRole("radio", { name: "Existing categories" }).check();
  await dlg.getByRole("checkbox", { name: "Hobbies" }).check();
  await expect(dlg.getByText(`would add ${birds} messages`)).toBeVisible();
  await shot(page, "w02-existing-category");
  await dlg.getByRole("button", { name: "Save rule" }).click();
  await expect(page.getByText(`Rule saved in Hobbies; ${birds} messages added`)).toBeVisible();
  await expect(sidebarCategory(page, "Hobbies").locator(".count").last()).toHaveText(String(start + birds));

  // The category now has both rules.
  await page.getByRole("button", { name: "Edit category Hobbies" }).click();
  await expect(page.getByTestId("category-dialog").getByLabel("Rule query")).toHaveCount(2);
});

test("3. the inbox shows a category's mail until read, then only in the category", async ({ page, lalia }) => {
  const cat = await lalia.api({ cmd: "save_category", args: { name: "Birds", inbox_policy: "until_read" } });
  await lalia.api({ cmd: "save_rule", args: { category_id: cat.id, query: `list:${BIRDS}`, enabled: true } });
  await lalia.api({ cmd: "run_rules", args: { category: cat.id } });
  await lalia.api({ cmd: "bulk", args: { action: { action: "mark_unread" }, query: "category:Birds" } });
  const n = await count(lalia, "category:Birds");

  await openApp(page, lalia);
  await search(page, `list:${BIRDS}`);
  await expect(listStatus(page)).toHaveText(`${n} messages`);
  // Reading one takes it out of the inbox. The row stays, shown as read,
  // until the list is loaded again, so nothing moves under the pointer.
  await rows(page).first().click();
  await expect(page.getByTestId("reader")).toBeVisible();
  await expect(rows(page).first()).toHaveClass(/\bread\b/);
  await expect(listStatus(page)).toHaveText(`${n} messages`);
  await expect.poll(() => count(lalia, `in:inbox list:${BIRDS}`)).toBe(n - 1);
  await page.locator(".sidebar [data-view=all]").click();
  await page.locator(".sidebar [data-view=inbox]").click();
  await search(page, `list:${BIRDS}`);
  await expect(listStatus(page)).toHaveText(`${n - 1} messages`);
  await shot(page, "w03-inbox-until-read");

  // "Never": none of the category's mail in the inbox.
  await page.getByRole("button", { name: "Edit category Birds" }).click();
  const dlg = page.getByTestId("category-dialog");
  await dlg.getByRole("radio", { name: "Never show in the inbox" }).check();
  await dlg.getByRole("button", { name: "Save" }).click();
  await expect(listStatus(page)).toHaveText("0 messages");

  // "Always": all of it, read or not.
  await page.getByRole("button", { name: "Edit category Birds" }).click();
  await page.getByTestId("category-dialog").getByRole("radio", { name: "Always show in the inbox too" }).check();
  await page.getByTestId("category-dialog").getByRole("button", { name: "Save" }).click();
  await expect(listStatus(page)).toHaveText(`${n} messages`);

  // The category itself always has all of it.
  await page.getByRole("button", { name: "Clear search" }).click();
  await sidebarCategory(page, "Birds").click();
  await expect(listStatus(page)).toHaveText(`${n} messages`);
});
