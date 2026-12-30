// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Workflows 10-15: views, attachments, layout and display modes.

import type { Page } from "@playwright/test";

import { count, expect, listStatus, openApp, rows, search, shot, sidebarBox, test, total } from "./fixtures";

const ids = (page: Page, sel: string, attr: string) => page.locator(sel).evaluateAll((els, a) => els.map((e) => Number(e.getAttribute(a))), attr);

test("10. views: built visually or saved from a search, and switched between", async ({ page, lalia }) => {
  const rust = await count(lalia, "list:rust-users.lists.example.org");
  await openApp(page, lalia);
  await page.getByRole("button", { name: "New view" }).click();
  const vb = page.getByTestId("view-builder");
  await vb.getByLabel("View name").fill("Rust list");
  await vb.getByRole("button", { name: "+ Add condition" }).click();
  await vb.getByLabel("Field").selectOption("list");
  await vb.getByLabel("Value").fill("rust-users.lists.example.org");
  await vb.getByLabel("Value").blur();
  await expect(vb.getByLabel("Query text")).toHaveValue("list:rust-users.lists.example.org");
  // A second condition: not from one sender.
  await vb.getByRole("button", { name: "+ Add condition" }).click();
  await vb.getByLabel("Condition sense").nth(1).selectOption("not");
  await vb.getByLabel("Field").nth(1).selectOption("is");
  await vb.getByLabel("Value").nth(1).fill("flagged");
  await vb.getByLabel("Value").nth(1).blur();
  await expect(vb.getByLabel("Query text")).toHaveValue("list:rust-users.lists.example.org -is:flagged");
  const expected = await count(lalia, "list:rust-users.lists.example.org -is:flagged");
  await expect(vb.getByTestId("view-count")).toHaveText(`${expected} messages`);
  await shot(page, "w10-view-builder");
  await vb.getByRole("button", { name: "Save view" }).click();
  await expect(page.locator(".scope-title h2")).toHaveText("Rust list");
  await expect(listStatus(page)).toHaveText(`${expected} messages`);
  expect(expected).toBeLessThanOrEqual(rust);

  // A search saved as a view.
  await page.locator(".sidebar [data-view=all]").click();
  await search(page, "has:attachment larger:20K");
  const big = await count(lalia, "has:attachment larger:20K");
  await expect(listStatus(page)).toHaveText(`${big} messages`);
  await page.getByRole("button", { name: "Save as view" }).click();
  await expect(vb.getByLabel("Query text")).toHaveValue("has:attachment larger:20K");
  await vb.getByLabel("View name").fill("Big attachments");
  await vb.getByRole("button", { name: "Save view" }).click();
  await expect(page.locator(".scope-title h2")).toHaveText("Big attachments");
  await expect(listStatus(page)).toHaveText(`${big} messages`);

  // Switching.
  await page.locator(".sidebar button", { hasText: "Rust list" }).first().click();
  await expect(listStatus(page)).toHaveText(`${expected} messages`);
  await page.locator(".sidebar button", { hasText: "Big attachments" }).first().click();
  await expect(listStatus(page)).toHaveText(`${big} messages`);
});

