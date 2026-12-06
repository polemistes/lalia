// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// The sizes of the panes: the sidebar's width, and how much of the rest
// the list takes beside the reader or above it. They are kept in the
// settings (`ui.panes`), on this device.

import { useCallback, useState } from "react";

import { ask } from "./api";
import { useStore } from "./store";

export interface Panes {
  /** The sidebar's width, px. */
  sidebar: number;
  /** The list's share of the width when the reader is to the right; null: the usual size. */
  right: number | null;
  /** The list's share of the height when the reader is below; null: the usual size. */
  bottom: number | null;
}

export const DEFAULT_PANES: Panes = { sidebar: 230, right: null, bottom: null };

/** The least a pane is left with, px. */
export const MIN_SIDEBAR = 150;
export const MAX_SIDEBAR = 520;
export const MIN_LIST = { right: 220, bottom: 110 };
export const MIN_READER = { right: 260, bottom: 130 };

export const clamp = (v: number, lo: number, hi: number) => Math.min(Math.max(v, lo), Math.max(lo, hi));

function stored(ui: Record<string, unknown> | undefined): Partial<Panes> {
  const p = (ui?.panes ?? {}) as Record<string, unknown>;
  const out: Partial<Panes> = {};
  if (typeof p.sidebar === "number" && Number.isFinite(p.sidebar)) out.sidebar = clamp(p.sidebar, MIN_SIDEBAR, MAX_SIDEBAR);
  for (const k of ["right", "bottom"] as const) {
    const v = p[k];
    if (typeof v === "number" && v > 0 && v < 1) out[k] = v;
  }
  return out;
}

export function usePanes(): { panes: Panes; save: (patch: Partial<Panes>) => Promise<void> } {
  const s = useStore();
  // What was set in this session shows at once; the settings follow.
  const [local, setLocal] = useState<Partial<Panes>>({});
  const panes = { ...DEFAULT_PANES, ...stored(s.settings?.ui), ...local };
  const { settings, attempt, reloadMeta } = s;
  const save = useCallback(
    async (patch: Partial<Panes>) => {
      setLocal((l) => ({ ...l, ...patch }));
      if (!settings) return;
      const ui = { ...settings.ui, panes: { ...stored(settings.ui), ...patch } };
      await attempt(() => ask({ cmd: "save_settings", args: { ...settings, ui } }, "done"));
      await reloadMeta();
    },
    [settings, attempt, reloadMeta],
  );
  return { panes, save };
}
