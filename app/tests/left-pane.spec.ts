// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// M8: the left pane. Sections that fold, "Show only" (location, accounts,
// people, tags), the two address books, tags, and the list of filters.
// Every list is checked against the core's own count for the same scope.

import type { Locator, Page } from "@playwright/test";

import { count, expect, listStatus, menu, openApp, rows, search, shot, sidebarBox, sidebarLocation, sidebarTag, test, total, type Lalia } from "./fixtures";

test.use({ organized: true });

const messages = (n: number) => `${n} message${n === 1 ? "" : "s"}`;
const chips = (page: Page) => page.getByTestId("show-only").locator(".chip");
const person = (page: Page, address: string) => page.locator(`.people-list [data-person="${address}"]`);
const people = (page: Page) => page.getByTestId("people");
const view = (page: Page, name: string) => page.locator(`.sidebar [data-view=${name}]`);

async function section(page: Page, name: string): Promise<Locator> {
  return page.locator(`.sidebar [data-section=${name}]`);
}

async function accountIds(l: Lalia): Promise<Record<string, string>> {
  const all: { id: string; name: string }[] = await l.api({ cmd: "list_accounts" });
  return Object.fromEntries(all.map((a) => [a.name, a.id]));
}

async function collected(l: Lalia, filter: object = {}, sort = "name", limit = 5): Promise<{ total: number; addresses: { address: string; name: string }[] }> {
  return l.api({ cmd: "list_addresses", args: { filter: { text: "", automatic: false, never_written: false, hidden: false, ...filter }, sort, limit } });
}

test("sections fold and stay folded; Mail shows unread counts", async ({ page, lalia }) => {
  await openApp(page, lalia);
  const sections = page.locator(".sidebar > section");
  expect(await sections.evaluateAll((all) => all.map((s) => s.getAttribute("aria-label")))).toEqual(["Mail", "Boxes", "Tags", "Views", "Location", "Accounts", "Address book"]);
  expect(await page.locator(".sidebar [data-section=mail] li button").evaluateAll((all) => all.map((b) => b.querySelector(".grow")!.textContent))).toEqual([
    "Inbox",
    "Unread",
    "Sent",
    "Drafts",
    "All mail",
    "Attachments",
    "Trash",
  ]);
  await expect(view(page, "inbox").locator(".count.unread")).toHaveText(String(await count(lalia, "in:inbox is:unread")));
  const unread = await count(lalia, "is:unread -is:mine -box:junk");
  await expect(view(page, "unread").locator(".count.unread")).toHaveText(String(unread));
  await view(page, "unread").click();
  await expect(listStatus(page)).toHaveText(messages(unread));

  const boxes = await section(page, "boxes");
  await expect(sidebarBox(page, "Lists")).toBeVisible();
  await boxes.getByRole("button", { name: "Boxes" }).click();
  await expect(sidebarBox(page, "Lists")).toHaveCount(0);
  await (await section(page, "location")).getByRole("button", { name: "Location" }).click();
  await page.reload();
  await expect(view(page, "inbox")).toBeVisible();
  await expect(sidebarBox(page, "Lists")).toHaveCount(0);
  await expect(boxes.getByRole("button", { name: "Boxes" })).toHaveAttribute("aria-expanded", "false");
  await expect(sidebarLocation(page, "both")).toHaveCount(0);
  await boxes.getByRole("button", { name: "Boxes" }).click();
  await expect(total(sidebarBox(page, "Lists"))).toHaveText(String(await count(lalia, "box:lists")));
});

