// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// The UI part of the M3 scale check (PLAN.md section 8), on the data that
// the scale test in crates/lalia-cli/tests/scale.rs leaves behind:
//
//   LALIA_SCALE_DATA=../target/tmp/scale/data pnpm exec playwright test scale
//
// LALIA_SCALE_SLACK multiplies the time limits, as in the Rust test.

import { resolve } from "node:path";

import { expect, listStatus, rows, shot, test } from "./fixtures";

const data = process.env.LALIA_SCALE_DATA ? resolve(process.env.LALIA_SCALE_DATA) : null;
const slack = Number(process.env.LALIA_SCALE_SLACK ?? 1);

test.skip(!data, "needs LALIA_SCALE_DATA, made by the Rust scale test");
test.use({ scaleData: data });

test("a large mailbox: first rows fast, scrolling to the end, conversations, memory", async ({ page, lalia }) => {
  test.setTimeout(180_000);
  const total: number = (await lalia.api({ cmd: "search", args: { query: "", target: "messages", limit: 0 } })).total;
  expect(total).toBeGreaterThan(10_000);
  const last: number = (await lalia.api({ cmd: "search", args: { query: "", target: "messages", offset: total - 1, limit: 1 } })).messages[0].id;

  // The first rows of all mail, counted from opening the page.
  const start = Date.now();
  await page.goto(lalia.url);
  await page.locator(".sidebar [data-view=all]").click();
  await expect(rows(page).first()).toBeVisible();
  const firstRows = Date.now() - start;
  await expect(listStatus(page)).toHaveText(`${total.toLocaleString("en-US")} messages`);
  console.log(`first rows after ${firstRows} ms`);
  expect(firstRows).toBeLessThan(2000 * slack);

  // Scroll through the list in jumps, then to the very end.
  const scroller = page.locator("[data-testid=message-list] .scroller");
  for (const f of [0.25, 0.5, 0.75]) {
    await scroller.evaluate((el, f) => (el.scrollTop = el.scrollHeight * f), f);
    await expect(rows(page).first()).toBeVisible();
  }
  const t = Date.now();
  await scroller.evaluate((el) => (el.scrollTop = el.scrollHeight));
  await expect(page.locator(`[data-testid=message-list] .msg[data-id="${last}"]`)).toBeVisible();
  console.log(`last message shown ${Date.now() - t} ms after scrolling to the end`);
  await shot(page, "m3-scale-end");

  // Conversations.
  const c = Date.now();
  await page.getByRole("radio", { name: "Conversations" }).click();
  await expect(page.locator("[data-testid=message-list] .group-head").first()).toBeVisible();
  console.log(`conversations shown after ${Date.now() - c} ms`);
  expect(Date.now() - c).toBeLessThan(2000 * slack);
  await scroller.evaluate((el) => (el.scrollTop = el.scrollHeight / 2));
  await expect(page.locator("[data-testid=message-list] .group-head").first()).toBeVisible();
  await shot(page, "m3-scale-conversations");

  // JavaScript memory after all that.
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("HeapProfiler.collectGarbage");
  await cdp.send("Performance.enable");
  const { metrics } = await cdp.send("Performance.getMetrics");
  const heap = metrics.find((m) => m.name === "JSHeapUsedSize")!.value / 1024 / 1024;
  console.log(`JavaScript heap ${heap.toFixed(0)} MB`);
  expect(heap).toBeLessThan(300);
});
