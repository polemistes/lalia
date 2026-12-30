// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Paged results for the virtualized lists: pages are loaded as they come
// into view.

import { useCallback, useEffect, useRef, useState } from "react";

import { ask } from "./api";
import type { AttachmentRow } from "./generated/AttachmentRow";
import type { GroupCount } from "./generated/GroupCount";
import type { MessageRow } from "./generated/MessageRow";
import type { Scope } from "./generated/Scope";
import type { SearchTarget } from "./generated/SearchTarget";

const PAGE = 200;

export interface Results<R> {
  total: number;
  groups: GroupCount[];
  loading: boolean;
  error: string | null;
  row: (i: number) => R | undefined;
  /** Ask for the rows in [from, to) to be loaded. */
  want: (from: number, to: number) => void;
  /** All loaded rows, in order (for keyboard movement and selection). */
  loaded: () => R[];
}

/** The query text sent to the core: grouping and sort, then the filter, where the user may have typed others: the last count. */
export function fullQuery(filter: string, group: string | null, sort: string | null): string {
  const parts: string[] = [];
  if (group && group !== "none") parts.push(`group:${group}`);
  if (sort) parts.push(`sort:${sort}`);
  parts.push(filter.trim());
  return parts.filter(Boolean).join(" ");
}

export function useResults<R extends MessageRow | AttachmentRow>(query: string | null, scope: Scope, target: SearchTarget, version: number): Results<R> {
  // Compared by what it says: the same scope may come as a new object.
  const only = JSON.stringify(scope);
  const [total, setTotal] = useState(0);
  const [groups, setGroups] = useState<GroupCount[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [, setTick] = useState(0);
  const pages = useRef(new Map<number, R[]>());
  // Pages loaded since the last change of query or version; older pages
  // are still shown while they load again, so nothing flickers.
  const fresh = useRef(new Set<number>());
  const pending = useRef(new Set<number>());
  const generation = useRef(0);
  const wanted = useRef<[number, number]>([0, 1]);

  const load = useCallback(
    async (page: number, gen: number) => {
      if (query === null || fresh.current.has(page) || pending.current.has(page)) return;
      pending.current.add(page);
      try {
        // Only the first page counts the total and the groups: on a lot of
        // mail, counting is most of the cost of a page.
        const r = await ask({ cmd: "search", args: { query, scope: JSON.parse(only) as Scope, target, offset: page * PAGE, limit: PAGE, counts: page === 0 } }, "search");
        if (gen !== generation.current) return;
        pages.current.set(page, (target === "attachments" ? r.attachments : r.messages) as R[]);
        fresh.current.add(page);
        if (page === 0) {
          if (r.total !== totalRef.current) {
            // The result changed size: older pages no longer line up.
            for (const k of [...pages.current.keys()]) if (!fresh.current.has(k)) pages.current.delete(k);
          }
          totalRef.current = r.total;
          setTotal(r.total);
          setGroups(r.groups);
        } else if (r.groups.length > 0) {
          // Grouped by thread, each page brings the counts of its threads.
          setGroups((old) => {
            const keys = new Set(r.groups.map((g) => g.key));
            return [...old.filter((g) => !keys.has(g.key)), ...r.groups];
          });
        }
        setError(null);
      } catch (e) {
        if (gen === generation.current) setError(e instanceof Error ? e.message : String(e));
      } finally {
        pending.current.delete(page);
        if (gen === generation.current) {
          setLoading(false);
          setTick((t) => t + 1);
        }
      }
    },
    [query, only, target],
  );
  const totalRef = useRef(0);

  // A new query starts from nothing.
  useEffect(() => {
    pages.current = new Map();
    totalRef.current = -1;
    wanted.current = [0, 1];
    setTotal(0);
    setGroups([]);
  }, [query, only, target]);

  useEffect(() => {
    generation.current += 1;
    fresh.current = new Set();
    pending.current = new Set();
    if (query === null) return;
    setLoading(true);
    const gen = generation.current;
    void load(0, gen).then(() => {
      const [a, b] = wanted.current;
      for (let p = Math.floor(a / PAGE); p <= Math.floor(Math.max(a, b - 1) / PAGE); p++) void load(p, gen);
    });
  }, [query, only, target, version, load]);

  const row = useCallback((i: number) => pages.current.get(Math.floor(i / PAGE))?.[i % PAGE], []);
  const want = useCallback(
    (from: number, to: number) => {
      wanted.current = [from, to];
      for (let p = Math.floor(from / PAGE); p <= Math.floor(Math.max(from, to - 1) / PAGE); p++) void load(p, generation.current);
    },
    [load],
  );
  const loaded = useCallback(() => {
    const out: R[] = [];
    const keys = [...pages.current.keys()].sort((a, b) => a - b);
    for (const k of keys) out.push(...(pages.current.get(k) ?? []));
    return out;
  }, []);
  return { total, groups, loading, error, row, want, loaded };
}
