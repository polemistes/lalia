// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Windows of the app. On the desktop each message is written in a window of
// its own: the same page, told by its address what to write. A phone has no
// windows, so there the message is written over the list.
//
// In the app the windows talk through Tauri's events; in a browser (the dev
// bridge) through a BroadcastChannel.

import { inTauri } from "./api";
import type { Recipient } from "./generated/Recipient";
import type { ReplyKind } from "./generated/ReplyKind";

export type ComposeRequest =
  | { kind: "new"; to?: Recipient[]; cc?: Recipient[]; bcc?: Recipient[] }
  /** What a mail link (`mailto:`) asks for. */
  | { kind: "mailto"; link: string }
  | { kind: ReplyKind; message: number };

/** Phone layout: one pane at a time, the sidebar as a drawer. */
export const PHONE = "(max-width: 720px)";

export const isMobile = /Android|iPhone|iPad/.test(navigator.userAgent);

const MARK = "#compose=";
const SENT = "mail-sent";
const PEOPLE = "people-changed";
const SKIN = "skin-changed";

/** Open a window to write in. False when there are no windows to open. */
export async function openComposeWindow(request: ComposeRequest): Promise<boolean> {
  const address = encodeURIComponent(JSON.stringify(request));
  if (inTauri) {
    // The app's window can be narrow and still be on a desktop.
    if (isMobile) return false;
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("open_compose", { request: address });
    return true;
  }
  if (window.matchMedia(PHONE).matches) return false;
  return window.open(`${window.location.pathname}${MARK}${address}`, "_blank", "popup,width=780,height=720") !== null;
}

/** What this window was opened to write, or null in the main window. */
export function composeRequest(): ComposeRequest | null {
  const h = window.location.hash;
  return h.startsWith(MARK) ? (JSON.parse(decodeURIComponent(h.slice(MARK.length))) as ComposeRequest) : null;
}

/** Tell every window of the app something. */
async function announce(what: string, payload: unknown): Promise<void> {
  if (inTauri) {
    const { emit } = await import("@tauri-apps/api/event");
    await emit(what, payload);
  } else {
    const c = new BroadcastChannel(what);
    c.postMessage(payload);
    c.close();
  }
}

/** Be told what other windows announce. Returns how to stop. */
function onAnnounced<T>(what: string, then: (payload: T) => void): () => void {
  if (inTauri) {
    const off = import("@tauri-apps/api/event").then(({ listen }) => listen<T>(what, (e) => then(e.payload)));
    return () => void off.then((f) => f());
  }
  const c = new BroadcastChannel(what);
  c.onmessage = (e: MessageEvent<T>) => then(e.data);
  return () => c.close();
}

/** Tell the main window that a message was sent. */
export const announceSent = (recipients: number) => announce(SENT, { recipients });
/** Be told when a message was sent from another window. */
export const onSent = (then: (recipients: number) => void) => onAnnounced<{ recipients: number }>(SENT, (p) => then(p.recipients));

/** The address books were changed in this window: the others show them again. */
export const announcePeople = () => announce(PEOPLE, {});
export const onPeople = (then: () => void) => onAnnounced(PEOPLE, then);

/** Another skin was chosen: the other windows put it on too. */
export const announceSkin = () => announce(SKIN, {});
export const onSkin = (then: () => void) => onAnnounced(SKIN, then);

export async function closeThisWindow(): Promise<void> {
  if (inTauri) {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    await getCurrentWindow().destroy();
  } else window.close();
}

/**
 * When the user closes this window: `mayClose` says whether it may close at
 * once; if not, it stays open and has to ask. Returns how to stop.
 */
export function onCloseAsked(mayClose: () => boolean): () => void {
  if (inTauri) {
    const off = import("@tauri-apps/api/window").then(({ getCurrentWindow }) =>
      getCurrentWindow().onCloseRequested((e) => {
        if (!mayClose()) e.preventDefault();
      }),
    );
    return () => void off.then((f) => f());
  }
  const ask = (e: BeforeUnloadEvent) => {
    if (!mayClose()) e.preventDefault();
  };
  window.addEventListener("beforeunload", ask);
  return () => window.removeEventListener("beforeunload", ask);
}

/**
 * The shell takes the files that are dropped and gives their paths: on
 * Linux only. Elsewhere, and in a browser, the page gets them itself.
 */
export const shellTakesFiles = inTauri && !isMobile && navigator.userAgent.includes("Linux");

/**
 * Files dragged from other programs over this window, where the shell
 * takes them. Links come the same way; the mail links among them go to
 * `mailLink`. Returns how to stop.
 */
export function onFilesDragged(over: (yes: boolean) => void, dropped: (paths: string[]) => void, mailLink: (link: string) => void): () => void {
  if (!shellTakesFiles) return () => {};
  const isLink = (p: string) => /^[a-z][a-z0-9+.-]+:/i.test(p);
  const off = import("@tauri-apps/api/webview").then(({ getCurrentWebview }) =>
    getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (payload.type === "enter") over(payload.paths.some((p) => !isLink(p)));
      else if (payload.type === "leave") over(false);
      else if (payload.type === "drop") {
        over(false);
        const files = payload.paths.filter((p) => !isLink(p));
        if (files.length) dropped(files);
        for (const p of payload.paths) if (/^mailto:/i.test(p)) mailLink(p);
      }
    }),
  );
  return () => void off.then((f) => f());
}

/** A file dropped where nothing takes it must not be opened in the place of the app. */
export function refuseStrayFiles() {
  for (const kind of ["dragover", "drop"] as const) {
    window.addEventListener(kind, (e) => {
      if (!e.dataTransfer?.types.includes("Files") || e.defaultPrevented) return;
      e.preventDefault();
      e.dataTransfer.dropEffect = "none";
    });
  }
}

/**
 * Mail links the user has opened, in a message or in another program:
 * those that waited for this page to load, and the ones that come. Returns
 * how to stop.
 */
export function onMailLinks(then: (links: string[]) => void): () => void {
  if (!inTauri) return () => {};
  const take = async () => {
    const { invoke } = await import("@tauri-apps/api/core");
    const links = await invoke<string[]>("take_links");
    if (links.length) then(links);
  };
  const off = import("@tauri-apps/api/event").then(async ({ listen }) => {
    const stop = await listen("mail-links", () => void take());
    // Those from before there was anyone to listen.
    void take();
    return stop;
  });
  return () => void off.then((f) => f());
}

/**
 * Whether mail links in other programs open in Lalia, or make them do so.
 * Null where the app cannot know: not on Linux, or not installed.
 */
export async function mailProgram(set = false): Promise<boolean | null> {
  if (!inTauri) return null;
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<boolean | null>("mail_program", { set });
}
