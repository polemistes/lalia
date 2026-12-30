// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// M12: skins, and HTML mail in the skin's style.

import type { Page } from "@playwright/test";

import { expect, menu, openApp, rows, search, shot, test, writeMbox, writing, type Lalia } from "./fixtures";

const SKINS = (process.env.LALIA_SKINS ?? "standard").split(",");

/** A newsletter as they are made: tables, inline styles, hidden text. */
const NEWSLETTER = `From: Fjellklubben <news@club.example>
To: me@example.org
Subject: Vårprogram fra Fjellklubben
Date: Sat, 05 Dec 2026 10:00:00 +0000
Message-ID: <club@club.example>
MIME-Version: 1.0
Content-Type: text/html; charset=utf-8
Content-Transfer-Encoding: 8bit

<html><head><style>.x{color:red}</style></head><body bgcolor="#eef3f7">
<div style="display:none;font-size:1px;color:#eef3f7;max-height:0">HIDDEN PREVIEW</div>
<table width="600" bgcolor="#ffffff" cellpadding="14"><tr><td>
<h1 style="font-family:Georgia;color:#1b4f72;font-size:24px">Fjellklubben</h1>
<p style="font-family:Arial;font-size:14px;color:#444444">Kjære medlem, <b>vårprogrammet</b> er klart. <a href="https://club.example/list" style="color:#c0392b">Hele listen</a> er på sidene våre.</p>
<table width="100%" cellpadding="6" style="font:13px Verdana;color:#333333;border-collapse:collapse"><tr bgcolor="#d6e4ef"><th align="left">Dato</th><th align="left">Tur</th></tr><tr><td style="border-bottom:1px solid #cccccc">14. april</td><td style="border-bottom:1px solid #cccccc">Rundt vannet</td></tr><tr><td>2. mai</td><td>Blåfjell</td></tr></table>
<p><a href="https://club.example/join" style="background:#1b4f72;color:#ffffff;padding:10px 18px;text-decoration:none">Meld deg på</a></p>
</td></tr></table></body></html>
`;

const PLAIN = `From: Anna <anna@example.org>
To: me@example.org
Subject: Tabell og bokstaver
Date: Sat, 05 Dec 2026 11:00:00 +0000
Message-ID: <plain@example.org>
MIME-Version: 1.0
Content-Type: text/plain; charset=utf-8
Content-Transfer-Encoding: 8bit

Hei! Blåbærsyltetøy, kjære venner.

  navn     antall
  ----     ------
  epler        12
  pærer         7

ἐν ἀρχῇ ἦν ὁ λόγος. Добрый день.
`;

async function mail(l: Lalia) {
  const path = writeMbox(l.dataDir, "skins.mbox", [NEWSLETTER, PLAIN]);
  await l.api({ cmd: "import", args: { path } });
}

async function choose(l: Lalia, skin: string) {
  await l.api({ cmd: "save_settings", args: { ...(await l.api({ cmd: "get_settings" })), skin } });
}

/** A picture of the page at rest: once two in a row are the same. */
async function still(page: Page, name: string) {
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
  await expect
    .poll(async () => {
      const [a, b] = [await page.screenshot({ animations: "disabled" }), (await page.waitForTimeout(120), await page.screenshot({ animations: "disabled" }))];
      return a.equals(b);
    })
    .toBe(true);
  await shot(page, name);
}

