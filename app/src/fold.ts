// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Small choices about the left pane that are remembered on this device:
// which sections are folded, which address book is shown.

import { useCallback, useState } from "react";

/** State kept in `localStorage` under `lalia.<key>`. */
export function useRemembered<T extends string | boolean>(key: string, initial: T): [T, (v: T) => void] {
  const name = `lalia.${key}`;
  const [value, setValue] = useState<T>(() => {
    try {
      const v: unknown = JSON.parse(localStorage.getItem(name) ?? "null");
      return typeof v === typeof initial ? (v as T) : initial;
    } catch {
      return initial;
    }
  });
  const set = useCallback(
    (v: T) => {
      setValue(v);
      localStorage.setItem(name, JSON.stringify(v));
    },
    [name],
  );
  return [value, set];
}
