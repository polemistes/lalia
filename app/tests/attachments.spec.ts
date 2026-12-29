// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// M10: files in and out of mail, and writing in windows of their own. A
// browser has no file dialog that gives paths, so where the app opens one
// the page asks for the path in a prompt, which is answered here; files to
// attach go through the page's own chooser.

import { mkdirSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import type { Page } from "@playwright/test";

import { expect, openApp, rows, search, shot, test, writeMbox, writing, type Lalia } from "./fixtures";

const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

/** One mail with four files, one of them marked "inline" as Apple Mail does, and a logo shown in the text. */
async function mailWithFiles(l: Lalia): Promise<string> {
  const dir = mkdtempSync(join(tmpdir(), "lalia-files-"));
  const part = (type: string, name: string, body: string, how = "attachment", more = "") => `--b\nContent-Type: ${type}; name="${name}"\n${more}Content-Disposition: ${how}; filename="${name}"\n${body}`;
  const mbox = writeMbox(dir, "files.mbox", [
    [
      "From: Anna Berg <anna@example.org>",
      "To: me@example.org",
      "Subject: Papers for Monday",
      "Message-ID: <papers@example.org>",
      "Date: Fri, 04 Dec 2026 12:00:00 +0000",
      "MIME-Version: 1.0",
      'Content-Type: multipart/mixed; boundary="b"',
      "",
      "--b\nContent-Type: text/html; charset=utf-8\n",
      '<p>Here are the papers.</p><img src="cid:logo@x">',
      part("text/x-log", "Minutes, final (2).txt", "\nminutes"),
      part("application/pdf", "Scan.pdf", "\nnot really a pdf", "inline"),
      part("text/x-log", "notes.txt", "\nfirst"),
      part("text/x-log", "notes.txt", "\nsecond"),
      part("image/png", "logo.png", `Content-Transfer-Encoding: base64\n\n${PNG}`, "inline", "Content-ID: <logo@x>\n"),
      "--b--",
      "",
    ].join("\n"),
  ]);
  await l.api({ cmd: "import", args: { path: mbox } });
  return dir;
}

/** Answer the next question for a path; returns what was asked. */
function answer(page: Page, path: string | null): Promise<{ title: string; filled: string }> {
  return new Promise((done) =>
    page.once("dialog", async (d) => {
      const asked = { title: d.message(), filled: d.defaultValue() };
      if (path === null) await d.dismiss();
      else await d.accept(path);
      done(asked);
    }),
  );
}

async function sendingAccount(l: Lalia) {
  const sink = await l.smtp();
  await l.api({
    cmd: "save_account",
    args: { name: "Me", email: "me@example.org", username: "me", password: "sink-password", auth_method: "password", smtp: { host: "127.0.0.1", port: sink.port, security: "none" } },
  });
  return sink;
}

/** The files of the newest mail sent from here. */
async function sentFiles(l: Lalia, subject: string): Promise<{ filename: string; size: number }[]> {
  const found = await l.api({ cmd: "search", args: { query: `from:me@example.org subject:"${subject}"`, target: "messages", limit: 1 } });
  const m = await l.api({ cmd: "read_message", args: { id: found.messages[0].id } });
  return m.attachments.map(({ filename, size }: { filename: string; size: number }) => ({ filename, size }));
}

test("every file of a mail is listed, and saved all together or one by one under its own name", async ({ page, lalia }) => {
  const dir = await mailWithFiles(lalia);
  const out = join(dir, "All of them");
  mkdirSync(out);
  await openApp(page, lalia);
  await search(page, "subject:papers");
  await rows(page).first().click();
  const bar = page.getByTestId("reader").getByLabel("Attachments", { exact: true });
  // The PDF marked "inline" is there; the logo the text shows is not.
  await expect(bar.locator(".att .name")).toHaveText(["Minutes, final (2).txt", "Scan.pdf", "notes.txt", "notes.txt"]);
  await expect(bar).toContainText("4 attachments");
  await shot(page, "m10-reader-attachments");

  // All in one folder.
  let asked = answer(page, out);
  await bar.getByRole("button", { name: "Save all…" }).click();
  expect((await asked).title).toBe("Save 4 attachments in this folder");
  await expect(page.locator(".notice")).toContainText(`Saved 4 attachments in ${out}`);
  expect(readdirSync(out).sort()).toEqual(["Minutes, final (2).txt", "Scan.pdf", "notes (2).txt", "notes.txt"]);
  expect(readFileSync(join(out, "notes.txt"), "utf8") + readFileSync(join(out, "notes (2).txt"), "utf8")).toBe("firstsecond");

  // One: the name is filled in, and the folder used last.
  const one = join(dir, "Minutes of Monday.txt");
  asked = answer(page, one);
  await bar.getByRole("button", { name: "Save Minutes, final (2).txt as…" }).click();
  expect((await asked).filled).toBe(join(out, "Minutes, final (2).txt"));
  await expect(page.locator(".notice", { hasText: one })).toBeVisible();
  expect(readFileSync(one, "utf8")).toBe("minutes");

  // Cancelled: nothing is saved, and nothing is said.
  asked = answer(page, null);
  await bar.getByRole("button", { name: "Save Scan.pdf as…" }).click();
  expect((await asked).filled).toBe(join(dir, "Scan.pdf"));
  expect(readdirSync(dir)).not.toContain("Scan.pdf");

  // The same from the viewer.
  await bar.getByRole("button", { name: /^Scan\.pdf/ }).click();
  const viewer = page.getByTestId("viewer");
  await expect(viewer).toContainText("2 of 4");
  const scan = join(dir, "Scan.pdf");
  asked = answer(page, scan);
  await viewer.getByRole("button", { name: "Save as…" }).click();
  expect((await asked).filled).toBe(scan);
  await expect(page.locator(".notice", { hasText: scan })).toBeVisible();
  expect(readFileSync(scan, "utf8")).toBe("not really a pdf");
  await expect(viewer.getByRole("button", { name: "Save all…" })).toBeVisible();
  await shot(page, "m10-viewer");
});

test("several files are attached at once, dropped and pasted, removed, and sent", async ({ page, lalia }) => {
  const sink = await sendingAccount(lalia);
  const dir = mkdtempSync(join(tmpdir(), "lalia-attach-"));
  const file = (name: string, size: number) => {
    writeFileSync(join(dir, name), "x".repeat(size));
    return join(dir, name);
  };
  const three = [file("Årsrapport 2026.pdf", 5000), file("bilde.jpg", 70_000), file("feil fil.txt", 10)];
  await openApp(page, lalia);
  const c = await writing(page, () => page.getByRole("button", { name: "Write", exact: true }).click());
  const listed = c.getByLabel("Attached files").locator(".name");

  // Three in one go.
  const chooser = c.waitForEvent("filechooser");
  await c.getByRole("button", { name: "Attach files…" }).click();
  expect((await chooser).isMultiple()).toBe(true);
  await (await chooser).setFiles(three);
  await expect(listed).toHaveText(["Årsrapport 2026.pdf", "bilde.jpg", "feil fil.txt"]);
  await expect(c.getByLabel("Attached files")).toContainText("3 files, 73 KB");

  // The wrong one goes; one is dropped on the message, one is pasted.
  await c.getByRole("button", { name: "Remove feil fil.txt" }).click();
  await expect(listed).toHaveCount(2);
  const give = (type: "drop" | "paste", name: string) =>
    c.locator(".compose").evaluate(
      (el, { type, name }) => {
        const d = new DataTransfer();
        d.items.add(new File(["dropped or pasted"], name));
        if (type === "drop") {
          el.dispatchEvent(new DragEvent("dragover", { dataTransfer: d, bubbles: true, cancelable: true }));
          el.dispatchEvent(new DragEvent("drop", { dataTransfer: d, bubbles: true, cancelable: true }));
        } else el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: d, bubbles: true, cancelable: true }));
      },
      { type, name },
    );
  await give("drop", "sluppet.csv");
  await expect(listed).toHaveCount(3);
  await give("paste", "image.png");
  await expect(listed).toHaveText(["Årsrapport 2026.pdf", "bilde.jpg", "sluppet.csv", "image.png"]);

  await c.getByLabel("To").fill("bo@example.net");
  await c.getByLabel("Subject").fill("Four files");
  await c.getByLabel("Message text").fill("Here they are.");
  await shot(c, "m10-compose");
  const closed = c.waitForEvent("close");
  await c.getByRole("button", { name: "Send" }).click();
  await closed;
  await expect(page.getByText("Sent to 1 recipient")).toBeVisible();
  await expect.poll(() => sink.delivered().length).toBe(1);
  expect(await sentFiles(lalia, "Four files")).toEqual([
    { filename: "Årsrapport 2026.pdf", size: 5000 },
    { filename: "bilde.jpg", size: 70_000 },
    { filename: "sluppet.csv", size: 17 },
    { filename: "image.png", size: 17 },
  ]);
});

