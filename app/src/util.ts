// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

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
  };
}

export const GROUPINGS = ["none", "year", "month", "day", "sender", "domain", "list", "thread", "box"];
export const ATTACHMENT_GROUPINGS = [...GROUPINGS, "type"];
export const SORTS = ["date-desc", "date", "size-desc", "size", "from", "subject", "attachment-size-desc", "attachment-size"];
export const ATTACHMENT_SORTS = ["date-desc", "date", "size-desc", "size", "name", "type", "from"];

/** Colours offered for boxes and tags. */
export const COLORS = ["#4f7cff", "#2e9e6a", "#d08a1f", "#c4453a", "#8e5bd6", "#2a9cb3", "#7a7f87"];

export function plural(n: number, one: string, many = `${one}s`): string {
  return `${n.toLocaleString()} ${n === 1 ? one : many}`;
}
