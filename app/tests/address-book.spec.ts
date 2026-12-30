// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// M11: writing to people. From the address book to a message by clicking,
// copying and dragging; the recipient fields; the menu on every address;
// and what is asked before a message is sent.

import type { Locator, Page } from "@playwright/test";

import { clickToClose, count, expect, listStatus, openApp, rows, search, shot, test, writeMbox, writing, type Lalia } from "./fixtures";

const ME = "me@example.org";

const book = (p: Page) => p.getByTestId("people");
const row = (p: Page, who: string) => p.locator(`.people-list .person`, { hasText: who });
const who = (r: Locator) => r.locator(".who");
const field = (p: Page, f: "to" | "cc" | "bcc") => p.locator(`[data-field=${f}]`);
const blocks = (p: Page, f: "to" | "cc" | "bcc") => field(p, f).locator("[data-address]");
const input = (p: Page, f: "to" | "cc" | "bcc") => field(p, f).getByRole("combobox");
const addresses = (p: Page, f: "to" | "cc" | "bcc") => blocks(p, f).evaluateAll((all) => all.map((e) => e.getAttribute("data-address")));
const offered = (p: Page) => p.locator(".suggestions [role=option]");
const button = (p: Page | Locator, name: string) => p.getByRole("button", { name, exact: true });

async function account(l: Lalia, port: number, name = "Me", email = ME): Promise<string> {
  const args = { name, email, username: "me", password: "sink-password", auth_method: "password", smtp: { host: "127.0.0.1", port, security: "none" } };
  return (await l.api({ cmd: "save_account", args })).id;
}

async function contact(l: Lalia, name: string, list: string[], groups: string[] = []): Promise<string> {
  const args = { display_name: name, notes: "", addresses: list.map((address, i) => ({ address, label: i ? "work" : "" })), groups, extra: [] };
  return (await l.api({ cmd: "save_contact", args })).id;
}

/** Three contacts, a group of two of them, and an account that can send. */
async function people(l: Lalia) {
  const sink = await l.smtp();
  const acc = await account(l, sink.port);
  await contact(l, "Anna Berg", ["anna@example.org", "anna@work.example.org"], ["Turlag"]);
  await contact(l, "Østby, Bo", ["bo@example.net"], ["Turlag"]);
  await contact(l, "Kari", ["kari@example.org"]);
  return { sink, acc };
}

/** What a drag from `from` to `to` in another window (or the same) does. */
async function dragAcross(from: Locator, to: Locator) {
  await from.dispatchEvent("pointerdown", { button: 0 });
  // The text of what is dragged is asked for when it is pressed.
  await expect
    .poll(async () => {
      const got = await from.evaluate((el) => {
        const d = new DataTransfer();
        const started = el.dispatchEvent(new DragEvent("dragstart", { dataTransfer: d, bubbles: true, cancelable: true }));
        return started ? d.types.map((t) => [t, d.getData(t)]) : null;
      });
      if (!got) return false;
      await drop(to, Object.fromEntries(got));
      await from.dispatchEvent("dragend");
      return true;
    })
    .toBe(true);
}

/** Drop data of these types, as another window or program gives it. */
async function drop(to: Locator, data: Record<string, string>) {
  await to.evaluate((el, data) => {
    const d = new DataTransfer();
    for (const [t, v] of Object.entries(data)) d.setData(t, v);
    const over = el.dispatchEvent(new DragEvent("dragover", { dataTransfer: d, bubbles: true, cancelable: true }));
    if (over) throw new Error("nothing can be dropped here");
    el.dispatchEvent(new DragEvent("drop", { dataTransfer: d, bubbles: true, cancelable: true }));
  }, data);
}

