// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { expect, openApp, rows, shot, test } from "./fixtures";

test("the app opens on the inbox and shows a message", async ({ page, lalia }) => {
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await openApp(page, lalia);
  await expect(page.locator(".scope-title h2")).toHaveText("Inbox");
  await expect(rows(page).first()).toBeVisible();
  await rows(page).first().click();
  await expect(page.getByTestId("reader").locator(".subject")).toBeVisible();
  await shot(page, "00-inbox");
  expect(errors).toEqual([]);
});
