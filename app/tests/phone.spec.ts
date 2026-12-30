// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// M6: the phone layout, on the same UI code as the desktop: one pane at a
// time, the sidebar as a drawer, the reader over the list, and dialogs over
// the whole screen.

import type { Page } from "@playwright/test";

import { count, expect, listStatus, menu, openApp, rows, shot, sidebarLocation, sidebarTag, test } from "./fixtures";

test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });

/** Nothing sticks out sideways. */
async function fitsWidth(page: Page) {
  const [scroll, width] = await page.evaluate(() => [document.documentElement.scrollWidth, window.innerWidth]);
  expect(scroll).toBeLessThanOrEqual(width);
}

test("phone: list, drawer, reader and back", async ({ page, lalia }) => {
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await openApp(page, lalia);
  const sidebar = page.locator(".sidebar");
  await expect(page.getByTestId("app")).toHaveClass(/phone/);
  await expect(rows(page).first()).toBeInViewport();
  await expect(sidebar).not.toBeInViewport();
  await expect(page.getByTestId("reader")).toHaveCount(0);
  await fitsWidth(page);
  await shot(page, "phone-list");

  // The order of the mail can be chosen here too.
  const first = await rows(page).first().getAttribute("data-id");
  await page.getByLabel("Sort by").selectOption("Oldest first");
  await expect(rows(page).first()).not.toHaveAttribute("data-id", first ?? "");
  await fitsWidth(page);
  await page.getByLabel("Sort by").selectOption("Newest first");
  await expect(rows(page).first()).toHaveAttribute("data-id", first ?? "");

  // The drawer opens from the menu button and closes when a view is chosen.
  await page.getByRole("button", { name: "Boxes, views and address book" }).tap();
  await expect(sidebar.locator("[data-view=all]")).toBeInViewport({ ratio: 1 });
  await expect.poll(() => sidebar.evaluate((e) => e.getBoundingClientRect().left)).toBe(0);
  await shot(page, "phone-drawer");
  await sidebar.locator("[data-view=all]").tap();
  await expect(page.locator(".scope-title h2")).toHaveText("All mail");
  await expect(sidebar).not.toBeInViewport();

  // The drawer also closes on a tap beside it.
  await page.getByRole("button", { name: "Boxes, views and address book" }).tap();
  await expect(sidebar.locator("[data-view=all]")).toBeInViewport();
  await page.locator(".drawer-backdrop").click({ position: { x: 370, y: 400 } });
  await expect(sidebar).not.toBeInViewport();

  // A message opens over the list; Back returns to it.
  await rows(page).first().tap();
  const reader = page.getByTestId("reader");
  await expect(reader.locator(".subject")).toBeInViewport();
  await expect(page.locator(".pane-list")).toBeHidden();
  await fitsWidth(page);
  await shot(page, "phone-reader");
  await page.getByRole("button", { name: "Back to the list" }).tap();
  await expect(reader).toHaveCount(0);
  await expect(rows(page).first()).toBeInViewport();

  // Display modes switch on the phone too (workflow 15).
  await page.getByRole("radio", { name: "Table" }).tap();
  await expect(page.getByRole("radio", { name: "Table" })).toHaveAttribute("aria-checked", "true");
  await expect(rows(page).first()).toBeInViewport();
  await shot(page, "phone-table");
  await page.getByRole("radio", { name: "Attachment grid" }).tap();
  await expect(page.locator(".thumb, [data-testid=attachment-grid]").first()).toBeVisible();
  await page.getByRole("radio", { name: "List" }).tap();

  // "Check mail" keeps its name without its label.
  await expect(page.getByRole("button", { name: "Check mail", exact: true })).toBeInViewport();
  expect(errors).toEqual([]);
});

test("phone: dialogs fill the screen", async ({ page, lalia }) => {
  await openApp(page, lalia);
  await menu(page, "Accounts…");
  const dlg = page.getByTestId("accounts-dialog");
  await expect(dlg).toBeVisible();
  const box = await dlg.boundingBox();
  expect(box?.width).toBe(390);
  await expect(dlg.getByLabel("Email address")).toBeInViewport();
  await fitsWidth(page);
  await shot(page, "phone-accounts");
  await dlg.getByRole("button", { name: "Close dialog" }).tap();

  await page.locator(".toolbar").getByRole("button", { name: "Write" }).tap();
  const compose = page.locator(".modal");
  await expect(compose).toBeVisible();
  expect((await compose.boundingBox())?.width).toBe(390);
  await fitsWidth(page);
  await shot(page, "phone-compose");
});