test("11. all mail by year, biggest attachments first within each year", async ({ page, lalia }) => {
  await openApp(page, lalia);
  await page.getByRole("button", { name: "New view" }).click();
  const vb = page.getByTestId("view-builder");
  await vb.getByLabel("View name").fill("Years by attachment size");
  await vb.getByLabel("Group by").selectOption("year");
  await vb.getByLabel("Sort").selectOption("attachment-size-desc");
  await vb.getByRole("button", { name: "Save view" }).click();
  await expect(page.locator("[data-testid=message-list] .group-head").first()).toContainText("2026");
  // The rows shown are the core's order for that query.
  const want = (await lalia.api({ cmd: "search", args: { query: "group:year sort:attachment-size-desc", target: "messages", limit: 8 } })).messages.map((m: { id: number }) => m.id);
  await expect.poll(async () => (await ids(page, "[data-testid=message-list] .msg", "data-id")).slice(0, 8)).toEqual(want);
  await shot(page, "w11-year-attachment-size");

  // The same for attachments themselves, as a grid.
  await page.getByRole("button", { name: "New view" }).click();
  await vb.getByLabel("View name").fill("Attachments by year");
  await vb.getByLabel("Show").selectOption("attachments");
  await vb.getByLabel("Group by").selectOption("year");
  await vb.getByLabel("Sort").selectOption("size-desc");
  await vb.getByLabel("Display").selectOption("grid");
  await vb.getByRole("button", { name: "Save view" }).click();
  const grid = page.getByTestId("attachment-grid");
  await expect(grid.locator(".group-head").first()).toBeVisible();
  const wantA = (await lalia.api({ cmd: "search", args: { query: "group:year sort:size-desc", target: "attachments", limit: 3 } })).attachments.map((a: { id: number }) => a.id);
  await expect.poll(async () => (await ids(page, "[data-testid=attachment-grid] .tile[data-attachment]", "data-attachment")).slice(0, 3)).toEqual(wantA);
});

test("12. the attachment browser: thumbnails, sorting, and a viewer for pictures, PDFs and text", async ({ page, lalia }) => {
  await openApp(page, lalia);
  await page.locator(".sidebar [data-view=attachments]").click();
  const grid = page.getByTestId("attachment-grid");
  await expect(grid.locator(".group-head").first()).toBeVisible();
  // Pictures get thumbnails.
  await search(page, "attachment:type:image/png");
  const img = grid.locator(".tile img").first();
  await expect(img).toBeVisible();
  await expect.poll(() => img.evaluate((e: HTMLImageElement) => e.complete && e.naturalWidth)).toBeGreaterThan(0);
  await shot(page, "w12-grid");
  await grid.locator(".tile .thumb").first().click();
  const viewer = page.getByTestId("viewer");
  const big = viewer.locator(".viewer-body img");
  await expect.poll(() => big.evaluate((e: HTMLImageElement) => e.complete && e.naturalWidth)).toBeGreaterThan(0);
  await page.keyboard.press("ArrowRight");
  await expect(viewer.getByText(/^2 of \d+/)).toBeVisible();
  await viewer.getByRole("button", { name: "Close dialog" }).click();

  // PDFs are drawn page by page.
  await search(page, "attachment:type:application/pdf");
  await grid.locator(".tile .thumb").first().click();
  await expect(viewer.locator("canvas.pdf-page").first()).toBeVisible({ timeout: 20_000 });
  await shot(page, "w12-pdf");
  await viewer.getByRole("button", { name: "Close dialog" }).click();

  // Text is shown as text.
  await search(page, "attachment:type:text/plain");
  await grid.locator(".tile .thumb").first().click();
  await expect(viewer.locator(".text-view")).not.toBeEmpty();
  await viewer.getByRole("button", { name: "Close dialog" }).click();

  // Sorted by size, not by the mail they came in.
  await search(page, "sort:size-desc");
  const want = (await lalia.api({ cmd: "search", args: { query: "group:type sort:size-desc", target: "attachments", limit: 2 } })).attachments.map((a: { id: number }) => a.id);
  await expect.poll(async () => (await ids(page, "[data-testid=attachment-grid] .tile[data-attachment]", "data-attachment")).slice(0, 2)).toEqual(want);
});

test("13. organize mail by its attachments: all mail with PDFs into a box", async ({ page, lalia }) => {
  await lalia.api({ cmd: "save_box", args: { name: "Documents", stay_until_read: true, notify: true } });
  const n = await count(lalia, "attachment:type:application/pdf");
  await openApp(page, lalia);
  await page.locator(".sidebar [data-view=attachments]").click();
  await search(page, "attachment:type:application/pdf");
  await page.getByRole("button", { name: "Act on the mail with these attachments…" }).click();
  const bulk = page.getByTestId("bulk-dialog");
  await bulk.getByLabel("Action").selectOption("move_to_box");
  await bulk.getByLabel("Box").selectOption({ label: "Documents" });
  await bulk.getByRole("button", { name: "Preview" }).click();
  await expect(bulk.getByTestId("bulk-outcome")).toContainText(`${n} messages match`);
  await bulk.getByRole("button", { name: "Do it" }).click();
  await expect(bulk.getByTestId("bulk-outcome")).toContainText(`changed ${n}`);
  await bulk.getByRole("button", { name: "Close", exact: true }).click();
  await expect(total(sidebarBox(page, "Documents"))).toHaveText(String(n));
});

