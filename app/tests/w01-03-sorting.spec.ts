// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Workflows 1-3: filters from any mail, adding to a box that is there, and
// boxes that keep their mail in the Inbox until it is read.

import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import type { Locator } from "@playwright/test";

import { count, expect, listStatus, openApp, rows, search, shot, sidebarBox, test, total, writeMbox } from "./fixtures";

async function uncheckAll(scope: Locator) {
  const checked = scope.getByRole("checkbox", { checked: true });
  await expect(scope.getByRole("checkbox").first()).toBeVisible();
  while ((await checked.count()) > 0) await checked.first().uncheck();
}

const RUST = "rust-users.lists.example.org";
const BIRDS = "birdwatch.groups.example.net";

test("1. filter new mail: a filter from one mail puts matching mail, old and new, in a new box", async ({ page, lalia }) => {
  const matching = await count(lalia, `list:${RUST}`);
  expect(matching).toBeGreaterThan(5);
  await openApp(page, lalia);
  await search(page, `list:${RUST}`);
  await rows(page).first().click();
  await page.getByRole("button", { name: "Filter from this mail…" }).click();

  const dlg = page.getByTestId("filter-dialog");
  await uncheckAll(dlg.getByRole("group", { name: "Match mail" }));
  await dlg.getByRole("checkbox", { name: /From this mailing list/ }).check();
  await expect(dlg.getByLabel("Filter query")).toHaveValue(`list:${RUST}`);
  // It must do something: put the mail in a box, or tag it.
  const save = dlg.getByRole("button", { name: "Save filter" });
  await expect(dlg.getByTestId("rule-preview")).toHaveText(`Matches ${matching} messages now. Choose a box, a tag, or both.`);
  await expect(save).toBeDisabled();
  await dlg.getByLabel("Put in box").selectOption({ label: "A new box…" });
  await dlg.getByLabel("New box name").fill("Rust");
  // The count is there before the box is: replies to the list go along.
  const effect = dlg.getByTestId("rule-preview");
  await expect(effect).toContainText(/\d+ messages into Rust\.$/);
  const before = Number(/(\d+) messages into Rust/.exec((await effect.textContent())!)![1]);
  expect(before).toBeGreaterThanOrEqual(matching);
  expect((await lalia.api({ cmd: "list_boxes" })).map((b: { name: string }) => b.name)).toEqual(["Junk"]);
  await shot(page, "w01-filter-dialog");
  await save.click();
  await expect(page.getByText(`Filter saved: ${before} messages into Rust`)).toBeVisible();

  await expect(total(sidebarBox(page, "Rust"))).toHaveText(String(before));
  await page.getByRole("button", { name: "Clear search" }).click();
  await sidebarBox(page, "Rust").click();
  await expect(page.locator(".scope-title h2")).toHaveText("Rust");
  await expect(listStatus(page)).toHaveText(`${before} messages`);

  // New mail from the list is sorted by the filter as it arrives.
  const dir = mkdtempSync(join(tmpdir(), "lalia-w1-"));
  const mbox = writeMbox(dir, "new.mbox", [
    `From: New Person <new@example.org>\nTo: rust-users@lists.example.org\nList-Id: Rust users <${RUST}>\nSubject: A brand new question\nMessage-ID: <new-w1@example.org>\nDate: Sat, 05 Dec 2026 09:00:00 +0000\n\nHello list.\n`,
  ]);
  await lalia.api({ cmd: "import", args: { path: mbox } });
  await page.reload();
  await expect(total(sidebarBox(page, "Rust"))).toHaveText(String(before + 1));
  await sidebarBox(page, "Rust").click();
  await expect(listStatus(page)).toHaveText(`${before + 1} messages`);
  await expect(rows(page).first()).toContainText("A brand new question");
  expect(await count(lalia, `in:inbox list:${RUST}`)).toBe(0);
  await shot(page, "w01-box");
});

