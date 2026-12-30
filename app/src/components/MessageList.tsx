// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useMemo, useRef } from "react";

import type { MessageRow } from "../generated/MessageRow";
import { useResults } from "../results";
import { useStore } from "../store";
import { COLUMN_LABEL, COLUMN_SORT, formatSize, plural, shortDate, SORT_LABEL, type Column, type Layout } from "../util";
import { Icon, LocationBadge } from "./common";
import { SortSelect, useSort } from "./Sort";
import { menuAt } from "./Popup";
import { TagMarks } from "./tags";

export interface ListHandle {
  move: (delta: number) => void;
}

const sender = (m: MessageRow) => m.from_name || m.from_addr || "(no sender)";

function groupLabel(key: string, grouping: string | null, first?: MessageRow): string {
  if (grouping === "thread") return first?.subject || "(no subject)";
  if (key === "") return grouping === "box" ? "In no box" : grouping === "list" ? "Not from a list" : "(none)";
  return key;
}

function Cell({ col, m }: { col: Column; m: MessageRow }) {
  switch (col) {
    case "flags":
      return (
        <span className="flags">
          {!m.is_read && <span className="unread-dot on" role="img" aria-label="Unread" title="Unread" />}
          {m.is_flagged && <Icon name="flag" title="Flagged" size={13} />}
          {m.is_answered && <Icon name="reply" title="Answered" size={13} />}
        </span>
      );
    case "from":
      return <span title={m.from_addr}>{sender(m)}</span>;
    case "subject":
      return (
        <>
          <TagMarks ids={m.tags} /> <span>{m.subject || "(no subject)"}</span>
        </>
      );
    case "date":
      return <span>{shortDate(m.date)}</span>;
    case "size":
      return <span className="num">{formatSize(m.size)}</span>;
    case "location":
      return <LocationBadge state={m.location} />;
    case "attachments":
      return m.has_attachments ? <Icon name="clip" title="Has attachments" size={14} /> : null;
    case "list":
      return <span>{m.list_id ?? ""}</span>;
  }
}

// Fixed columns (flags, date, size, …) always fit; the text columns share
// what is left and shrink with an ellipsis, so the table fits a narrow pane.
const COL_WIDTH: Record<Column, string> = {
  flags: "40px",
  from: "minmax(70px, 1.2fr)",
  subject: "minmax(80px, 3fr)",
  date: "112px",
  size: "68px",
  location: "52px",
  attachments: "32px",
  list: "minmax(60px, 1fr)",
};

