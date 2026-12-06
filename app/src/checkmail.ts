// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Checking mail: what a check brought, in words, and the automatic checks
// while the app is open. The core decides which accounts are due and which
// new mail is worth announcing; this asks, and shows the answer.

import { useEffect, useRef } from "react";

import { ask, inTauri } from "./api";
import type { NewMailMessage } from "./generated/NewMailMessage";
import type { SyncOutcome } from "./generated/SyncOutcome";
import { useStore } from "./store";
import { plural } from "./util";

/** How often the core is asked whether a check is due. */
const TICK_MS = 30_000;

export interface CheckSummary {
  /** Messages not known before. */
  fresh: number;
  /** Something the lists show has changed. */
  changed: boolean;
  failed: SyncOutcome[];
  deviceError?: string;
  /** Changes from the user's other devices. */
  received: number;
  /** New mail to announce. */
  announce: { count: number; messages: NewMailMessage[] };
}

export function summarize(out: SyncOutcome[]): CheckSummary {
  const sum: CheckSummary = { fresh: 0, changed: false, failed: [], received: 0, announce: { count: 0, messages: [] } };
  for (const o of out) {
    if (o.error) sum.failed.push(o);
    const r = o.report;
    if (!r) continue;
    sum.fresh += r.new_messages;
    sum.received += r.device_sync?.received ?? 0;
    sum.deviceError ??= r.device_sync_error ?? undefined;
    sum.announce.count += r.new_mail.count;
    sum.announce.messages.push(...r.new_mail.messages);
    if (r.new_messages + r.linked + r.removed_locations + r.flag_updates + r.trashed + r.restored + r.ops_done + r.ops_failed + (r.device_sync?.received ?? 0) > 0) sum.changed = true;
  }
  return sum;
}

/** New mail as a notification: who and what for one message, a count and the first few for more. */
export function newMailText(n: CheckSummary["announce"]): { title: string; body: string } {
  const [first] = n.messages;
  if (n.count === 1 && first) return { title: first.from || "New mail", body: first.subject || "(no subject)" };
  const shown = n.messages.slice(0, 3);
  const lines = shown.map((m) => `${m.from}: ${m.subject || "(no subject)"}`);
  if (n.count > shown.length) lines.push(`and ${n.count - shown.length} more`);
  return { title: plural(n.count, "new message"), body: lines.join("\n") };
}

/** Show a desktop notification. False where there is none (a browser, Android): the caller shows a notice in the window. */
export async function announce(title: string, body: string): Promise<boolean> {
  if (!inTauri) return false;
  try {
    const { invoke } = await import("@tauri-apps/api/core");
    return await invoke<boolean>("notify", { title, body });
  } catch {
    return false;
  }
}

// The check at start is made once, also when React mounts twice (StrictMode).
let started = false;

/** Check the accounts that are due, now and then while the app is open. */
export function useAutoCheck() {
  const store = useStore();
  const s = useRef(store);
  s.current = store;
  useEffect(() => {
    let busy = false;
    // Accounts whose last automatic check failed: told once, not every turn.
    const failing = new Set<string>();
    const run = async () => {
      if (busy) return;
      busy = true;
      const startup = !started;
      started = true;
      try {
        const out = await ask({ cmd: "sync_due", args: { startup } }, "sync");
        const sum = summarize(out);
        for (const o of out) {
          if (!o.error) failing.delete(o.account_id);
          else if (!failing.has(o.account_id)) {
            failing.add(o.account_id);
            const name = s.current.accounts.find((a) => a.id === o.account_id)?.name ?? "an account";
            s.current.notify(`Could not check mail for ${name}: ${o.error.message}`, { error: true });
          }
        }
        if (sum.changed) s.current.refresh();
        if (sum.announce.count > 0) {
          const { title, body } = newMailText(sum.announce);
          if (!(await announce(title, body))) s.current.notify(sum.announce.count === 1 ? `New mail from ${title}: ${body}` : `${title}: ${body.split("\n").join("; ")}`);
        }
      } catch {
        // The core could not be asked; the next turn tries again.
      } finally {
        busy = false;
      }
    };
    void run();
    const t = window.setInterval(() => void run(), TICK_MS);
    return () => window.clearInterval(t);
  }, []);
}