test("Show only: location and accounts narrow every view, with a chip each", async ({ page, lalia }) => {
  const ids = await accountIds(lalia);
  await openApp(page, lalia);
  await expect(page.getByTestId("show-only")).toHaveCount(0);

  await sidebarLocation(page, "server_only").click();
  await expect(listStatus(page)).toHaveText(messages(await count(lalia, "in:inbox", { location: "server_only" })));
  await expect(chips(page)).toHaveText([/Only on the server/]);
  await sidebarLocation(page, "both").click();
  const both = await count(lalia, "in:inbox", { location: "both" });
  expect(both).toBeGreaterThan(0);
  await expect(listStatus(page)).toHaveText(messages(both));
  await view(page, "all").click();
  await expect(listStatus(page)).toHaveText(messages(await count(lalia, "", { location: "both" })));
  await page.getByRole("button", { name: "Stop showing only Both" }).click();
  await expect(page.getByTestId("show-only")).toHaveCount(0);
  await expect(sidebarLocation(page, "anywhere").getByRole("radio")).toBeChecked();

  // All accounts are ticked to begin with, "Imported" included.
  const ticks = page.locator(".sidebar [data-account] input");
  await expect(ticks).toHaveCount(4);
  for (const t of await ticks.all()) await expect(t).toBeChecked();
  await page.getByLabel("Imported").uncheck();
  await page.locator(".sidebar [data-account=Home]").click();
  const two = [ids.Work, ids.Old];
  await expect(listStatus(page)).toHaveText(messages(await count(lalia, "", { accounts: two })));
  await expect(chips(page)).toHaveText([/Old, Work/]);
  await shot(page, "left-pane-accounts");
  // With a box and a search, at the same time.
  await sidebarBox(page, "Lists").click();
  await search(page, "is:read");
  await expect(listStatus(page)).toHaveText(messages(await count(lalia, "box:lists is:read", { accounts: two })));
  // The choice of accounts is remembered.
  await page.reload();
  await expect(chips(page)).toHaveText([/Old, Work/]);
  await expect(page.getByLabel("Imported")).not.toBeChecked();
  // Only imported mail, then no account at all, then everything again.
  await page.locator(".sidebar [data-account=Work]").click();
  await page.locator(".sidebar [data-account=Old]").click();
  await expect(listStatus(page)).toHaveText("0 messages");
  await page.getByLabel("Imported").check();
  await expect(listStatus(page)).toHaveText(messages(await count(lalia, "in:inbox account:none")));
  await page.getByRole("button", { name: "Show all" }).click();
  await expect(listStatus(page)).toHaveText(messages(await count(lalia, "in:inbox")));
});