test.describe("sorted mail on the narrowest phone", () => {
  test.use({ organized: true, viewport: { width: 360, height: 740 } });

  test("phone: the left pane in the drawer narrows the list without closing", async ({ page, lalia }) => {
    await openApp(page, lalia);
    const sidebar = page.locator(".sidebar");
    const drawer = page.getByRole("button", { name: "Boxes, views and address book" });
    const close = page.getByRole("button", { name: "Close the menu" });
    await drawer.tap();
    await expect.poll(() => sidebar.evaluate((e) => e.getBoundingClientRect().left)).toBe(0);
    for (const name of ["Mail", "Boxes", "Tags", "Views", "Location", "Accounts", "Address book"]) {
      await page.locator(".sidebar > section > h3").getByRole("button", { name, exact: true }).scrollIntoViewIfNeeded();
    }
    await shot(page, "phone-drawer-people");
    // Nothing in the drawer sticks out of it.
    expect(await sidebar.evaluate((e) => e.scrollWidth - e.clientWidth)).toBeLessThanOrEqual(0);

    // A tag, with its checkbox one more, a location and an account.
    await sidebarTag(page, "Travel").tap();
    await page.getByRole("checkbox", { name: "Show only mail tagged To answer" }).tap();
    await sidebarLocation(page, "device_only").tap();
    await page.locator(".sidebar [data-account=Work]").tap();
    await expect(page.locator(".sidebar [data-account=Work]")).toBeInViewport();
    await shot(page, "phone-drawer-tags");
    await close.tap();
    await expect(sidebar).not.toBeInViewport();
    await expect(page.getByTestId("show-only").locator(".chip")).toHaveCount(4);
    const tags = (await lalia.api({ cmd: "list_tags" })).filter((t: { name: string }) => ["Travel", "To answer"].includes(t.name)).map((t: { id: string }) => t.id);
    const accounts = (await lalia.api({ cmd: "list_accounts" })).filter((a: { name: string }) => a.name !== "Work").map((a: { id: string }) => a.id);
    const n = await count(lalia, "in:inbox", { location: "device_only", tags, accounts: [...accounts, "none"] });
    expect(n).toBeGreaterThan(0);
    await expect(listStatus(page)).toHaveText(`${n} message${n === 1 ? "" : "s"}`);
    await fitsWidth(page);
    await shot(page, "phone-show-only");
    await page.getByRole("button", { name: "Show all" }).tap();

    // A person, by tapping their name; buttons are there without hovering.
    await drawer.tap();
    await page.getByRole("tab", { name: "Collected" }).tap();
    const person = page.locator(".people-list .person").first();
    await expect(person.getByRole("button", { name: /^Hide / })).toBeVisible();
    const address = (await person.getAttribute("data-person"))!;
    await person.getByRole("button").first().tap();
    await page.getByTestId("people").getByRole("button", { name: "Show messages" }).tap();
    await close.tap();
    const mine = await count(lalia, "in:inbox", { people: [address] });
    await expect(listStatus(page)).toHaveText(`${mine} message${mine === 1 ? "" : "s"}`);
    await page.getByRole("button", { name: "Show all" }).tap();

    // Tagging from the reader; the menu stays on the screen.
    await rows(page).first().tap();
    const reader = page.getByTestId("reader");
    await reader.getByRole("button", { name: "Tag", exact: true }).tap();
    const items = page.getByRole("menu", { name: "Tag", exact: true });
    const box = (await items.boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(360);
    await items.getByRole("menuitemcheckbox", { name: "Later" }).tap();
    await expect(reader.getByTestId("message-tags")).toContainText("Later");
    await shot(page, "phone-tag-menu");
    await page.keyboard.press("Escape");
    await fitsWidth(page);

    // The filter window and the list of filters.
    await page.getByRole("button", { name: "Back to the list" }).tap();
    await menu(page, "Filters…");
    const all = page.getByTestId("filters-dialog");
    await expect(all.locator("[data-filter]").last()).toBeInViewport();
    await fitsWidth(page);
    expect(await all.locator(".modal-body").evaluate((e) => e.scrollWidth - e.clientWidth)).toBeLessThanOrEqual(0);
    await expect(all.getByRole("button", { name: "Run on existing mail" })).toBeInViewport({ ratio: 1 });
    await shot(page, "phone-filters");
    await all.getByRole("button", { name: "New filter…" }).tap();
    const dlg = page.getByTestId("filter-dialog");
    await dlg.getByLabel("Put in box").selectOption({ label: "A new box…" });
    await expect(dlg.getByRole("button", { name: "Save filter" })).toBeInViewport();
    expect(await dlg.locator(".modal-body").evaluate((e) => e.scrollWidth - e.clientWidth)).toBeLessThanOrEqual(0);
    await shot(page, "phone-filter");
  });

  test("phone: write to people from the address book, and the address book over the message", async ({ page, lalia }) => {
    await lalia.api({ cmd: "save_contact", args: { display_name: "Kari Lang-Etternavnsen", notes: "", addresses: [{ address: "kari.lang-etternavnsen@post.example.org", label: "" }], groups: ["Turlag"], extra: [] } });
    await openApp(page, lalia);
    await page.getByRole("button", { name: "Boxes, views and address book" }).tap();
    const people = page.getByTestId("people");
    const kari = page.locator(".people-list .person", { hasText: "Kari Lang" });
    await kari.locator(".who").tap();
    await expect(page.getByTestId("people-count")).toHaveText("1 selected");
    // Nothing sticks out of the drawer.
    expect(await page.locator(".sidebar").evaluate((e) => e.scrollWidth - e.clientWidth)).toBeLessThanOrEqual(0);
    await shot(page, "phone-people");
    await people.getByRole("button", { name: "Write", exact: true }).tap();
    const compose = page.getByTestId("compose");
    await expect(compose.locator("[data-field=to] [data-address]")).toHaveCount(1);
    expect((await compose.boundingBox())?.width).toBe(360);

    // The same list over the message; a tap selects, a button adds.
    await compose.getByRole("button", { name: "Address book" }).tap();
    await page.getByRole("tab", { name: "Collected" }).last().tap();
    const over = compose.getByRole("complementary", { name: "Address book" });
    expect(await over.boundingBox()).toEqual(await compose.boundingBox());
    await over.locator(".person .who").nth(1).tap();
    await over.getByRole("button", { name: "Cc", exact: true }).tap();
    await shot(page, "phone-people-over");
    await over.getByRole("button", { name: "Done" }).tap();
    await expect(compose.locator("[data-field=cc] [data-address]")).toHaveCount(1);
    expect(await compose.locator(".modal-body").evaluate((e) => e.scrollWidth - e.clientWidth)).toBeLessThanOrEqual(0);
    await fitsWidth(page);
    await shot(page, "phone-write-to");
  });
});
