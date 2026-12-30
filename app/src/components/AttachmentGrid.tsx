// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useRef, useState } from "react";

import { ask, thumbUrl } from "../api";
import type { AttachmentRow } from "../generated/AttachmentRow";
import { useResults } from "../results";
import { useStore, type ViewerItem } from "../store";
import { formatSize, plural, shortDate } from "../util";
import { SortSelect } from "./Sort";

const TILE_W = 168;
const TILE_H = 204;

function extension(name: string, mime: string): string {
  const m = /\.([a-z0-9]{1,5})$/i.exec(name);
  return (m ? m[1] : mime.split("/")[1] ?? "file").toUpperCase().slice(0, 5);
}

const THUMBABLE = /^image\/(png|jpeg|gif|webp|bmp|tiff)$/;

function Thumb({ a }: { a: AttachmentRow }) {
  const [name, setName] = useState<string | null>(a.thumbnail);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let live = true;
    if (!name && !failed && THUMBABLE.test(a.mime_type)) {
      ask({ cmd: "ensure_thumbnail", args: { id: a.id } }, "thumbnail")
        .then((t) => live && (t.name ? setName(t.name) : setFailed(true)))
        .catch(() => live && setFailed(true));
    }
    return () => {
      live = false;
    };
  }, [a.id, a.mime_type, name, failed]);
  if (name && !failed) return <img src={thumbUrl(name)} alt="" loading="lazy" onError={() => setFailed(true)} />;
  return <span className={`type-icon type-${a.mime_type.split("/")[0]}`}>{extension(a.filename, a.mime_type)}</span>;
}

/** Attachments as a thumbnail grid, in groups (workflows 11-13). */
export function AttachmentGrid({ query, grouping, filterForMail }: { query: string | null; grouping: string | null; filterForMail: string }) {
  const { scope, version, open, setCurrent } = useStore();
  const res = useResults<AttachmentRow>(query, scope, "attachments", version);
  const scroller = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(800);
  useEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setWidth(el.clientWidth));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const perRow = Math.max(1, Math.floor((width - 16) / TILE_W));

  // Rows of tiles; a new group starts a new row with a heading.
  // Recomputed each render: pages arrive over time.
  const layout = (() => {
    const rows: { start: number; end: number; head: string | null }[] = [];
    let i = 0;
    let prev: string | null | undefined = undefined;
    while (i < res.total) {
      const r = res.row(i);
      const g = r?.group ?? null;
      const grouped = grouping && grouping !== "none";
      const head = grouped && r && g !== prev ? (g ?? "") : null;
      let end = i + 1;
      while (end < res.total && end - i < perRow) {
        const n = res.row(end);
        if (grouped && n && (n.group ?? null) !== g) break;
        end++;
      }
      rows.push({ start: i, end, head });
      if (r) prev = g;
      i = end;
    }
    return rows;
  })();

  const v = useVirtualizer({
    count: layout.length,
    getScrollElement: () => scroller.current,
    estimateSize: (i) => TILE_H + (layout[i]?.head !== null ? 34 : 0),
    overscan: 4,
  });
  const items = v.getVirtualItems();
  const firstRow = layout[items[0]?.index ?? 0];
  const lastRow = layout[items[items.length - 1]?.index ?? 0];
  useEffect(() => {
    if (firstRow && lastRow) res.want(firstRow.start, lastRow.end + perRow * 4);
  }, [firstRow, lastRow, res, perRow]);
  useEffect(() => v.measure(), [layout.length, res.loading, v]);

  const openViewer = (index: number) => {
    const items: ViewerItem[] = [];
    let at = 0;
    for (let i = 0; i < res.total; i++) {
      const r = res.row(i);
      if (!r) continue;
      if (i === index) at = items.length;
      items.push({ id: r.id, filename: r.filename, mime_type: r.mime_type, size: r.size, message_id: r.message_id });
    }
    open({ kind: "viewer", items, index: at });
  };
  const counts = new Map(res.groups.map((g) => [g.key, g.count]));

  return (
    <div className="grid-wrap" data-testid="attachment-grid">
      <div className="list-top">
        <div className="list-status">
          {res.error ? <span className="error">{res.error}</span> : plural(res.total, "attachment")}
          {res.total > 0 && (
            <button className="link" onClick={() => open({ kind: "bulk", query: filterForMail, scope, label: "mail with these attachments" })}>
              Act on the mail with these attachments…
            </button>
          )}
        </div>
        <SortSelect target="attachments" grouped={!!grouping && grouping !== "none"} />
      </div>
      <div className="scroller" ref={scroller}>
        {res.total === 0 && !res.loading && <div className="empty">No attachments here.</div>}
        <div style={{ height: v.getTotalSize(), position: "relative" }}>
          {items.map((it) => {
            const row = layout[it.index];
            if (!row) return null;
            const tiles = [];
            for (let i = row.start; i < row.end; i++) tiles.push(i);
            return (
              <div key={it.key} data-index={it.index} ref={v.measureElement} className="vrow" style={{ transform: `translateY(${it.start}px)` }}>
                {row.head !== null && (
                  <div className="group-head">
                    <span>{row.head || "(none)"}</span>
                    <span className="count">{counts.get(row.head) ?? ""}</span>
                  </div>
                )}
                <div className="tiles">
                  {tiles.map((i) => {
                    const a = res.row(i);
                    if (!a) return <div key={i} className="tile placeholder" />;
                    return (
                      <figure key={a.id} className="tile" data-attachment={a.id} title={`${a.filename}\n${a.subject}`}>
                        <button className="thumb" onClick={() => openViewer(i)} aria-label={`View ${a.filename || "attachment"}`}>
                          <Thumb a={a} />
                          {a.copies > 1 && <span className="copies" title={`The same file is in ${a.copies} messages`}>×{a.copies}</span>}
                        </button>
                        <figcaption>
                          <span className="name">{a.filename || "(no name)"}</span>
                          <span className="meta">
                            {formatSize(a.size)} · {shortDate(a.date)}
                          </span>
                          <button className="link meta" onClick={() => setCurrent(a.message_id)} title={a.subject}>
                            {a.from_name || a.from_addr}
                          </button>
                        </figcaption>
                      </figure>
                    );
                  })}
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