test("the address book: select one, several, a range, across both books, and show their messages", async ({ page, lalia }) => {
  // Three frequent people, one of them in the personal book with two addresses.
  const list = await lalia.api({ cmd: "list_addresses", args: { sort: "recent", limit: 200 } });
  const often = [...list.addresses].sort((a: { seen: number }, b: { seen: number }) => b.seen - a.seen).slice(0, 4) as { address: string; name: string }[];
  const [a, b, c, d] = often.map((x) => x.address);
  const contact = await lalia.api({ cmd: "save_contact", args: { display_name: "Two Addresses", notes: "", addresses: [{ address: a, label: "" }, { address: b, label: "" }], groups: [], extra: [] } });
  await openApp(page, lalia);
  await view(page, "all").click();
  const everything = messages(await count(lalia, ""));
  await expect(listStatus(page)).toHaveText(everything);
  const showMessages = people(page).getByRole("button", { name: "Show messages" });
  await expect(showMessages).toBeDisabled();

  // A click selects, and the list of messages stays as it is.
  await page.getByRole("button", { name: /^Two Addresses/ }).click();
  await expect(page.getByTestId("people-count")).toHaveText("1 selected");
  await expect(chips(page)).toHaveCount(0);
  await expect(listStatus(page)).toHaveText(everything);
  // A contact: mail from or to any of their addresses.
  await showMessages.click();
  const ofContact = await count(lalia, "", { people: [contact.id] });
  expect(ofContact).toBe(await count(lalia, `address:${a} OR address:${b}`));
  await expect(listStatus(page)).toHaveText(messages(ofContact));
  await expect(chips(page)).toHaveText([/Two Addresses/]);

  // Another, from the collected book, added with Ctrl: the choice spans both tabs.
  await people(page).getByRole("tab", { name: "Collected" }).click();
  await page.getByLabel("Find a person").fill(c);
  await person(page, c).getByRole("button").first().click({ modifiers: ["ControlOrMeta"] });
  await expect(page.getByTestId("people-count")).toHaveText("2 selected");
  await showMessages.click();
  await expect(chips(page)).toHaveCount(2);
  await expect(listStatus(page)).toHaveText(messages(await count(lalia, "", { people: [contact.id, c] })));
  // With its checkbox.
  await page.getByLabel("Find a person").fill(d);
  await person(page, d).getByRole("checkbox").check();
  await showMessages.click();
  await expect(chips(page)).toHaveCount(3);
  await expect(listStatus(page)).toHaveText(messages(await count(lalia, "", { people: [contact.id, c, d] })));
  await shot(page, "left-pane-people");
  // A plain click selects only that one.
  await person(page, d).getByRole("button").first().click();
  await showMessages.click();
  await expect(chips(page)).toHaveCount(1);
  await expect(listStatus(page)).toHaveText(messages(await count(lalia, "", { people: [d] })));

  // A range with Shift, further than one page reaches.
  await page.getByLabel("Find a person").fill("");
  await people(page).getByRole("button", { name: "Clear" }).click();
  await expect(showMessages).toBeDisabled();
  await expect(page.getByTestId("people-count")).toHaveText(/^\d{3} addresses$/);
  const names = page.locator(".people-list .person");
  await names.first().getByRole("button").first().click();
  const book = await lalia.api({ cmd: "list_addresses", args: { sort: "name", limit: 400 } });
  const far = book.addresses[130].address;
  await page.locator(".people-list").evaluate((e) => (e.scrollTop = 128 * 40));
  await person(page, far).getByRole("button").first().click({ modifiers: ["Shift"] });
  await expect(page.getByTestId("people-count")).toHaveText("131 selected");
  await showMessages.click();
  await expect(chips(page).last()).toContainText("and 120 more people");
  const range = book.addresses.slice(0, 131).map((x: { address: string }) => x.address);
  await expect(listStatus(page)).toHaveText(messages(await count(lalia, "", { people: range })));
  await page.getByRole("button", { name: "Show all" }).click();
  await expect(page.getByTestId("show-only")).toHaveCount(0);
});