test.describe("from the address book", () => {
  test.use({ fresh: true, permissions: ["clipboard-read", "clipboard-write"] });

  test("write to one person, to a selection and to a group", async ({ page, lalia }) => {
    const { sink } = await people(lalia);
    await openApp(page, lalia);
    await expect(page.getByTestId("people-count")).toHaveText("1 group, 3 people");
    // The rows show names and addresses, the group first.
    await expect(page.locator(".people-list .person")).toHaveText([/Turlag\s*2 members/, /Anna Berg\s*anna@example\.org, anna@work\.example\.org/, /Kari\s*kari@example\.org/, /Østby, Bo\s*bo@example\.net/]);
    for (const name of ["Write", "Copy", "Show messages"]) await expect(button(book(page), name)).toBeDisabled();
    await shot(page, "m11-book");

    // One, by double click. Writing starts at the subject.
    let c = await writing(page, () => who(row(page, "Kari")).dblclick());
    await expect.poll(() => addresses(c, "to")).toEqual(["kari@example.org"]);
    await expect(c.getByLabel("Subject")).toBeFocused();
    // Nothing is written yet, so it closes without a question.
    await clickToClose(c, button(c, "Discard"));

    // By the button of the row.
    await row(page, "Østby").hover();
    c = await writing(page, () => page.getByRole("button", { name: "Write to Østby, Bo" }).click());
    await expect(blocks(c, "to")).toHaveText([/Østby, Bo\s*bo@example\.net/]);
    await c.close();

    // Several, with the group: everyone once.
    await who(row(page, "Turlag")).click();
    await who(row(page, "Kari")).click({ modifiers: ["ControlOrMeta"] });
    await row(page, "Anna").getByRole("checkbox").check();
    await expect(page.getByTestId("people-count")).toHaveText("3 selected");
    await shot(page, "m11-selected");
    c = await writing(page, () => button(book(page), "Write").click());
    await expect.poll(() => addresses(c, "to")).toEqual(["anna@example.org", "bo@example.net", "kari@example.org"]);
    await c.getByLabel("Subject").fill("Tur");
    await c.getByLabel("Message text").fill("Søndag?");
    await shot(c, "m11-write");
    await clickToClose(c, button(c, "Send"));
    await expect(page.getByText("Sent to 3 recipients")).toBeVisible();
    await expect.poll(() => sink.delivered().length).toBe(1);

    // Escape lets go of the selection.
    await who(row(page, "Kari")).click();
    await page.keyboard.press("Escape");
    await expect(button(book(page), "Write")).toBeDisabled();
  });

  test("copy, and paste in the fields of a message", async ({ page, lalia }) => {
    await people(lalia);
    await openApp(page, lalia);
    const clipboard = () => page.evaluate(() => navigator.clipboard.readText());
    await who(row(page, "Østby")).click();
    await who(row(page, "Anna")).click({ modifiers: ["ControlOrMeta"] });
    await button(book(page), "Copy").click();
    await expect(page.getByText("Copied 2 addresses")).toBeVisible();
    const both = '"Østby, Bo" <bo@example.net>, Anna Berg <anna@example.org>';
    expect(await clipboard()).toBe(both);
    // With the keyboard, and only the address from the menu.
    await who(row(page, "Kari")).click();
    await expect(button(book(page), "Copy")).toBeEnabled();
    await page.keyboard.press("ControlOrMeta+c");
    await expect.poll(clipboard).toBe("Kari <kari@example.org>");
    await who(row(page, "Kari")).click({ button: "right" });
    await page.getByRole("menuitem", { name: "Copy only the address" }).click();
    await expect.poll(clipboard).toBe("kari@example.org");

    const c = await writing(page, () => button(page, "Write").first().click());
    const paste = (f: "to" | "cc", text: string) =>
      input(c, f).evaluate((el, text) => {
        const d = new DataTransfer();
        d.setData("text/plain", text);
        el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: d, bubbles: true, cancelable: true }));
      }, text);
    await paste("to", both);
    await expect(blocks(c, "to")).toHaveText([/Østby, Bo/, /Anna Berg/]);
    // Lines of a spreadsheet; one who is there already is not added again.
    await paste("cc", "Ola Nord\tola@example.org\nAnna\tANNA@example.org\nnot an address\n");
    await expect.poll(() => addresses(c, "cc")).toEqual(["ola@example.org", "not an address"]);
    await expect(blocks(c, "cc").nth(1)).toHaveClass(/bad/);

    // Copied and cut from the fields.
    await blocks(c, "to").first().click();
    await blocks(c, "to").nth(1).click({ modifiers: ["Shift"] });
    await expect(field(c, "to").locator(".picked")).toHaveCount(2);
    await c.waitForTimeout(150);
    await c.keyboard.press("ControlOrMeta+x");
    await expect(blocks(c, "to")).toHaveCount(0);
    expect(await c.evaluate(() => navigator.clipboard.readText())).toBe(both);
    await c.close();
  });

  test("drag to the fields, and from one field to another", async ({ page, lalia }) => {
    await people(lalia);
    await openApp(page, lalia);
    const c = await writing(page, () => button(page, "Write").first().click());
    // One that is not selected; then the selection, taken by one of them.
    await dragAcross(row(page, "Kari"), field(c, "to"));
    await expect.poll(() => addresses(c, "to")).toEqual(["kari@example.org"]);
    await expect(page.getByTestId("people-count")).toHaveText("1 group, 3 people");
    await who(row(page, "Turlag")).click();
    await expect(button(book(page), "Copy")).toBeEnabled();
    await dragAcross(row(page, "Turlag"), field(c, "bcc"));
    await expect(blocks(c, "bcc")).toHaveText([/Anna Berg/, /Østby, Bo/]);
    // Text from another program.
    await drop(field(c, "cc"), { "text/plain": "Ola <ola@example.org>; per@example.org" });
    await expect.poll(() => addresses(c, "cc")).toEqual(["ola@example.org", "per@example.org"]);
    // Text without an address is only text.
    await drop(field(c, "cc"), { "text/plain": "hei du" });
    await expect(input(c, "cc")).toHaveValue("hei du");
    await input(c, "cc").fill("");

    // With the pointer, from To to Cc: it moves.
    await blocks(c, "to").first().dragTo(field(c, "cc"));
    await expect(blocks(c, "to")).toHaveCount(0);
    await expect.poll(() => addresses(c, "cc")).toEqual(["ola@example.org", "per@example.org", "kari@example.org"]);
    // What comes from the other window next is added, not taken for the one that moved.
    await blocks(c, "bcc").first().dragTo(field(c, "to"));
    await dragAcross(row(page, "Kari"), field(c, "to"));
    await drop(field(c, "to"), { "text/plain": "ny@example.org" });
    await expect.poll(() => addresses(c, "to")).toEqual(["anna@example.org", "ny@example.org"]);
    // Files still go to the message.
    await c.locator(".compose").evaluate((el) => {
      const d = new DataTransfer();
      d.items.add(new File(["x"], "fil.txt"));
      el.querySelector("[data-field=to] .blocks")!.dispatchEvent(new DragEvent("drop", { dataTransfer: d, bubbles: true, cancelable: true }));
    });
    await expect(c.locator(".attached .name")).toHaveText(["fil.txt"]);
    await shot(c, "m11-dragged");
    await c.close();
  });

  test("with the keyboard alone", async ({ page, lalia }) => {
    await people(lalia);
    await openApp(page, lalia);
    await page.getByLabel("Find a person").focus();
    await page.keyboard.press("ArrowDown");
    await expect(who(row(page, "Turlag"))).toBeFocused();
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Shift+ArrowDown");
    await expect(page.getByTestId("people-count")).toHaveText("2 selected");
    let c = await writing(page, () => page.keyboard.press("Enter"));
    await expect.poll(() => addresses(c, "to")).toEqual(["anna@example.org", "kari@example.org"]);
    await c.close();
    await page.bringToFront();
    // The menu, from the menu key.
    await who(row(page, "Kari")).dispatchEvent("contextmenu", { button: 0 });
    const menu = page.getByRole("menu", { name: "For 2 selected" });
    await expect(menu).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(menu).toHaveCount(0);
    await expect(who(row(page, "Kari"))).toBeFocused();
    await expect(page.getByTestId("people-count")).toHaveText("2 selected");
    await who(row(page, "Kari")).dispatchEvent("contextmenu", { button: 0 });
    await expect(menu).toBeFocused();
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("ArrowDown");
    await expect(menu.getByRole("menuitem", { name: "Write with these in Cc" })).toBeFocused();
    c = await writing(page, () => page.keyboard.press("Enter"));
    await expect.poll(() => addresses(c, "cc")).toEqual(["anna@example.org", "kari@example.org"]);
    await expect(blocks(c, "to")).toHaveCount(0);

    // In the fields: a person by some letters, an address as typed, back
    // to the last one and away with it.
    await input(c, "to").focus();
    await c.keyboard.type("bo øst");
    await expect(offered(c)).toHaveCount(1);
    await c.keyboard.press("Tab");
    await c.keyboard.type("new@example.com,");
    await c.keyboard.type("nobody");
    await c.keyboard.press("Enter");
    await expect.poll(() => addresses(c, "to")).toEqual(["bo@example.net", "new@example.com", "nobody"]);
    await expect(input(c, "to")).toBeFocused();
    await button(c, "Send").click();
    await expect(c.getByRole("alert")).toContainText("nobody");
    await input(c, "to").focus();
    await c.keyboard.press("Backspace");
    await expect(blocks(c, "to").nth(2)).toBeFocused();
    await c.keyboard.press("Backspace");
    await expect(blocks(c, "to")).toHaveCount(2);
    // Enter on a block takes it back into the field.
    await expect(input(c, "to")).toBeFocused();
    await c.keyboard.press("ArrowLeft");
    await c.keyboard.press("ArrowLeft");
    await c.keyboard.press("Enter");
    await expect(input(c, "to")).toHaveValue('"Østby, Bo" <bo@example.net>');
    await c.keyboard.press("Escape");
    await c.keyboard.press("Enter");
    await expect.poll(() => addresses(c, "to")).toEqual(["new@example.com", "bo@example.net"]);
    await expect(blocks(c, "to").nth(1)).toHaveText(/Østby, Bo/);
    await c.close();
  });

  test("groups: made from a selection and from a message, renamed, shown, deleted", async ({ page, lalia }) => {
    await people(lalia);
    await openApp(page, lalia);
    // From a selection.
    await who(row(page, "Kari")).click();
    await button(book(page), "More…").click();
    await page.getByRole("menuitem", { name: "Add to group…" }).click();
    let dlg = page.getByTestId("group-dialog");
    await dlg.getByRole("button", { name: /Turlag/ }).click();
    await expect(page.getByText("Added 1 person to Turlag")).toBeVisible();
    await expect(row(page, "Turlag")).toContainText("3 members");

    // From the recipients of a message; the new address becomes a contact.
    const c = await writing(page, () => who(row(page, "Kari")).dblclick());
    await expect(button(c, "Save as a group…")).toHaveCount(0);
    await input(c, "cc").fill("Ny Venn <ny@example.com>");
    await input(c, "cc").press("Enter");
    await button(c, "Save as a group…").click();
    dlg = c.getByTestId("group-dialog");
    await dlg.getByLabel("New group").fill("Venner");
    await dlg.getByRole("button", { name: "Make the group" }).click();
    await expect(c.getByTestId("compose-check")).toHaveText("Added 2 people to Venner");
    // A group typed in a field becomes its members; Kari is there already.
    await input(c, "bcc").fill("turl");
    await expect(offered(c)).toHaveText([/Turlag\s*3 members/]);
    await shot(c, "m11-suggest-group");
    await offered(c).click();
    await expect(blocks(c, "bcc")).toHaveText([/Anna Berg/, /Østby, Bo/]);
    await c.close();

    // Its members, its messages, another name, and away with it. The main
    // window has been told about it.
    await who(row(page, "Venner")).click({ button: "right" });
    await shot(page, "m11-group-menu");
    await page.getByRole("menuitem", { name: "Show members" }).click();
    await expect(page.getByTestId("members-of")).toContainText("Members of Venner");
    await expect(page.locator(".people-list .person")).toHaveText([/Kari/, /Ny Venn/]);
    await page.getByRole("button", { name: "Show all contacts" }).click();
    await who(row(page, "Venner")).click({ button: "right" });
    await page.getByRole("menuitem", { name: "Rename…" }).click();
    await page.getByLabel("Name of the group").fill("Gode venner");
    await page.getByRole("button", { name: "Rename", exact: true }).click();
    await expect(row(page, "Gode venner")).toBeVisible();
    page.once("dialog", (d) => void d.accept());
    await who(row(page, "Gode venner")).click({ button: "right" });
    await page.getByRole("menuitem", { name: "Delete the group" }).click();
    await expect(row(page, "Gode venner")).toHaveCount(0);
    await expect(row(page, "Ny Venn")).toBeVisible();
  });
});

