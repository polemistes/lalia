// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import type { SearchTarget } from "./generated/SearchTarget";
import type { View } from "./generated/View";

/** Quote a value for the query language when it needs it. */
export function q(value: string): string {
  return /^[^\s"()]+$/.test(value) && !/^(OR|AND|NOT)$/i.test(value) ? value : `"${value.replace(/"/g, '\\"')}"`;
}

/** A query that selects exactly these messages. */
export function idsQuery(ids: number[]): string {
  return `id:${ids.join(",")}`;
}

/** Combine filter texts with AND; empty parts are left out. */
export function andQuery(...parts: (string | null | undefined)[]): string {
  const p = parts.map((x) => (x ?? "").trim()).filter(Boolean);
  if (p.length <= 1) return p[0] ?? "";
  return p.map((x) => `(${x})`).join(" ");
}

export function formatSize(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(n < 10240 ? 1 : 0)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

const dayFmt = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" });
const yearFmt = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short" });
const fullFmt = new Intl.DateTimeFormat(undefined, { year: "numeric", month: "short", day: "numeric" });
const longFmt = new Intl.DateTimeFormat(undefined, { dateStyle: "full", timeStyle: "short" });

/** A short date for lists: time today, day and month this year, else the full date. */
export function shortDate(unix: number): string {
  if (!unix) return "";
  const d = new Date(unix * 1000);
  const now = new Date();
  if (d.toDateString() === now.toDateString()) return dayFmt.format(d);
  if (d.getFullYear() === now.getFullYear()) return yearFmt.format(d);
  return fullFmt.format(d);
}

export function longDate(unix: number): string {
  return unix ? longFmt.format(new Date(unix * 1000)) : "";
}

export type Mode = "list" | "table" | "conversation" | "grid";
export type Column = "flags" | "from" | "subject" | "date" | "size" | "location" | "attachments" | "list";
export type HeaderField = "from" | "to" | "cc" | "date" | "subject" | "list" | "message_id" | "location" | "box" | "tags" | "all_headers";
export type ReaderPos = "right" | "bottom" | "off";

export interface Layout {
  mode: Mode;
  columns: Column[];
  header: HeaderField[];
  reader: ReaderPos;
  density: "compact" | "normal";
  /**
   * A view's own `sort` is for what it is a view of. This is the order of
   * the other: attachments, when mail is shown in the grid, or messages,
   * when a view of attachments is shown as a list.
   */
  other_sort?: string;
}

export const ALL_COLUMNS: Column[] = ["flags", "from", "subject", "date", "size", "location", "attachments", "list"];
export const ALL_HEADER_FIELDS: HeaderField[] = ["from", "to", "cc", "date", "subject", "list", "message_id", "location", "box", "tags", "all_headers"];

export const COLUMN_LABEL: Record<Column, string> = {
  flags: "Flags",
  from: "From",
  subject: "Subject",
  date: "Date",
  size: "Size",
  location: "Location",
  attachments: "Attachments",
  list: "Mailing list",
};

export const HEADER_LABEL: Record<HeaderField, string> = {
  from: "From",
  to: "To",
  cc: "Cc",
  date: "Date",
  subject: "Subject",
  list: "Mailing list",
  message_id: "Message-ID",
  location: "Location",
  box: "Box",
  tags: "Tags",
  all_headers: "All header fields",
};

export const MODE_LABEL: Record<Mode, string> = {
  list: "List",
  table: "Table",
  conversation: "Conversations",
  grid: "Attachment grid",
};

/** The layout of a view, with defaults for what it does not set. */
export function layoutOf(view: View | undefined): Layout {
  const l = (view?.layout ?? {}) as Partial<Layout>;
  const grid = view?.target === "attachments";
  return {
    mode: l.mode ?? (grid ? "grid" : "list"),
    columns: l.columns ?? ["flags", "from", "subject", "date", "size", "location"],
    header: l.header ?? ["from", "to", "cc", "date", "subject", "location", "box", "tags"],
    reader: l.reader ?? "right",
    density: l.density ?? "normal",
    other_sort: l.other_sort,
  };
}

export const GROUPINGS = ["none", "year", "month", "day", "sender", "domain", "list", "thread", "box"];
export const ATTACHMENT_GROUPINGS = [...GROUPINGS, "type"];
export const SORTS = ["date-desc", "date", "from", "from-desc", "subject", "subject-desc", "size-desc", "size", "attachment-size-desc", "attachment-size"];
export const ATTACHMENT_SORTS = ["date-desc", "date", "name", "name-desc", "type", "size-desc", "size", "from", "from-desc"];

export const SORT_LABEL: Record<string, string> = {
  "date-desc": "Newest first",
  date: "Oldest first",
  from: "Sender, A–Z",
  "from-desc": "Sender, Z–A",
  subject: "Subject, A–Z",
  "subject-desc": "Subject, Z–A",
  "size-desc": "Largest first",
  size: "Smallest first",
  "attachment-size-desc": "Largest attachment first",
  "attachment-size": "Smallest attachment first",
  name: "File name, A–Z",
  "name-desc": "File name, Z–A",
  type: "File type",
};

/** Clicking the heading of a column sorts by it: the first, and the other way at the next click. */
export const COLUMN_SORT: Partial<Record<Column, [string, string]>> = {
  from: ["from", "from-desc"],
  subject: ["subject", "subject-desc"],
  date: ["date-desc", "date"],
  size: ["size-desc", "size"],
  attachments: ["attachment-size-desc", "attachment-size"],
};

const TYPED_SORT = /(?:^|\s)sort:(\S+)/i;
export const withoutSort = (search: string) => search.replace(TYPED_SORT, "").trim();

/**
 * The order a list has: the one typed in the search, else that of the view,
 * else the newest first.
 */
export function sortOf(view: View | undefined, target: SearchTarget, search = ""): string {
  const typed = TYPED_SORT.exec(search)?.[1].toLowerCase().replace(/-asc$/, "");
  if (typed) return typed;
  const own = view?.target === target ? view.sort : layoutOf(view).other_sort;
  return own && (target === "attachments" ? ATTACHMENT_SORTS : SORTS).includes(own) ? own : "date-desc";
}

/** Colours offered for boxes and tags. */
export const COLORS = ["#4f7cff", "#2e9e6a", "#d08a1f", "#c4453a", "#8e5bd6", "#2a9cb3", "#7a7f87"];

export function plural(n: number, one: string, many = `${one}s`): string {
  return `${n.toLocaleString()} ${n === 1 ? one : many}`;
}