test("the collected book: order, hide, show again, hide all a filter finds, add to Personal", async ({ page, lalia }) => {
  await openApp(page, lalia);
  await people(page).getByRole("tab", { name: "Collected" }).click();
  const all = await collected(lalia);
  const counted = page.getByTestId("people-count");
  await expect(counted).toHaveText(`${all.total} addresses`);
  const shown = page.locator(".people-list .person");
  await expect(shown.first()).toHaveAttribute("data-person", all.addresses[0].address);
  await page.getByLabel("Sort people").selectOption("recent");
  const recent = await collected(lalia, {}, "recent");
  await expect(shown.first()).toHaveAttribute("data-person", recent.addresses[0].address);

  // Hidden, found among the hidden, and shown again.
  const one = recent.addresses[0];
  await shown.first().hover();
  await shown.first().getByRole("button", { name: /^Hide / }).click();
  await expect(counted).toHaveText(`${all.total - 1} addresses`);
  await expect(person(page, one.address)).toHaveCount(0);
  await page.getByLabel("Show hidden").check();
  await expect(counted).toHaveText("1 address");
  await person(page, one.address).hover();
  await person(page, one.address).getByRole("button", { name: /^Show / }).click();
  await expect(page.locator(".people-list")).toContainText("No hidden addresses.");
  await page.getByLabel("Show hidden").uncheck();
  await expect(counted).toHaveText(`${all.total} addresses`);

  // Everything a filter finds, counted first.
  await page.getByRole("button", { name: "Filter addresses" }).click();
  const filter = page.getByRole("group", { name: "Address filter" });
  await filter.getByLabel("Domain").fill("example.com");
  await filter.getByLabel("Never written to").check();
  await filter.getByLabel("Fewer mails than").fill("3");
  const found = (await collected(lalia, { domain: "example.com", never_written: true, seen_fewer: 3 })).total;
  expect(found).toBeGreaterThan(1);
  await expect(counted).toHaveText(`${found} addresses`);
  // What is not a date is not taken for "any date".
  await filter.getByLabel("Not seen since").fill("long ago");
  await expect(page.getByRole("button", { name: "Hide all shown…" })).toHaveCount(0);
  await filter.getByLabel("Not seen since").fill("");
  await shot(page, "left-pane-address-filter");
  const asked: string[] = [];
  page.on("dialog", (d) => {
    asked.push(d.message());
    void (asked.length === 1 ? d.dismiss() : d.accept());
  });
  await page.getByRole("button", { name: "Hide all shown…" }).click();
  await expect.poll(() => asked.length).toBe(1);
  expect(asked[0]).toContain(`Hide ${found} addresses`);
  expect((await collected(lalia)).total).toBe(all.total);
  await page.getByRole("button", { name: "Hide all shown…" }).click();
  await expect(page.getByText(`Hid ${found} addresses`)).toBeVisible();
  await expect(page.locator(".people-list")).toContainText("Nobody found.");
  expect((await collected(lalia)).total).toBe(all.total - found);
  await page.getByLabel("Show hidden").check();
  await page.getByRole("button", { name: "Show all shown…" }).click();
  await expect(page.getByText(`Showing ${found} addresses`)).toBeVisible();
  expect((await collected(lalia)).total).toBe(all.total);

  // Into the personal book: the contact editor comes filled in.
  await page.getByLabel("Show hidden").uncheck();
  await page.getByRole("button", { name: "Filter addresses" }).click();
  await person(page, one.address).hover();
  await person(page, one.address).getByRole("button", { name: /to Personal$/ }).click();
  const editor = page.getByTestId("contact-editor");
  await expect(editor.getByLabel("Address", { exact: true })).toHaveValue(one.address);
  await expect(editor.getByLabel("Contact name")).toHaveValue(one.name);
  await editor.getByLabel("Contact name").fill("Added Person");
  await editor.getByRole("button", { name: "Save contact" }).click();
  await page.getByRole("button", { name: "Close dialog" }).click();
  await expect(person(page, one.address).getByRole("img", { name: "In Personal" })).toBeVisible();
  await people(page).getByRole("tab", { name: "Personal" }).click();
  await expect(person(page, one.address)).toContainText("Added Person");
});

