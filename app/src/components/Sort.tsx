// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import type { SearchTarget } from "../generated/SearchTarget";
import { useStore } from "../store";
import { ATTACHMENT_SORTS, SORT_LABEL, SORTS, sortOf, withoutSort } from "../util";

/**
 * The order of what is shown, and how to choose another. The view keeps it;
 * a `sort:` typed in the search counts for more, until one is chosen here.
 */
export function useSort(target: SearchTarget): { sort: string; choose: (sort: string) => void } {
  const { view, saveView, search, setSearch } = useStore();
  return {
    sort: sortOf(view, target, search),
    choose: (sort) => {
      if (!view) return;
      setSearch(withoutSort(search));
      void saveView(view.target === target ? { ...view, sort } : { ...view, layout: { ...view.layout, other_sort: sort } });
    },
  };
}

/** The menu above the list. */
export function SortSelect({ target, grouped }: { target: SearchTarget; grouped: boolean }) {
  const { sort, choose } = useSort(target);
  const sorts = target === "attachments" ? ATTACHMENT_SORTS : SORTS;
  return (
    <label className="sort" title={grouped ? "The order within each group" : "The order of the list"}>
      Sort
      <select value={sort} onChange={(e) => choose(e.target.value)} aria-label="Sort by">
        {(sorts.includes(sort) ? sorts : [sort, ...sorts]).map((k) => (
          <option key={k} value={k}>
            {SORT_LABEL[k] ?? k}
          </option>
        ))}
      </select>
    </label>
  );
}
