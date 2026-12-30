// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// M12: skins, and HTML mail in the skin's style.

import type { Page } from "@playwright/test";

import { clickToClose, expect, menu, openApp, rows, search, shot, test, writeMbox, writing, type Lalia } from "./fixtures";

/** Pictures are taken of these; LALIA_SKINS chooses others. */
const SKINS = (process.env.LALIA_SKINS ?? "standard,amber").split(",");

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

const root = (p: Page) => p.locator("html");
const AMBER = "rgb(10, 7, 5)";
const background = (p: Page) => p.evaluate(() => getComputedStyle(document.documentElement).backgroundColor);

/** Open the message with this in its subject. */
async function read(page: Page, subject: string) {
  await search(page, `subject:${subject}`);
  await expect(rows(page)).toHaveCount(1);
  await rows(page).first().click();
  await expect(page.getByTestId("reader").locator(".subject")).toContainText(subject);
}

/** The fonts the letters of an element really are in. */
async function fontsIn(page: Page, selector: string): Promise<string[]> {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("DOM.enable");
  await cdp.send("CSS.enable");
  const { root } = await cdp.send("DOM.getDocument", {});
  const { nodeId } = await cdp.send("DOM.querySelector", { nodeId: root.nodeId, selector });
  const { fonts } = await cdp.send("CSS.getPlatformFontsForNode", { nodeId });
  // Some have the weight they were made from in their name.
  return fonts.map((f) => f.familyName.replace(/ (Light|SemiBold)$/, "")).sort();
}