test("tags: show only their mail, set them in the reader and for several messages, keywords become tags", async ({ page, lalia }) => {
  const tags: { id: string; name: string }[] = await lalia.api({ cmd: "list_tags" });
  const id = (name: string) => tags.find((t) => t.name === name)!.id;
  await openApp(page, lalia);
  await view(page, "all").click();
  await sidebarTag(page, "Travel").click();
  await expect(listStatus(page)).toHaveText(messages(await count(lalia, "tag:Travel")));
  await expect(chips(page)).toHaveText([/Travel/]);
  await sidebarTag(page, "Work").click({ modifiers: ["ControlOrMeta"] });
  await expect(chips(page)).toHaveCount(2);
  await expect(listStatus(page)).toHaveText(messages(await count(lalia, "", { tags: [id("Travel"), id("Work")] })));
  await page.getByRole("checkbox", { name: "Show only mail tagged Work" }).uncheck();
  await expect(chips(page)).toHaveCount(1);
  // In the list, tags are marks in their colours.
  await expect(rows(page).first().getByRole("img", { name: /^Tags: .*Travel/ })).toBeVisible();
  await page.getByRole("button", { name: "Show all" }).click();

  // In the reader: a tag on, a new one made on the spot, one off again.
  await search(page, "tag:none is:read");
  await rows(page).first().click();
  const reader = page.getByTestId("reader");
  const open = Number(await page.locator("[data-testid=message-list] .msg.current").getAttribute("data-id"));
  const has = async () => (await lalia.api({ cmd: "read_message", args: { id: open } })).tags.map((t: { name: string }) => t.name);
  await reader.getByRole("button", { name: "Tag", exact: true }).click();
  const menuOf = page.getByRole("menu", { name: "Tag", exact: true });
  await menuOf.getByRole("menuitemcheckbox", { name: "Travel" }).click();
  await expect(menuOf.getByRole("menuitemcheckbox", { name: "Travel" })).toHaveAttribute("aria-checked", "true");
  await menuOf.getByLabel("New tag").fill("Garden club");
  await menuOf.getByRole("button", { name: "Add" }).click();
  await expect(reader.getByTestId("message-tags").locator(".chip")).toHaveText([/Travel/, /Garden club/]);
  await shot(page, "tags-reader");
  expect(await has()).toEqual(["Travel", "Garden club"]);
  await page.keyboard.press("Escape");
  await reader.getByRole("button", { name: "Remove tag Travel" }).click();
  await expect(reader.getByTestId("message-tags").locator(".chip")).toHaveText([/Garden club/]);
  await expect(total(sidebarTag(page, "Garden club"))).toHaveText("1");

  // For several, from the toolbar; a tag some of them have shows as such.
  await search(page, "subject:meeting -tag:work");
  await rows(page).nth(0).click();
  await rows(page).nth(2).click({ modifiers: ["Shift"] });
  const bar = page.getByRole("button", { name: "Tag selected messages" });
  const many = page.getByRole("menu", { name: "Tag selected messages" });
  const picked = await page.locator("[data-testid=message-list] .msg.selected").evaluateAll((all) => all.map((e) => Number((e as HTMLElement).dataset.id)));
  expect(picked).toHaveLength(3);
  await lalia.api({ cmd: "tag_messages", args: { tag: id("Later"), message_ids: [picked[0]] } });
  await bar.click();
  await expect(many.getByRole("menuitemcheckbox", { name: "Later" })).toHaveAttribute("aria-checked", "mixed");
  await many.getByRole("menuitemcheckbox", { name: "Later" }).click();
  await expect(many.getByRole("menuitemcheckbox", { name: "Later" })).toHaveAttribute("aria-checked", "true");
  await expect.poll(() => count(lalia, `tag:Later (${picked.map((i) => `id:${i}`).join(" OR ")})`)).toBe(3);
  await page.keyboard.press("Escape");

  // A keyword another program set becomes a tag.
  const keywords = (await section(page, "tags")).locator("[data-section=keywords]");
  await keywords.getByRole("button", { name: /Keywords from other programs/ }).click();
  const first = keywords.locator("[data-keyword]").first();
  const word = (await first.getAttribute("data-keyword"))!;
  const n = await count(lalia, `keyword:"${word}"`);
  await first.getByRole("button", { name: `Make a tag of ${word}` }).click();
  await expect(keywords.locator(`[data-keyword="${word}"]`)).toHaveCount(0);
  const made = (await lalia.api({ cmd: "list_tags" })).find((t: { keyword: string }) => t.keyword.toLowerCase() === word.toLowerCase());
  await expect(total(sidebarTag(page, made.name))).toHaveText(String(n));

  // Renamed, then deleted, with the count first.
  await page.getByRole("button", { name: "Edit tag Garden club" }).click();
  const dlg = page.getByTestId("tag-dialog");
  await expect(dlg).toContainText("garden_club");
  await dlg.getByLabel("Tag name").fill("Allotment");
  await dlg.getByRole("button", { name: "Save" }).click();
  await expect(sidebarTag(page, "Allotment")).toBeVisible();
  await page.getByRole("button", { name: "Edit tag Allotment" }).click();
  let asked = "";
  page.once("dialog", (d) => ((asked = d.message()), void d.accept()));
  await dlg.getByRole("button", { name: "Delete tag" }).click();
  await expect(sidebarTag(page, "Allotment")).toHaveCount(0);
  expect(asked).toContain("taken off 1 message");
});