test.describe("while writing", () => {
  test.use({ fresh: true });

  test("the address book beside the message, and the menu of a recipient", async ({ page, lalia }) => {
    await people(lalia);
    await openApp(page, lalia);
    const c = await writing(page, () => button(page, "Write").first().click());
    await expect(input(c, "to")).toBeFocused();
    await button(c, "Address book").click();
    await who(row(c, "Kari")).dblclick();
    await who(row(c, "Turlag")).click();
    await button(book(c), "Bcc").click();
    await expect.poll(() => addresses(c, "to")).toEqual(["kari@example.org"]);
    await expect.poll(() => addresses(c, "bcc")).toEqual(["anna@example.org", "bo@example.net"]);
    await shot(c, "m11-book-beside");
    await button(book(c), "Copy").click();

    // The other address of a contact, another field, and a new contact.
    const menu = c.getByRole("menu", { name: "Recipient" });
    await blocks(c, "bcc").first().click({ button: "right" });
    await shot(c, "m11-recipient-menu");
    await menu.getByRole("menuitem", { name: "Use anna@work.example.org (work)" }).click();
    await expect.poll(() => addresses(c, "bcc")).toEqual(["anna@work.example.org", "bo@example.net"]);
    await blocks(c, "bcc").first().click({ button: "right" });
    await menu.getByRole("menuitem", { name: "Move to Cc" }).click();
    await expect.poll(() => addresses(c, "cc")).toEqual(["anna@work.example.org"]);
    await input(c, "cc").fill("Ny Venn <ny@example.com>");
    await input(c, "cc").press("Enter");
    await blocks(c, "cc").nth(1).click({ button: "right" });
    await menu.getByRole("menuitem", { name: "Add to Personal" }).click();
    await expect(c.getByTestId("compose-check")).toHaveText("Ny Venn is now in Personal");
    await expect(row(c, "Ny Venn")).toBeVisible();
    await expect(row(page, "Ny Venn")).toBeVisible();
    expect((await lalia.api({ cmd: "contact_for_address", args: { address: "ny@example.com" } })).contact.display_name).toBe("Ny Venn");
    await blocks(c, "cc").nth(1).click({ button: "right" });
    await menu.getByRole("menuitem", { name: "Remove" }).click();
    await expect(blocks(c, "cc")).toHaveCount(1);
    await blocks(c, "to").getByRole("button", { name: "Remove kari@example.org" }).click();
    await expect(blocks(c, "to")).toHaveCount(0);

    // In a narrow window it covers the message, until Done.
    await c.setViewportSize({ width: 420, height: 700 });
    expect((await c.getByRole("complementary", { name: "Address book" }).boundingBox())?.width).toBe(420);
    await expect(c.getByText("2 recipients in the message")).toBeVisible();
    await who(row(c, "Kari")).dblclick();
    await expect(c.getByText("3 recipients in the message")).toBeVisible();
    await shot(c, "m11-book-over");
    await button(c, "Done").click();
    await expect.poll(() => addresses(c, "to")).toEqual(["kari@example.org"]);
    await expect(book(c)).toHaveCount(0);
    expect(await c.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(420);
    await shot(c, "m11-write-narrow");
  });

  test("many who would see each other: asked first, moved to Bcc, sent", async ({ page, lalia }) => {
    const { sink } = await people(lalia);
    await openApp(page, lalia);
    const c = await writing(page, () => button(page, "Write").first().click());
    const many = Array.from({ length: 12 }, (_, i) => `Person ${i} <p${i}@example.org>`);
    await input(c, "to").fill(many.slice(0, 8).join("; "));
    await input(c, "to").press("Enter");
    await expect(blocks(c, "to")).toHaveCount(8);
    // What is still typed counts when it is sent.
    await input(c, "cc").fill(many.slice(8).join(", "));
    await c.getByLabel("Subject").fill("Til alle");
    await button(c, "Send").click();
    const ask = c.getByRole("alertdialog", { name: "Many see each other" });
    await expect(ask).toContainText("12 people will see each other's addresses");
    await shot(c, "m11-ask-bcc");
    await button(ask, "Keep writing").click();
    await expect(ask).toHaveCount(0);
    expect(sink.delivered()).toEqual([]);
    await button(c, "Send").click();
    await button(ask, "Move all to Bcc").click();
    await expect(blocks(c, "bcc")).toHaveCount(12);
    await expect(blocks(c, "to")).toHaveCount(0);
    await clickToClose(c, button(c, "Send"));
    await expect(page.getByText("Sent to 12 recipients")).toBeVisible();
    await expect.poll(() => sink.delivered().length).toBe(1);

    // The user's own copy says who got it.
    await page.locator(".sidebar [data-view=sent]").click();
    await rows(page).first().click();
    const reader = page.getByTestId("reader");
    await expect(reader.locator("dt")).toHaveText(["From", "Bcc", "Date", "Where", "Box"]);
    await expect(reader.locator("dd").nth(1)).toContainText("Person 11 <p11@example.org>");

    // As it is, when the user says so.
    const again = await writing(page, () => button(page, "Write").first().click());
    await input(again, "to").fill(many.join(", "));
    await button(again, "Send").click();
    await clickToClose(again, button(again.getByRole("alertdialog"), "Send as it is"));
    await expect.poll(() => sink.delivered().length).toBe(2);
  });

  test("the account last used with them is chosen, until the user chooses", async ({ page, lalia }) => {
    const { sink, acc } = await people(lalia);
    const work = await account(lalia, sink.port, "Work", "me@work.example.org");
    const send = (from: string, to: string) => lalia.api({ cmd: "send", args: { draft: { account: from, to: [{ address: to }], subject: "x", text: "x" } } });
    await send(work, "kari@example.org");
    await send(acc, "bo@example.net");
    await openApp(page, lalia);
    const c = await writing(page, () => who(row(page, "Kari")).dblclick());
    const from = c.getByLabel("From");
    await expect(from).toHaveValue(work);
    await expect(c.getByText("The account you last wrote to them from")).toBeVisible();
    // Bo instead of Kari: the usual account again.
    await blocks(c, "to").getByRole("button").click();
    await input(c, "to").fill("bo@example.net");
    await input(c, "to").press("Enter");
    await expect(from).toHaveValue(acc);
    // Chosen by the user, it stays.
    await from.selectOption(work);
    await input(c, "cc").fill("bo2@example.net");
    await c.getByLabel("Subject").focus();
    await expect(blocks(c, "cc")).toHaveCount(1);
    await expect(from).toHaveValue(work);
    await expect(c.getByText("The account you last wrote to them from")).toHaveCount(0);
  });
});

test.describe("addresses in mail", () => {
  test.use({ fresh: true, permissions: ["clipboard-read", "clipboard-write"] });

  test("the menu in the reader and in the list", async ({ page, lalia }) => {
    await people(lalia);
    const mbox = writeMbox(lalia.dataDir, "m.mbox", [
      `From: Ola Nord <ola@example.org>\nTo: ${ME}, Per <per@example.org>\nCc: anna@example.org\nSubject: Dugnad\nMessage-ID: <1@x>\nDate: Sat, 05 Dec 2026 10:00:00 +0000\n\nHei\n`,
      `From: Siri <siri@example.org>\nReply-To: Siri hjemme <siri@home.example.org>\nTo: ${ME}\nSubject: Kaffe\nMessage-ID: <2@x>\nDate: Fri, 04 Dec 2026 10:00:00 +0000\n\nHei\n`,
    ]);
    await lalia.api({ cmd: "import", args: { path: mbox } });
    await openApp(page, lalia);
    await rows(page).first().click();
    const reader = page.getByTestId("reader");
    const ola = reader.getByRole("button", { name: "Ola Nord <ola@example.org>" });

    await ola.click();
    const menu = page.getByRole("menu", { name: /^For Ola Nord/ });
    await shot(page, "m11-reader-menu");
    let c = await writing(page, () => menu.getByRole("menuitem", { name: "Write to everyone in this mail" }).click());
    await expect.poll(() => addresses(c, "to")).toEqual(["ola@example.org", "per@example.org", "anna@example.org"]);
    await expect(c.getByLabel("Subject")).toHaveValue("");
    // Dragged from the reader.
    await dragAcross(reader.getByRole("button", { name: "Per <per@example.org>" }), field(c, "cc"));
    await expect(blocks(c, "cc")).toHaveCount(0);
    await blocks(c, "to").nth(1).getByRole("button").click();
    await dragAcross(reader.getByRole("button", { name: "Per <per@example.org>" }), field(c, "cc"));
    await expect(blocks(c, "cc")).toHaveText([/Per\s*per@example\.org/]);
    await c.close();

    await ola.click();
    await menu.getByRole("menuitem", { name: "Copy", exact: true }).click();
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("Ola Nord <ola@example.org>");
    // To Personal, with the name from the mail; then the menu knows them.
    await ola.click();
    await menu.getByRole("menuitem", { name: "Add to Personal…" }).click();
    const editor = page.getByTestId("contact-editor");
    await expect(editor.getByLabel("Contact name")).toHaveValue("Ola Nord");
    await editor.getByRole("button", { name: "Save contact" }).click();
    await expect(page.getByLabel("Address book").getByText("Contacts (4)")).toBeVisible();
    await page.keyboard.press("Escape");
    await ola.click();
    await expect(menu.getByRole("menuitem", { name: "Edit…" })).toBeVisible();
    await menu.getByRole("menuitem", { name: "Make a filter…" }).click();
    await expect(page.getByTestId("filter-dialog").getByLabel("Query")).toHaveValue("from:ola@example.org");
    await page.keyboard.press("Escape");

    // In the list: the sender, and the senders of several.
    await rows(page).nth(1).click({ button: "right" });
    c = await writing(page, () => page.getByRole("menuitem", { name: "Write", exact: true }).click());
    await expect.poll(() => addresses(c, "to")).toEqual(["siri@example.org"]);
    await c.close();
    await rows(page).first().click();
    await rows(page).nth(1).click({ modifiers: ["ControlOrMeta"] });
    await rows(page).nth(1).click({ button: "right" });
    c = await writing(page, () => page.getByRole("menuitem", { name: "Write to the senders of 2 messages" }).click());
    await expect.poll(() => addresses(c, "to")).toEqual(["ola@example.org", "siri@home.example.org"]);
    await c.close();
    await rows(page).nth(1).click({ button: "right" });
    await page.getByRole("menuitem", { name: "Show messages" }).click();
    await expect(listStatus(page)).toHaveText("1 message");
    expect(await count(lalia, "", { people: ["siri@example.org"] })).toBe(1);
  });
});