test("14. flexible display: table columns and the header fields in the reader", async ({ page, lalia }) => {
  await openApp(page, lalia);
  await page.getByRole("button", { name: "Layout…" }).click();
  const le = page.getByTestId("layout-editor");
  await le.getByLabel("Display mode").selectOption("table");
  const cols = le.getByRole("group", { name: "Table columns" });
  const fields = le.getByRole("group", { name: "Header fields in the reader" });
  await cols.getByRole("checkbox", { name: "Location" }).uncheck();
  await cols.getByRole("checkbox", { name: "Mailing list" }).check();
  await le.getByRole("button", { name: "Move Size left" }).click();
  await fields.getByRole("checkbox", { name: "Message-ID" }).check();
  await fields.getByRole("checkbox", { name: "All header fields" }).check();
  await fields.getByRole("checkbox", { name: "To", exact: true }).uncheck();
  await le.getByRole("button", { name: "Save layout" }).click();

  const head = page.locator(".table-head [role=columnheader]");
  await expect(head).toHaveText(["", "From", "Subject", "Size", "Date", "Mailing list"]);
  await rows(page).first().click();
  const reader = page.getByTestId("reader");
  await expect(reader.locator("dt", { hasText: "Message-ID" })).toBeVisible();
  await expect(reader.locator("dt", { hasText: /^To$/ })).toHaveCount(0);
  await reader.getByText(/All header fields/).click();
  await expect(reader.locator(".all-headers th").first()).toBeVisible();
  await shot(page, "w14-table-layout");

  // The layout belongs to the view and is kept.
  await page.reload();
  await expect(head).toHaveText(["", "From", "Subject", "Size", "Date", "Mailing list"]);
});

test("15. switching display modes with the toolbar and keys 1-4", async ({ page, lalia }) => {
  await openApp(page, lalia);
  const list = page.getByTestId("message-list");
  await page.getByRole("radio", { name: "Table" }).click();
  await expect(list).toHaveClass(/list-table/);
  await page.locator(".scope-title h2").click();
  await page.keyboard.press("3");
  await expect(list).toHaveClass(/list-conversation/);
  await expect(list.locator(".group-head").first()).toBeVisible();
  await shot(page, "w15-conversations");
  await page.keyboard.press("4");
  await expect(page.getByTestId("attachment-grid")).toBeVisible();
  await page.keyboard.press("1");
  await expect(list).toHaveClass(/list-list/);
  await expect(page.getByRole("radio", { name: "List" })).toHaveAttribute("aria-checked", "true");
});

test("10. a late answer about the query takes no conditions away", async ({ page, lalia }) => {
  // The first question, about the empty query, is answered when two
  // conditions are there.
  let answer = () => {};
  const held = new Promise<void>((r) => (answer = r));
  let first = true;
  await page.route("**/api", async (route) => {
    if (first && route.request().postDataJSON()?.cmd === "parse_query") {
      first = false;
      const reply = await route.fetch();
      await held;
      await route.fulfill({ response: reply });
    } else await route.continue();
  });
  await openApp(page, lalia);
  await page.getByRole("button", { name: "New view" }).click();
  const vb = page.getByTestId("view-builder");
  await expect.poll(() => first).toBe(false);
  await vb.getByRole("button", { name: "+ Add condition" }).click();
  await vb.getByLabel("Value").fill("anna");
  await vb.getByLabel("Value").blur();
  await expect(vb.getByLabel("Query text")).toHaveValue("from:anna");
  await vb.getByRole("button", { name: "+ Add condition" }).click();
  await expect(vb.getByLabel("Condition sense")).toHaveCount(2);
  const late = page.waitForResponse((r) => r.request().postDataJSON()?.args?.text === "");
  answer();
  await (await late).finished();
  // The number shown is that of the query there is now.
  const n = await count(lalia, "from:anna");
  await expect(vb.getByTestId("view-count")).toHaveText(`${n} message${n === 1 ? "" : "s"}`);
  await expect(vb.getByLabel("Condition sense")).toHaveCount(2);
  await expect(vb.getByLabel("Query text")).toHaveValue("from:anna");
});