for (const skin of SKINS)
  test.describe(`pictures of ${skin}`, () => {
    test.describe("on the desktop", () => {
      test.use({ organized: true });
      for (const scheme of ["light", "dark"] as const)
        test(`the main window and its dialogs, ${scheme}`, async ({ page, lalia }) => {
          await page.emulateMedia({ colorScheme: scheme, reducedMotion: "reduce" });
          await mail(lalia);
          await choose(lalia, skin);
          await openApp(page, lalia);
          const name = (what: string) => `skin-${skin}-${scheme}-${what}`;
          await page.locator(".sidebar [data-view=all]").click();
          await expect(rows(page).first()).toBeVisible();
          await still(page, name("list"));
          for (const [subject, what] of [
            ["Vårprogram", "html"],
            ["Tabell", "text"],
          ]) {
            await search(page, `subject:${subject}`);
            await rows(page).first().click();
            await expect(page.getByTestId("reader").locator(".subject")).toContainText(subject);
            await still(page, name(what));
          }
          await search(page, "");
          await page.keyboard.press("Escape");
          await page.getByRole("radio", { name: "Table" }).click();
          await expect(page.locator(".table-head")).toBeVisible();
          await rows(page).nth(2).click();
          await still(page, name("table"));
          await page.getByRole("radio", { name: "Attachment grid" }).click();
          await expect(page.locator(".tile").first()).toBeVisible();
          await expect.poll(() => page.locator(".tile img").evaluateAll((all) => all.length > 0 && all.every((i) => (i as HTMLImageElement).complete))).toBe(true);
          await still(page, name("grid"));
          await page.getByRole("radio", { name: "List" }).click();
          await page.getByRole("button", { name: "More", exact: true }).click();
          await still(page, name("menu"));
          await page.keyboard.press("Escape");
          await menu(page, "Settings…");
          await expect(page.getByTestId("settings-dialog")).toBeVisible();
          await still(page, name("settings"));
          await page.getByTestId("settings-dialog").getByRole("button", { name: "Cancel" }).click();
          await menu(page, "Accounts…");
          await expect(page.getByTestId("accounts-dialog")).toBeVisible();
          await still(page, name("accounts"));
          await page.getByTestId("accounts-dialog").getByRole("button", { name: "Close dialog" }).click();
          await rows(page).nth(1).click();
          await page.getByRole("button", { name: "Filter from this mail…" }).click();
          await expect(page.locator(".modal")).toBeVisible();
          await still(page, name("filter"));
          await page.locator(".modal").getByRole("button", { name: "Close dialog" }).click();
          const c = await writing(page, () => page.locator(".toolbar").getByRole("button", { name: "Write" }).click());
          await c.emulateMedia({ colorScheme: scheme, reducedMotion: "reduce" });
          await c.locator("[data-field=to]").getByRole("combobox").fill("a");
          await expect(c.locator(".suggestions [role=option]").first()).toBeVisible();
          await still(c, name("suggestions"));
          await c.locator("[data-field=to]").getByRole("combobox").fill("anna@example.org, not-an-address, ");
          await c.getByLabel("Subject").fill("Tur på søndag");
          await c.getByLabel("Message text").fill("Hei!\n\nBlir du med?");
          await c.getByRole("button", { name: "Address book" }).click();
          await c.getByRole("tab", { name: "Collected" }).click();
          await expect(c.locator(".people-list .person").first()).toBeVisible();
          await still(c, name("write"));
        });
    });
    test.describe("on the phone", () => {
      test.use({ organized: true, viewport: { width: 360, height: 760 }, hasTouch: true, isMobile: true });
      test("the phone", async ({ page, lalia }) => {
        await page.emulateMedia({ colorScheme: "light", reducedMotion: "reduce" });
        await mail(lalia);
        await choose(lalia, skin);
        await openApp(page, lalia).catch(() => undefined);
        const name = (what: string) => `skin-${skin}-phone-${what}`;
        await expect(rows(page).first()).toBeInViewport();
        await still(page, name("list"));
        await page.getByRole("button", { name: "Boxes, views and address book" }).tap();
        await expect.poll(() => page.locator(".sidebar").evaluate((e) => e.getBoundingClientRect().left)).toBe(0);
        await still(page, name("drawer"));
        await page.locator(".sidebar [data-view=all]").tap();
        await search(page, "subject:Vårprogram");
        await rows(page).first().tap();
        await expect(page.getByTestId("reader").locator(".subject")).toBeInViewport();
        await still(page, name("reader"));
      });
    });
  });