test("a forwarded mail brings its files along, listed by name", async ({ page, lalia }) => {
  await sendingAccount(lalia);
  await mailWithFiles(lalia);
  await openApp(page, lalia);
  await search(page, "subject:papers");
  await rows(page).first().click();
  const c = await writing(page, () => page.getByTestId("reader").getByRole("button", { name: "Forward" }).click());
  await expect(c.getByLabel("Attached files").locator(".name")).toHaveText(["Minutes, final (2).txt", "Scan.pdf", "notes.txt", "notes.txt"]);
  // Nothing has been written yet, so it closes without a question.
  const closed = c.waitForEvent("close");
  await c.getByRole("button", { name: "Discard" }).click();
  await closed;
});

test("two messages are written at once, and none is lost without a question", async ({ page, lalia }) => {
  const sink = await sendingAccount(lalia);
  await openApp(page, lalia);
  const write = () => page.getByRole("button", { name: "Write", exact: true }).click();
  const first = await writing(page, write);
  const second = await writing(page, write);
  await expect(first).toHaveTitle("New message");
  await first.getByLabel("To").fill("bo@example.net");
  await first.getByLabel("Subject").fill("The first");
  await second.getByLabel("To").fill("kari@example.net");
  await second.getByLabel("Subject").fill("The second");
  await expect(first).toHaveTitle("The first");
  await expect(second).toHaveTitle("The second");
  // The main window is free meanwhile.
  await search(page, "has:attachment");
  await rows(page).first().click();
  await expect(page.getByTestId("reader")).toBeVisible();

  // Discard asks, and can be taken back.
  await first.getByRole("button", { name: "Discard" }).click();
  const ask = first.getByRole("alertdialog", { name: "Close without sending?" });
  await shot(first, "m10-ask-close");
  await ask.getByRole("button", { name: "Keep writing" }).click();
  await expect(first.getByLabel("Subject")).toHaveValue("The first");

  let closed = second.waitForEvent("close");
  await second.getByRole("button", { name: "Send" }).click();
  await closed;
  await expect.poll(() => sink.delivered().length).toBe(1);
  await expect(first.getByLabel("Subject")).toHaveValue("The first");

  // Closing the window from outside asks too.
  const question = first.waitForEvent("dialog");
  void first.close({ runBeforeUnload: true });
  expect((await question).type()).toBe("beforeunload");
  await (await question).dismiss();
  await first.getByRole("button", { name: /Discard|Keep writing/ }).first().click();
  closed = first.waitForEvent("close");
  const discard = first.getByRole("button", { name: "Discard message" });
  if (!(await discard.isVisible())) await first.getByRole("button", { name: "Discard", exact: true }).click();
  await discard.click();
  await closed;
  expect(sink.delivered().length).toBe(1);
});

test("what cannot be sent is said in the window, and what was written stays", async ({ page, lalia }) => {
  await sendingAccount(lalia);
  await openApp(page, lalia);
  const c = await writing(page, () => page.getByRole("button", { name: "Write", exact: true }).click());
  await c.getByLabel("Message text").fill("To nobody");
  await c.getByRole("button", { name: "Send" }).click();
  await expect(c.getByRole("alert")).toContainText("no recipients");
  await expect(c.getByLabel("Message text")).toHaveValue("To nobody");
});