test("the order of mail: the menu over the list, the headings of the table, and what is typed", async ({ page, lalia }) => {
  const list = page.getByTestId("message-list");
  const by = list.getByLabel("Sort by");
  const all = { location: "anywhere", accounts: [], people: [], tags: [] };
  const order = async (query: string, target = "messages") => {
    const r = await lalia.api({ cmd: "search", args: { query, target, limit: 6, scope: all } });
    return (target === "messages" ? r.messages : r.attachments).map((m: { id: number }) => m.id);
  };
  const shown = async () => (await ids(page, "[data-testid=message-list] .msg", "data-id")).slice(0, 6);
  const has = async (query: string) => {
    const want = await order(query);
    await expect.poll(shown).toEqual(want);
  };
  await openApp(page, lalia);
  await page.locator(".sidebar [data-view=all]").click();
  await expect(by).toHaveValue("date-desc");
  await has("sort:date-desc");
  await by.selectOption("Oldest first");
  await has("sort:date");
  await by.selectOption("Sender, A–Z");
  await has("sort:from");
  const names = (await rows(page).locator(".from").allTextContents()).slice(0, 8).map((n) => n.toLowerCase());
  expect(names).toEqual([...names].sort());
  await shot(page, "sort-list");

  // Each view keeps its own, also after a new start.
  await page.locator(".sidebar [data-view=inbox]").click();
  await expect(by).toHaveValue("date-desc");
  await page.reload();
  await page.locator(".sidebar [data-view=all]").click();
  await expect(by).toHaveValue("from");
  await has("sort:from");

  // The headings of the table: one way, the other way, another column.
  await page.getByRole("radio", { name: "Table" }).click();
  const head = (name: string) => list.getByRole("columnheader", { name });
  await expect(head("From")).toHaveAttribute("aria-sort", "ascending");
  await head("Size").getByRole("button").click();
  await expect(head("Size")).toHaveAttribute("aria-sort", "descending");
  await expect(head("From")).toHaveAttribute("aria-sort", "none");
  await has("sort:size-desc");
  await head("Size").getByRole("button").click();
  await expect(head("Size")).toHaveAttribute("aria-sort", "ascending");
  await has("sort:size");
  await expect(by).toHaveValue("size");
  await head("Subject").getByRole("button").click();
  await has("sort:subject");
  await shot(page, "sort-table");

  // What is typed counts for more, until another is chosen.
  await search(page, "has:attachment sort:date");
  await expect(by).toHaveValue("date");
  await has("has:attachment sort:date");
  await by.selectOption("Largest attachment first");
  await expect(page.locator("#search")).toHaveValue("has:attachment");
  await has("has:attachment sort:attachment-size-desc");
  await search(page, "");

  // The grid has the orders of attachments; conversations have their own.
  await page.getByRole("radio", { name: "Attachment grid" }).click();
  const grid = page.getByTestId("attachment-grid");
  await grid.getByLabel("Sort by").selectOption("File name, A–Z");
  const files = await order("sort:name", "attachments");
  await expect.poll(async () => (await ids(page, ".tile[data-attachment]", "data-attachment")).slice(0, 6)).toEqual(files);
  await page.getByRole("radio", { name: "Conversations" }).click();
  await expect(rows(page).first()).toBeVisible();
  await expect(by).toHaveCount(0);
  // The list and the grid each keep their own.
  await page.getByRole("radio", { name: "List" }).click();
  await expect(by).toHaveValue("attachment-size-desc");
  await has("sort:attachment-size-desc");
  await page.getByRole("radio", { name: "Attachment grid" }).click();
  await expect(grid.getByLabel("Sort by")).toHaveValue("name");
});