test("2. add a feature of a mail to a box that is there", async ({ page, lalia }) => {
  const box = await lalia.api({ cmd: "save_box", args: { name: "Hobbies", stay_until_read: false, notify: true } });
  const rule = await lalia.api({ cmd: "save_rule", args: { query: "list:kor-nytt.example.com", box_id: box.id, tags: [], enabled: true } });
  await lalia.api({ cmd: "run_rules", args: { rule: rule.id } });
  const start = await count(lalia, "box:Hobbies");
  expect(start).toBeGreaterThan(0);

  await openApp(page, lalia);
  await expect(total(sidebarBox(page, "Hobbies"))).toHaveText(String(start));
  await search(page, `list:${BIRDS}`);
  await rows(page).first().click();
  await page.getByRole("button", { name: "Filter from this mail…" }).click();
  const dlg = page.getByTestId("filter-dialog");
  await uncheckAll(dlg.getByRole("group", { name: "Match mail" }));
  await dlg.getByRole("checkbox", { name: /From this mailing list/ }).check();
  await dlg.getByLabel("Put in box").selectOption({ label: "Hobbies" });
  const effect = dlg.getByTestId("rule-preview");
  await expect(effect).toContainText(/\d+ messages into Hobbies/);
  const birds = Number(/(\d+) messages into Hobbies/.exec((await effect.textContent())!)![1]);
  await shot(page, "w02-existing-box");
  await dlg.getByRole("button", { name: "Save filter" }).click();
  await expect(page.getByText(`Filter saved: ${birds} messages into Hobbies`)).toBeVisible();
  await expect(total(sidebarBox(page, "Hobbies"))).toHaveText(String(start + birds));

  // The box now shows both filters, and can make another.
  await page.getByRole("button", { name: "Edit box Hobbies" }).click();
  const edit = page.getByTestId("box-dialog");
  await expect(edit.locator("[data-filter]")).toHaveCount(2);
  await edit.getByRole("button", { name: "New filter…" }).click();
  await expect(dlg.getByLabel("Put in box")).toHaveValue(box.id);
  await dlg.getByLabel("Filter query").fill("subject:choir");
  await dlg.getByLabel("Also sort the mail I already have").uncheck();
  await dlg.getByRole("button", { name: "Save filter" }).click();
  await expect(dlg).toHaveCount(0);
  await expect(edit.locator("[data-filter]")).toHaveCount(3);
  await shot(page, "w02-box-dialog");
});

test("3. a box keeps its mail in the Inbox until it is read, or not at all", async ({ page, lalia }) => {
  const box = await lalia.api({ cmd: "save_box", args: { name: "Birds", stay_until_read: true, notify: true } });
  await lalia.api({ cmd: "save_rule", args: { query: `list:${BIRDS}`, box_id: box.id, tags: [], enabled: true } });
  await lalia.api({ cmd: "run_rules", args: {} });
  await lalia.api({ cmd: "bulk", args: { action: { action: "mark_unread" }, query: "box:Birds" } });
  const all = await count(lalia, "box:Birds");
  const n = await count(lalia, `in:inbox list:${BIRDS}`);
  expect(n).toBeGreaterThan(2);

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
  await expect(listStatus(page)).toHaveText(`${n - 1} messages`);
  await shot(page, "w03-inbox-until-read");

  // Turned off: none of the box's mail is in the Inbox.
  const stay = page.getByTestId("box-dialog").getByLabel("Stay in the Inbox until read");
  await page.getByRole("button", { name: "Edit box Birds" }).click();
  await expect(stay).toBeChecked();
  await stay.uncheck();
  await page.getByTestId("box-dialog").getByRole("button", { name: "Save" }).click();
  await expect(listStatus(page)).toHaveText("0 messages");

  // The box itself always has all of it.
  await page.getByRole("button", { name: "Clear search" }).click();
  await sidebarBox(page, "Birds").click();
  await expect(listStatus(page)).toHaveText(`${all} messages`);

  // One message is moved back to the Inbox by hand, and filters leave it there.
  await rows(page).nth(1).click();
  const id = Number(await page.locator("[data-testid=message-list] .msg.current").getAttribute("data-id"));
  const place = page.getByTestId("message-box");
  await expect(place).toContainText("Birds");
  await place.getByRole("button", { name: "Back to Inbox" }).click();
  await expect(listStatus(page)).toHaveText(`${all - 1} messages`);
  await expect(place.getByRole("button", { name: "Back to Inbox" })).toHaveCount(0);
  await lalia.api({ cmd: "run_rules", args: {} });
  expect(await count(lalia, `id:${id} in:inbox`)).toBe(1);
  // And into a box by hand again, from the reader.
  await place.getByLabel("Move to box").selectOption({ label: "Birds" });
  await expect(listStatus(page)).toHaveText(`${all} messages`);
  await expect(place.locator(".chip")).toHaveAttribute("title", "Put here by you");
});
