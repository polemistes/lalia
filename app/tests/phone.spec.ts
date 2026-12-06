// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// M6: the phone layout, on the same UI code as the desktop: one pane at a
// time, the sidebar as a drawer, the reader over the list, and dialogs over
// the whole screen.

import type { Page } from "@playwright/test";

import { expect, menu, openApp, rows, shot, test } from "./fixtures";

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

  // The drawer opens from the menu button and closes when a view is chosen.
  await page.getByRole("button", { name: "Views, categories and places" }).tap();
  await expect(sidebar.locator("[data-view=all]")).toBeInViewport({ ratio: 1 });
  await expect.poll(() => sidebar.evaluate((e) => e.getBoundingClientRect().left)).toBe(0);
  await shot(page, "phone-drawer");
  await sidebar.locator("[data-view=all]").tap();
  await expect(page.locator(".scope-title h2")).toHaveText("All mail");
  await expect(sidebar).not.toBeInViewport();

  // The drawer also closes on a tap beside it.
  await page.getByRole("button", { name: "Views, categories and places" }).tap();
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

  await page.getByRole("button", { name: "Write" }).tap();
  const compose = page.locator(".modal");
  await expect(compose).toBeVisible();
  expect((await compose.boundingBox())?.width).toBe(390);
  await fitsWidth(page);
  await shot(page, "phone-compose");
});
