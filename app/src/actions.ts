// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Actions on messages that more than one part of the window offers.

import { ask } from "./api";
import type { BulkAction } from "./generated/BulkAction";
import { EVERYTHING, type useStore } from "./store";
import { idsQuery } from "./util";

type Store = ReturnType<typeof useStore>;

/** Do something to these messages at once, with an Undo in the notice. */
export async function act(s: Store, ids: number[], action: BulkAction, done: (changed: number) => string): Promise<boolean> {
  const r = await s.attempt(() => ask({ cmd: "bulk", args: { action, query: idsQuery(ids), scope: EVERYTHING, dry_run: false } }, "bulk"));
  if (!r) return false;
  if (r.action_id !== null) {
    const id = r.action_id;
    s.notify(done(r.changed), {
      undo: async () => {
        await ask({ cmd: "undo_bulk", args: { action_id: id } }, "bulk");
        s.refresh();
      },
    });
  }
  s.refresh();
  return true;
}