test("filters: one that fills a box and adds two tags, the list of all, their order", async ({ page, lalia }) => {
  await openApp(page, lalia);
  await menu(page, "Filters…");
  const all = page.getByTestId("filters-dialog");
  const order = () => all.locator("[data-filter]").evaluateAll((li) => li.map((e) => e.getAttribute("data-filter")));
  await expect(all.locator("[data-filter]")).toHaveCount(5);
  expect((await order())[0]).toBe("role:junk");

  // A box, a tag that is there and one that is not. The preview says what
  // each will do, before anything is made.
  await all.getByRole("button", { name: "New filter…" }).click();
  const dlg = page.getByTestId("filter-dialog");
  await dlg.getByLabel("Filter query").fill("subject:budget");
  await dlg.getByLabel("Put in box").selectOption({ label: "Receipts" });
  await dlg.getByLabel("Important").check();
  await dlg.getByLabel("New tag").fill("Money");
  await dlg.getByRole("button", { name: "Add", exact: true }).click();
  const n = await count(lalia, "subject:budget");
  const effect = dlg.getByTestId("rule-preview");
  await expect(effect).toContainText(`Matches ${n} messages now.`);
  await expect(effect).toContainText(new RegExp(`Important on \\d+ messages? \\(\\d+ cop(y|ies) on servers\\), Money on ${n} messages \\(\\d+ copies on servers\\)`));
  await shot(page, "filter-box-and-tags");
  expect((await lalia.api({ cmd: "list_tags" })).some((t: { name: string }) => t.name === "Money")).toBe(false);
  await dlg.getByRole("button", { name: "Save filter" }).click();
  await expect(dlg).toHaveCount(0);

  // Back in the list, with the new one last. The core agrees.
  await expect(all.locator("[data-filter]")).toHaveCount(6);
  await expect(all.locator('[data-filter="subject:budget"]')).toContainText("Receipts");
  await expect(all.locator('[data-filter="subject:budget"]')).toContainText("Money");
  expect(await count(lalia, "subject:budget tag:Money tag:Important")).toBe(n);
  expect(await count(lalia, "subject:budget box:receipts")).toBeGreaterThan(0);
  expect(await count(lalia, "subject:budget box:none")).toBe(0);

  // Reordered, but never above Junk.
  await all.getByRole("button", { name: "Move subject:budget up" }).click();
  await expect.poll(order).toEqual(["role:junk", "has:list", "from:anna OR from:ola", "larger:200K", "subject:budget", "subject:meeting"]);
  await expect(all.getByRole("button", { name: "Move has:list up" })).toBeDisabled();
  expect((await lalia.api({ cmd: "list_rules" })).map((r: { query: string }) => r.query)).toEqual(await order());
  await shot(page, "filters");

  // Turned off, edited, and run on the mail that is here.
  await all.getByLabel("Filter larger:200K is on").uncheck();
  await expect.poll(async () => (await lalia.api({ cmd: "list_rules" })).find((r: { query: string }) => r.query === "larger:200K").enabled).toBe(false);
  await all.getByRole("button", { name: "Edit subject:budget" }).click();
  await expect(dlg.getByLabel("Filter query")).toHaveValue("subject:budget");
  await dlg.getByLabel("Filter query").fill("subject:budget OR subject:estimate");
  await dlg.getByLabel("Also sort the mail I already have").uncheck();
  await dlg.getByRole("button", { name: "Save filter" }).click();
  await expect(all.locator('[data-filter="subject:budget OR subject:estimate"]')).toBeVisible();
  await expect(all.getByRole("button", { name: "Run on existing mail" })).toBeDisabled();
  await all.getByRole("button", { name: "Preview on existing mail" }).click();
  const est = (await count(lalia, "subject:budget OR subject:estimate")) - n;
  await expect(all.getByTestId("rule-run")).toContainText(`Money on ${est} messages`);
  expect(await count(lalia, "tag:Money")).toBe(n);
  await all.getByRole("button", { name: "Run on existing mail" }).click();
  await expect.poll(() => count(lalia, "tag:Money")).toBe(n + est);

  // Deleted together with what it did to the box.
  const inBox = await count(lalia, "box:receipts");
  await all.getByRole("button", { name: /^Delete subject:budget/ }).click();
  await all.getByRole("button", { name: "Delete and take its mail out of Receipts" }).click();
  await expect(all.locator("[data-filter]")).toHaveCount(5);
  expect(await count(lalia, "box:receipts")).toBeLessThan(inBox);
});

