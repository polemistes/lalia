// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// People on their way from the address books into mail: copied, dragged and
// dropped. Which addresses a selection gives, and how a list of them is
// written, is decided in the core.

import { ask } from "./api";
import type { PeopleRecipients } from "./generated/PeopleRecipients";
import type { Recipient } from "./generated/Recipient";

/** The recipients in a drag from Lalia itself. Other programs get text. */
const KIND = "application/x-lalia-recipients";

/** Addresses and ids of contacts and groups, as recipients and as text. */
export function recipientsOf(people: string[], recipients: Recipient[] = []): Promise<PeopleRecipients> {
  return ask({ cmd: "recipients_of", args: { people, recipients } }, "people_recipients");
}

/**
 * Fill a drag. Text, and never a list of links: Tauri takes that for files.
 * Several people are shown as their number while they are dragged.
 */
export function dragPeople(e: React.DragEvent, r: PeopleRecipients) {
  const d = e.dataTransfer;
  d.setData("text/plain", r.text);
  d.setData(KIND, JSON.stringify(r.recipients));
  d.effectAllowed = "copyMove";
  const first = r.recipients[0];
  const el = document.createElement("div");
  el.className = "drag-image";
  el.textContent = r.recipients.length === 1 ? first.name || first.address : `${r.recipients.length} people`;
  document.body.append(el);
  d.setDragImage(el, -8, -8);
  window.setTimeout(() => el.remove());
}

/** What a drag gives when the core has not answered yet: the address alone as text. */
export function plainly(r: Recipient): PeopleRecipients {
  return { recipients: [r], text: r.address, addresses: r.address, without_address: 0 };
}

/** Whether a drag may hold people: from Lalia, or text from anywhere. */
export function mayHoldPeople(d: DataTransfer): boolean {
  return !d.types.includes("Files") && (d.types.includes(KIND) || d.types.includes("text/plain"));
}

/** What was dropped: people from Lalia, or text to be read. */
export function droppedPeople(d: DataTransfer): Recipient[] | string {
  try {
    const list: unknown = JSON.parse(d.getData(KIND));
    if (Array.isArray(list)) return list.map((r: Recipient) => ({ name: String(r.name ?? ""), address: String(r.address ?? "") }));
  } catch {
    // Not from Lalia.
  }
  return d.getData("text/plain");
}

/**
 * Put text on the clipboard. Through a selected field and the browser's own
 * copy command, which works at once and everywhere the app runs; the newer
 * way is not allowed in every web view.
 */
export async function copyText(text: string): Promise<void> {
  const back = document.activeElement as HTMLElement | null;
  const el = document.createElement("textarea");
  el.value = text;
  el.style.cssText = "position:fixed;left:-9999px;top:0";
  el.setAttribute("aria-hidden", "true");
  document.body.append(el);
  el.select();
  const done = document.execCommand("copy");
  el.remove();
  back?.focus?.({ preventScroll: true });
  if (!done) await navigator.clipboard.writeText(text);
}
