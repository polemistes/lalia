// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Smoke test of a built Lalia app through WebDriver (PLAN.md section 8,
// M4): the app starts, shows its window, and lists the mail of a data
// directory filled from a generated mailbox. An address is hidden with the
// pointer, which its list's scrollbar must not be in the way of, and the
// watch over the servers answers when asked for its news. Two windows for
// writing are opened, and closed again. A mail link in a message opens
// another, and so does a second start of the app with a link, which ends.
//
//   node packaging/smoke/webdriver-smoke.mjs APP [LALIA_CLI] [SCREENSHOT.png]
//
// APP is the desktop app's executable (an installed /usr/bin/lalia-app, an
// AppImage, or target/release/lalia-app). With LALIA_CLI, 50 generated
// messages are imported first. Needs WebKitWebDriver (webkit2gtk-driver on
// Debian and Ubuntu) and a display; run it under xvfb-run on a server.
// Nothing outside a temporary directory is touched.

import { spawn, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [app, cli, shot] = process.argv.slice(2);
if (!app) {
  console.error("usage: webdriver-smoke.mjs APP [LALIA_CLI] [SCREENSHOT.png]");
  process.exit(2);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function freePort() {
  return new Promise((res) => {
    const s = createServer();
    s.listen(0, "127.0.0.1", () => {
      const { port } = s.address();
      s.close(() => res(port));
    });
  });
}

const dir = mkdtempSync(join(tmpdir(), "lalia-smoke-"));
const data = join(dir, "data");
let expected = 0;
if (cli) {
  const run = (args) => {
    const r = spawnSync(resolve(cli), args, { encoding: "utf8" });
    if (r.status !== 0) throw new Error(`lalia ${args.join(" ")}: ${r.stderr}`);
    return r.stdout;
  };
  run(["dev", "gen-mbox", "--count", "50", "--seed", "3", "--large-every", "0", "--out", join(dir, "m.mbox")]);
  // The newest message has a mail link, on its first line.
  writeFileSync(
    join(dir, "link.mbox"),
    `From - Sat Dec  5 10:00:00 2026\nFrom: Anna <anna@example.org>\nTo: me@example.org\nSubject: With a link\nMessage-ID: <link@example.org>\nDate: ${new Date().toUTCString()}\nMIME-Version: 1.0\nContent-Type: text/html; charset=utf-8\n\n<p style="margin:0;font-size:30px"><a href="mailto:Bo%20%3Cbo@example.net%3E?subject=From%20a%20link">write to Bo about this</a></p>\n\n`,
  );
  for (const f of ["m.mbox", "link.mbox"]) expected += JSON.parse(run(["--data-dir", data, "import", join(dir, f)])).imported;
  // In the skin that brings its own fonts, which this web view must take.
  run(["--data-dir", data, "settings", "set", "--skin", "amber"]);
}

const port = await freePort();
// TAURI_WEBVIEW_AUTOMATION lets WebKitWebDriver take over the app's web view.
// The app must not open on the user's desktop: no Wayland, only the X
// display it is given (xvfb-run's virtual one). Without a display, stop.
if (!process.env.DISPLAY) {
  console.error("no DISPLAY: run this under xvfb-run");
  process.exit(2);
}
const env = { ...process.env, TAURI_WEBVIEW_AUTOMATION: "true", LALIA_DATA_DIR: data, GDK_BACKEND: "x11" };
delete env.WAYLAND_DISPLAY;
// The web view keeps what the panes remember (localStorage) in the XDG
// directories, whatever LALIA_DATA_DIR is: not in the user's own.
for (const [name, sub] of [["XDG_DATA_HOME", "share"], ["XDG_CACHE_HOME", "cache"], ["XDG_CONFIG_HOME", "config"], ["XDG_STATE_HOME", "state"]]) {
  env[name] = join(dir, "home", sub);
  mkdirSync(env[name], { recursive: true });
}
const driver = spawn("WebKitWebDriver", [`--port=${port}`], {
  env,
  stdio: ["ignore", "inherit", "inherit"],
});
const base = `http://127.0.0.1:${port}`;

async function wd(method, path, body) {
  const r = await fetch(base + path, {
    method,
    headers: { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
    signal: AbortSignal.timeout(60_000),
  });
  const j = await r.json();
  if (!r.ok) throw new Error(`${method} ${path}: ${JSON.stringify(j.value ?? j)}`);
  return j.value;
}

async function until(what, f, ms = 30_000) {
  const end = Date.now() + ms;
  let last;
  while (Date.now() < end) {
    try {
      const v = await f();
      if (v) return v;
    } catch (e) {
      last = e;
    }
    await sleep(250);
  }
  throw new Error(`timed out waiting for ${what}${last ? `: ${last.message}` : ""}`);
}

let session;
let failed = false;
try {
  await until("WebKitWebDriver", async () => (await wd("GET", "/status")).ready !== false);
  const s = await wd("POST", "/session", {
    capabilities: { alwaysMatch: { "webkitgtk:browserOptions": { binary: resolve(app), args: [] } } },
  });
  session = s.sessionId;
  const find = async (css) => Object.values(await wd("POST", `/session/${session}/element`, { using: "css selector", value: css }))[0];
  const text = async (el) => wd("GET", `/session/${session}/element/${el}/text`);

  const inbox = await until("the sidebar", () => find(".sidebar [data-view=inbox]"));
  const title = await wd("GET", `/session/${session}/title`);
  if (title !== "Lalia") throw new Error(`window title is "${title}"`);
  // Not with text(): WebKitWebDriver leaves out names that the pane cuts
  // with an ellipsis when they are too long, also when they are not.
  const label = await wd("POST", `/session/${session}/execute/sync`, {
    script: "return document.querySelector('.sidebar [data-view=inbox]').innerText",
    args: [],
  });
  const shown = await wd("GET", `/session/${session}/element/${inbox}/displayed`);
  if (!shown || !label.includes("Inbox")) throw new Error("no Inbox in the sidebar");

  if (cli) {
    const worn = await until("the skin and its fonts", async () => {
      const [skin, behind, fonts] = await wd("POST", `/session/${session}/execute/sync`, {
        script: `return [document.documentElement.dataset.skin, getComputedStyle(document.documentElement).backgroundColor,
          [...document.fonts].filter((f) => f.status === "loaded").map((f) => f.family.replaceAll('"', ""))]`,
        args: [],
      });
      return ["Chakra Petch", "VT323"].every((f) => fonts.includes(f)) && [skin, behind];
    });
    if (worn.join(" ") !== "amber rgb(10, 7, 5)") throw new Error(`the skin is ${worn}`);
  }

  await wd("POST", `/session/${session}/element/${await find(".sidebar [data-view=all]")}/click`, {});
  const want = `${expected} message${expected === 1 ? "" : "s"}`;
  await until(`"${want}" in the list`, async () => (await text(await find("[data-testid=message-list] .list-status"))) === want);
  if (expected > 0) {
    await wd("POST", `/session/${session}/element/${await find("[data-testid=message-list] .msg")}/click`, {});
    await until("the reader", async () => (await text(await find("[data-testid=reader] h1, [data-testid=reader] h2"))).length > 0);
  }
  if (expected > 0) {
    // Hide an address with the pointer, at the right end of the button: this
    // web view's scrollbars float over the content unless they are styled,
    // and then the scrollbar takes the click. Chromium's do not.
    const js = (script) => wd("POST", `/session/${session}/execute/sync`, { script, args: [] });
    const addresses = () => js("return parseInt(document.querySelector('[data-testid=people-count]').innerText)");
    await js("document.querySelectorAll('.people-panel [role=tab]')[1].click()");
    const before = await until("the collected addresses", async () => (await find(".people-list .person-tools button")) && (await addresses()));
    const at = await js(`
      const b = [...document.querySelectorAll(".people-list .vrow:nth-child(2) .person-tools button")].at(-1);
      b.scrollIntoView({ block: "center" });
      const r = b.getBoundingClientRect();
      const list = document.querySelector(".people-list");
      return { x: r.x, right: r.right, y: r.y + r.height / 2, scrolls: list.scrollHeight > list.clientHeight };`);
    if (!at.scrolls) throw new Error("the address list is too short to have a scrollbar");
    const move = (x) => ({ type: "pointerMove", duration: 50, x: Math.round(x), y: Math.round(at.y), origin: "viewport" });
    const press = [move(at.x - 40), move(at.right - 4), { type: "pause", duration: 200 }, { type: "pointerDown", button: 0 }, { type: "pointerUp", button: 0 }];
    await wd("POST", `/session/${session}/actions`, { actions: [{ type: "pointer", id: "mouse", parameters: { pointerType: "mouse" }, actions: press }] });
    await until("the address to be hidden by its button", async () => (await addresses()) === before - 1, 10_000);
  }
  // Two messages written at once, each in a window of its own, which takes
  // its name from the subject and asks before it throws the text away.
  {
    const run = (script, ...args) => wd("POST", `/session/${session}/execute/sync`, { script, args });
    // The click comes after the script has answered: one that closes the
    // window would otherwise sometimes take the answer with it ("Could not
    // parse script result").
    const press = (name) => run("const b = [...document.querySelectorAll('button')].find((b) => b.textContent.trim() === arguments[0]); setTimeout(() => b.click(), 50); return b !== undefined;", name);
    const windows = () => wd("GET", `/session/${session}/window/handles`);
    const go = (handle) => wd("POST", `/session/${session}/window`, { handle });
    const [main] = await windows();
    for (const n of [2, 3]) {
      await press("Write");
      await until(`window ${n}`, async () => (await windows()).length === n);
    }
    for (const w of (await windows()).filter((h) => h !== main)) {
      await go(w);
      const subject = await until("the form", () => find(".compose-window input[aria-label=Subject]"));
      const name = `Smoke ${w}`;
      await wd("POST", `/session/${session}/element/${subject}/value`, { text: name });
      await until("the window's title", async () => (await run("return document.title")) === name);
    }
    for (const [i, w] of (await windows()).filter((h) => h !== main).entries()) {
      await go(w);
      await press("Discard");
      await until("the question before closing", () => find("[role=alertdialog]"));
      await press("Discard message");
      await until("the window to close", async () => (await windows()).length === 2 - i);
    }
    await go(main);
  }
  // Mail links: one in a message, clicked with the pointer, and one that
  // another start of the app brings.
  if (expected > 0) {
    const run = (script, ...args) => wd("POST", `/session/${session}/execute/sync`, { script, args });
    const windows = () => wd("GET", `/session/${session}/window/handles`);
    const go = (handle) => wd("POST", `/session/${session}/window`, { handle });
    const [main] = await windows();
    /** The one window for writing: who and what it is about; then it is closed. */
    const written = async () => {
      await until("a window to write in", async () => (await windows()).length === 2);
      await go((await windows()).find((h) => h !== main));
      await until("the recipient", () => find("[data-field=to] [data-address]"));
      const got = await run("return [document.querySelector('[data-field=to] [data-address]').dataset.address, document.querySelector('[aria-label=Subject]').value]");
      // Nothing was written in it, so it closes without a question.
      await run("const b = [...document.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Discard'); setTimeout(() => b.click(), 50)");
      await until("the window to close", async () => (await windows()).length === 1);
      await go(main);
      return got.join(" ");
    };
    await run("[...document.querySelectorAll('[data-testid=message-list] .msg')].find((m) => m.textContent.includes('With a link')).click()");
    // The mail is in the skin's style, with its font inside the frame.
    await until("the mail in the skin's style", () =>
      run(`const f = document.querySelector("[data-testid=reader] iframe.restyled");
        return f !== null && /font-family:"Chakra Petch";src:url\\(data:[^)]{20000}/.test(f.srcdoc) && !f.srcdoc.includes("margin:0;font-size:30px")`),
    );
    const at = await until("the message with a link", () =>
      run(`
        const h = document.querySelector("[data-testid=reader] h1");
        const f = document.querySelector("[data-testid=reader] iframe");
        if (!h || h.textContent !== "With a link" || !f) return null;
        const r = f.getBoundingClientRect();
        return { x: r.x + 60, y: r.y + 30 };`),
    );
    await sleep(500); // the frame draws its page
    const move = { type: "pointerMove", duration: 50, x: Math.round(at.x), y: Math.round(at.y), origin: "viewport" };
    await wd("POST", `/session/${session}/actions`, {
      actions: [{ type: "pointer", id: "mouse", parameters: { pointerType: "mouse" }, actions: [move, { type: "pause", duration: 200 }, { type: "pointerDown", button: 0 }, { type: "pointerUp", button: 0 }] }],
    });
    const clicked = await written();
    if (clicked !== "bo@example.net From a link") throw new Error(`the link in a message gave "${clicked}"`);

    for (const args of [["mailto:kari@example.org?subject=Started%20again"], []]) {
      const again = spawn(resolve(app), args, { env, stdio: ["ignore", "inherit", "inherit"] });
      const code = await Promise.race([new Promise((r) => again.on("exit", r)), sleep(60_000).then(() => "nothing")]);
      again.kill();
      if (code !== 0) throw new Error(`a second start of the app ended with ${code}`);
      if (!args.length) continue;
      const brought = await written();
      if (brought !== "kari@example.org Started again") throw new Error(`the second start gave "${brought}"`);
    }
    if ((await windows()).length !== 1) throw new Error("starting again opened a window");
  }
  // The watch over the servers is started in the app's own runtime by the
  // first who asks for its news, and says at once where the news begins.
  // There is no account, so no server is asked anything.
  const answer = await wd("POST", `/session/${session}/execute/async`, {
    script: `const done = arguments[arguments.length - 1];
      window.__TAURI_INTERNALS__.invoke("dispatch", { json: JSON.stringify({ cmd: "watch", args: {} }) }).then(done, (e) => done(JSON.stringify({ err: String(e) })));`,
    args: [],
  });
  if (JSON.parse(answer).ok?.type !== "watch") throw new Error(`the watch did not answer: ${answer}`);
  if (shot) writeFileSync(shot, Buffer.from(await wd("GET", `/session/${session}/screenshot`), "base64"));
  console.log(`smoke test passed: the app started, showed its window and ${want}`);
} catch (e) {
  failed = true;
  console.error(`smoke test failed: ${e.message}`);
  // What it looked like, as far as the app can still say.
  if (session) {
    const state = "return [document.title, document.querySelector('[data-testid=people-count]')?.innerText, document.querySelector('[data-testid=message-list] .list-status')?.innerText, [...document.querySelectorAll('.notice')].map((n) => n.innerText)]";
    console.error(JSON.stringify(await wd("POST", `/session/${session}/execute/sync`, { script: state, args: [] }).catch((e) => e.message)));
    if (shot) await wd("GET", `/session/${session}/screenshot`).then((png) => writeFileSync(shot, Buffer.from(png, "base64")), () => {});
  }
} finally {
  if (session) await wd("DELETE", `/session/${session}`).catch(() => {});
  driver.kill();
  await sleep(1000); // the web view writes its files until it has gone
  rmSync(dir, { recursive: true, force: true, maxRetries: 10 });
}
process.exit(failed ? 1 : 0);