test("unread mail has a red dot before the sender, in the list and in the table", async ({ page, lalia }) => {
  await openApp(page, lalia);
  for (const mode of ["List", "Table"]) {
    await page.getByRole("radio", { name: mode, exact: true }).click();
    const dot = page.locator(".msg.unread").first().getByRole("img", { name: "Unread" });
    await expect(dot).toBeVisible();
    const [r, g, b] = (await dot.evaluate((e) => getComputedStyle(e).backgroundColor)).match(/\d+/g)!.map(Number);
    expect(r - Math.max(g, b), `${mode}: red`).toBeGreaterThan(120);
    const at = (await dot.boundingBox())!;
    const from = (await page.locator(".msg.unread").first().locator(mode === "List" ? ".from" : ".cell-from").boundingBox())!;
    expect(at.x + at.width).toBeLessThanOrEqual(from.x);
    await expect(page.locator(".msg.read").first().getByRole("img", { name: "Unread" })).toHaveCount(0);
  }
});

test("marking a message unread in the reader holds", async ({ page, lalia }) => {
  await openApp(page, lalia);
  await page.locator(".msg.read").first().click();
  const reader = page.getByTestId("reader");
  await reader.getByRole("button", { name: "Mark unread" }).click();
  await expect(reader.getByRole("button", { name: "Mark read" })).toBeVisible();
  const id = Number(await page.locator("[data-testid=message-list] .msg.current").getAttribute("data-id"));
  await page.waitForTimeout(300);
  expect((await lalia.api({ cmd: "read_message", args: { id } })).is_read).toBe(false);
});

test("bulk actions keep to what is shown, and tag with undo", async ({ page, lalia }) => {
  await openApp(page, lalia);
  await view(page, "all").click();
  await sidebarLocation(page, "server_only").click();
  const n = await count(lalia, "", { location: "server_only" });
  await menu(page, "Bulk actions…");
  const bulk = page.getByTestId("bulk-dialog");
  await bulk.getByLabel("Action").selectOption("add_tag");
  await bulk.getByLabel("Tag", { exact: true }).selectOption({ label: "To answer" });
  await bulk.getByRole("button", { name: "Preview" }).click();
  await expect(bulk.getByTestId("bulk-outcome")).toContainText(`${n} messages match`);
  const before = await count(lalia, 'tag:"To answer"');
  await bulk.getByRole("button", { name: "Do it" }).click();
  await expect(bulk.getByTestId("bulk-outcome")).toContainText("Done");
  expect(await count(lalia, 'tag:"To answer"', { location: "server_only" })).toBe(n);
  await bulk.getByTestId("bulk-outcome").getByRole("button", { name: "Undo" }).click();
  await expect.poll(() => count(lalia, 'tag:"To answer"')).toBe(before);
  // Let go of "Show only", the action is on all of it.
  await bulk.getByLabel(/Only the mail shown now/).uncheck();
  await bulk.getByRole("button", { name: "Preview" }).click();
  await expect(bulk.getByTestId("bulk-outcome")).toContainText(`${await count(lalia, "")} messages match`);
});