test.describe("skins", () => {
  test.use({ fresh: true });

  test("one is chosen in Settings, for every window and the next start", async ({ page, lalia }) => {
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await mail(lalia);
    await openApp(page, lalia);
    const c = await writing(page, () => page.locator(".toolbar").getByRole("button", { name: "Write" }).click());
    await expect(root(page)).toHaveAttribute("data-skin", "standard");
    const before = await background(page);
    const dlg = page.getByTestId("settings-dialog");

    // It shows at once, and "Cancel" takes it back.
    await menu(page, "Settings…");
    await expect(dlg.getByLabel("Scanlines and glow")).toHaveCount(0);
    await dlg.getByLabel("Skin", { exact: true }).selectOption("Amber");
    await expect(root(page)).toHaveAttribute("data-skin", "amber");
    expect(await background(page)).toBe(AMBER);
    await dlg.getByRole("button", { name: "Cancel" }).click();
    await expect(root(page)).toHaveAttribute("data-skin", "standard");
    expect(await background(page)).toBe(before);
    expect((await lalia.api({ cmd: "get_settings" })).skin).toBe("standard");

    // "Save" keeps it, and the window for writing that is open follows.
    await menu(page, "Settings…");
    await dlg.getByLabel("Skin", { exact: true }).selectOption("Amber");
    await dlg.getByLabel("Scanlines and glow").check();
    await expect(root(page)).toHaveAttribute("data-effects", "");
    expect(await page.evaluate(() => getComputedStyle(document.body, "::after").backgroundImage)).toContain("gradient");
    await dlg.getByRole("button", { name: "Save" }).click();
    await expect(dlg).toHaveCount(0);
    await expect(root(page)).toHaveAttribute("data-skin", "amber");
    await expect(root(c)).toHaveAttribute("data-skin", "amber");
    expect(await background(c)).toBe(AMBER);
    await still(page, "skin-amber-effects");
    await clickToClose(c, c.getByRole("button", { name: "Discard", exact: true }));
    const saved = await lalia.api({ cmd: "get_settings" });
    expect([saved.skin, saved.screen_effects]).toEqual(["amber", true]);

    // The next start has it before the app is there.
    await page.route(/\/assets\/index-.*\.js$/, (r) => r.abort());
    await page.reload();
    await expect(root(page)).toHaveAttribute("data-skin", "amber");
    expect(await background(page)).toBe(AMBER);
    await expect(page.locator(".app")).toHaveCount(0);
    await page.unroute(/\/assets\/index-.*\.js$/);
    await openApp(page, lalia);
    await expect(root(page)).toHaveAttribute("data-effects", "");

    // The licences of the fonts can be read.
    await menu(page, "Settings…");
    await dlg.getByText("Fonts of the skins, and their licences").click();
    await dlg.getByText("Jura", { exact: true }).click();
    await expect(dlg.locator("pre:visible")).toContainText(/Jura Project Authors[\s\S]*SIL OPEN FONT LICENSE Version 1\.1/);
    expect(errors).toEqual([]);
  });

  test("HTML mail in the skin's style, with a switch", async ({ page, lalia }) => {
    await mail(lalia);
    await choose(lalia, "amber");
    await openApp(page, lalia);
    await page.locator(".sidebar [data-view=all]").click();
    await read(page, "Vårprogram");
    const frame = page.frameLocator(".mail-frame");
    const look = page.getByRole("radiogroup", { name: "Show HTML" });
    const looks = async () => {
      const p = frame.getByText("Kjære medlem");
      return p.evaluate((e) => [getComputedStyle(e).color, getComputedStyle(e).fontFamily.split(",")[0], getComputedStyle(e.ownerDocument.body).backgroundColor]).catch(() => "the mail is loading again");
    };
    const skin = ["rgb(255, 179, 71)", '"Chakra Petch"', AMBER];
    const sent = ["rgb(68, 68, 68)", "Arial", "rgb(255, 255, 255)"];
    await expect.poll(looks).toEqual(skin);
    await expect(look.getByRole("radio", { name: "Skin" })).toBeChecked();
    await expect(frame.getByText("HIDDEN PREVIEW")).toHaveCount(0);
    // Its fonts have come along, which the frame could not load itself.
    expect(await frame.locator("body").evaluate((b) => [...b.ownerDocument.fonts].filter((f) => f.status === "loaded").map((f) => `${f.family.replaceAll('"', "")} ${f.weight}`))).toContain("Chakra Petch 400");
    await expect(frame.getByRole("link", { name: "Hele listen" })).toHaveAttribute("href", "https://club.example/list");

    // As it was sent, for this message only.
    await look.getByRole("radio", { name: "As sent" }).click();
    await expect.poll(looks).toEqual(sent);
    await expect(look.getByRole("radio", { name: "As sent" })).toBeChecked();
    await read(page, "Tabell");
    await expect(look).toHaveCount(0);
    await read(page, "Vårprogram");
    await expect.poll(looks).toEqual(skin);

    // As Settings says, whatever the skin; the message shown follows.
    await menu(page, "Settings…");
    const dlg = page.getByTestId("settings-dialog");
    await dlg.getByLabel("HTML mail opens").selectOption("As it was sent");
    await dlg.getByRole("button", { name: "Save" }).click();
    await expect.poll(looks).toEqual(sent);
    await menu(page, "Settings…");
    await dlg.getByLabel("Skin", { exact: true }).selectOption("Standard");
    await dlg.getByLabel("HTML mail opens").selectOption("In the skin's style");
    await dlg.getByRole("button", { name: "Save" }).click();
    await page.emulateMedia({ colorScheme: "light" });
    await expect.poll(looks).toEqual(["rgb(29, 33, 41)", "system-ui", "rgb(255, 255, 255)"]);
    // In dark mode it is dark, also when that changes while it is shown.
    await page.emulateMedia({ colorScheme: "dark" });
    await expect.poll(looks).toEqual(["rgb(230, 232, 236)", "system-ui", "rgb(29, 32, 39)"]);
  });

  test("plain text in the skin's font, or in fixed width", async ({ page, lalia }) => {
    await mail(lalia);
    await openApp(page, lalia);
    await page.locator(".sidebar [data-view=all]").click();
    // Standard has it in fixed width as it is.
    await read(page, "Tabell");
    const fixed = page.getByTestId("reader").getByRole("button", { name: "Fixed width" });
    await expect(fixed).toHaveCount(0);
    await choose(lalia, "amber");
    await openApp(page, lalia);
    await page.locator(".sidebar [data-view=all]").click();
    await read(page, "Tabell");
    // Every letter is in a font that came with the skin: æøå, Greek with
    // its accents, and Cyrillic.
    await expect.poll(() => fontsIn(page, ".mail-text")).toEqual(["Chakra Petch", "Jura"]);
    await fixed.click();
    await expect(fixed).toHaveAttribute("aria-pressed", "true");
    await expect.poll(() => fontsIn(page, ".mail-text")).toEqual(["Jura", "Share Tech Mono"]);
    // For this message only.
    await read(page, "Vårprogram");
    await read(page, "Tabell");
    await expect(fixed).toHaveAttribute("aria-pressed", "false");
  });
});

/** Rows have a fixed height: nothing in them may be cut off below. */
async function rowsHoldTheirText(page: Page) {
  const cut = await page.locator(".msg, .person").evaluateAll((all) => all.filter((e) => e.scrollHeight > e.clientHeight + 1).map((e) => `${e.className}: ${e.scrollHeight} in ${e.clientHeight}`));
  expect(cut).toEqual([]);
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
          await rowsHoldTheirText(page);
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
          await rowsHoldTheirText(page);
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
        await page.goto(lalia.url);
        const name = (what: string) => `skin-${skin}-phone-${what}`;
        await expect(rows(page).first()).toBeInViewport();
        await rowsHoldTheirText(page);
        expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(360);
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