export function MessageList({ query, layout, grouping, handle }: { query: string | null; layout: Layout; grouping: string | null; handle: React.RefObject<ListHandle | null> }) {
  const { scope, version, selection, setSelection, current, setCurrent, seen, setPeopleMenu } = useStore();
  const res = useResults<MessageRow>(query, scope, "messages", version);
  const scroller = useRef<HTMLDivElement>(null);
  const anchor = useRef<number | null>(null);
  const counts = useMemo(() => new Map(res.groups.map((g) => [g.key, g.count])), [res.groups]);
  const mode = layout.mode;
  const rowH = mode === "list" ? (layout.density === "compact" ? 46 : 58) : layout.density === "compact" ? 26 : 32;

  const startsGroup = (i: number) => {
    if (!grouping || grouping === "none") return false;
    const r = res.row(i);
    if (!r) return false;
    if (i === 0) return true;
    const p = res.row(i - 1);
    return !!p && p.group !== r.group;
  };

  const v = useVirtualizer({
    count: res.total,
    getScrollElement: () => scroller.current,
    estimateSize: (i) => rowH + (startsGroup(i) ? 30 : 0),
    overscan: 12,
  });
  const items = v.getVirtualItems();
  const first = items[0]?.index ?? 0;
  const last = items[items.length - 1]?.index ?? 0;
  useEffect(() => {
    if (res.total > 0) res.want(first, last + 1);
  }, [first, last, res.total, res]);
  useEffect(() => {
    // Group headers change row heights once rows arrive.
    v.measure();
  }, [res.groups, v, res.loading]);

  const indexOf = (id: number) => {
    for (let i = 0; i < res.total; i++) {
      const r = res.row(i);
      if (r?.id === id) return i;
    }
    return -1;
  };

  const select = (i: number, e?: { shiftKey?: boolean; ctrlKey?: boolean; metaKey?: boolean }) => {
    const r = res.row(i);
    if (!r) return;
    if (e?.shiftKey && anchor.current !== null) {
      const [a, b] = [Math.min(anchor.current, i), Math.max(anchor.current, i)];
      const ids: number[] = [];
      for (let k = a; k <= b; k++) {
        const x = res.row(k);
        if (x) ids.push(x.id);
      }
      setSelection(ids);
      return;
    }
    anchor.current = i;
    if (e?.ctrlKey || e?.metaKey) {
      setSelection(selection.includes(r.id) ? selection.filter((x) => x !== r.id) : [...selection, r.id]);
      return;
    }
    setSelection([r.id]);
    setCurrent(r.id);
  };

  useEffect(() => {
    handle.current = {
      move: (delta: number) => {
        const at = current !== null ? indexOf(current) : -1;
        const next = Math.max(0, Math.min(res.total - 1, at + delta));
        if (res.row(next)) {
          select(next);
          v.scrollToIndex(next, { align: "auto" });
        }
      },
    };
  });

  const cols = layout.columns;
  const order = useSort("messages");
  const template = cols.map((c) => COL_WIDTH[c]).join(" ");

  return (
    <div className={`list list-${mode} density-${layout.density}`} data-testid="message-list">
      <div className="list-top">
        <div className="list-status" aria-live="polite">
          {res.error ? <span className="error">{res.error}</span> : res.loading && res.total === 0 ? "Loading…" : plural(res.total, "message")}
        </div>
        {mode !== "conversation" && <SortSelect target="messages" grouped={!!grouping && grouping !== "none"} />}
      </div>
      {mode === "table" && (
        <div className="table-head" style={{ gridTemplateColumns: template }} role="row">
          {cols.map((c) => {
            const by = COLUMN_SORT[c];
            if (!by)
              return (
                <span key={c} role="columnheader">
                  {c === "flags" ? "" : COLUMN_LABEL[c]}
                </span>
              );
            const on = by.includes(order.sort);
            const other = order.sort === by[0] ? by[1] : by[0];
            return (
              <span key={c} role="columnheader" aria-sort={!on ? "none" : order.sort.endsWith("-desc") ? "descending" : "ascending"}>
                <button className={on ? "active" : ""} onClick={() => order.choose(other)} title={`Sort: ${SORT_LABEL[other]}`} aria-label={COLUMN_LABEL[c]}>
                  <span className="cell">{c === "attachments" ? <Icon name="clip" size={12} /> : COLUMN_LABEL[c]}</span>
                </button>
              </span>
            );
          })}
        </div>
      )}
      <div className="scroller" ref={scroller} role="listbox" aria-label="Messages" aria-multiselectable="true" tabIndex={0}>
        {res.total === 0 && !res.loading && !res.error && <div className="empty">No mail here.</div>}
        <div style={{ height: v.getTotalSize(), position: "relative" }}>
          {items.map((it) => {
            const raw = res.row(it.index);
            const m = raw && !raw.is_read && seen.has(raw.id) ? { ...raw, is_read: true } : raw;
            const head = startsGroup(it.index);
            return (
              <div key={it.key} data-index={it.index} ref={v.measureElement} className="vrow" style={{ transform: `translateY(${it.start}px)` }}>
                {head && m && (
                  <div className="group-head" data-group={m.group ?? ""}>
                    <span>{groupLabel(m.group ?? "", grouping, m)}</span>
                    <span className="count">{counts.get(m.group ?? "") ?? ""}</span>
                  </div>
                )}
                {!m ? (
                  <div className="row-placeholder" style={{ height: rowH }} />
                ) : (
                  <div
                    role="option"
                    aria-selected={selection.includes(m.id)}
                    data-id={m.id}
                    className={`msg ${m.is_read ? "read" : "unread"} ${selection.includes(m.id) ? "selected" : ""} ${current === m.id ? "current" : ""} ${mode === "conversation" ? "in-thread" : ""}`}
                    style={mode === "table" ? { gridTemplateColumns: template, height: rowH } : { height: rowH }}
                    onClick={(e) => select(it.index, e)}
                    onContextMenu={(e) => {
                      if (!m.from_addr) return;
                      e.preventDefault();
                      // For the sender; and for all the senders, on one of several selected.
                      const several = selection.length > 1 && selection.includes(m.id);
                      setPeopleMenu({ at: menuAt(e), people: [m.from_addr], recipient: { name: m.from_name, address: m.from_addr }, label: sender(m), messages: several ? selection : [m.id] });
                    }}
                  >
                    {mode === "table" ? (
                      cols.map((c) => (
                        <span key={c} className={`cell cell-${c}`}>
                          <Cell col={c} m={m} />
                        </span>
                      ))
                    ) : (
                      <>
                        <div className="line1">
                          {m.is_read ? <span className="unread-dot" /> : <span className="unread-dot on" role="img" aria-label="Unread" title="Unread" />}
                          <span className="from">{sender(m)}</span>
                          <TagMarks ids={m.tags} />
                          {m.is_flagged && <Icon name="flag" title="Flagged" size={13} />}
                          {m.is_answered && <Icon name="reply" title="Answered" size={13} />}
                          {m.has_attachments && <Icon name="clip" title="Has attachments" size={13} />}
                          <LocationBadge state={m.location} />
                          <span className="date">{shortDate(m.date)}</span>
                        </div>
                        {mode === "list" && <div className="subject">{m.subject || "(no subject)"}</div>}
                      </>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
