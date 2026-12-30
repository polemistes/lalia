// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Shared UI state: what is shown, what is selected, open dialogs and
// notices. All data comes from the core through api.ts.

import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import { ask, CoreError } from "./api";
import type { Account } from "./generated/Account";
import type { MailBox } from "./generated/MailBox";
import type { PeopleRecipients } from "./generated/PeopleRecipients";
import type { Recipient } from "./generated/Recipient";
import type { Rule } from "./generated/Rule";
import type { Scope } from "./generated/Scope";
import type { ScopeLocation } from "./generated/ScopeLocation";
import type { Settings } from "./generated/Settings";
import type { StatusInfo } from "./generated/StatusInfo";
import type { Tag } from "./generated/Tag";
import type { UnknownKeyword } from "./generated/UnknownKeyword";
import type { View } from "./generated/View";
import type { At } from "./components/Popup";
import { copyText } from "./people";
import { wearSaved } from "./skins";
import { plural, q } from "./util";
import { announcePeople, onPeople, openComposeWindow, type ComposeRequest } from "./windows";

/** What the main area shows: a view, or a box (shown with the layout of the
 * view "All mail"). */
export interface Place {
  viewId: string;
  boxId?: string;
}

/** A person, selected or in "Show only": an address, or a contact or a group of contacts (by id). */
export interface Person {
  key: string;
  label: string;
}

/** "Show only": what narrows everything shown. */
export interface Only {
  location: ScopeLocation;
  people: Person[];
  tags: string[];
}

export const EVERYTHING: Scope = { location: "anywhere", accounts: [], people: [], tags: [] };
const NOTHING_LEFT_OUT: Only = { location: "anywhere", people: [], tags: [] };
/** In `accounts` of a scope: mail that belongs to no account. */
export const IMPORTED = "none";

/** Counts for the sidebar's Mail section. */
export interface MailCounts {
  inbox: number;
  unread: number;
  drafts: number;
  draftsUnread: number;
}

const OFF_KEY = "lalia.accounts.off";
function storedList(key: string): string[] {
  try {
    const v: unknown = JSON.parse(localStorage.getItem(key) ?? "[]");
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
  } catch {
    return [];
  }
}

/** What the menu for people is about, wherever it is opened. */
export interface PeopleRequest {
  at: At;
  /** Addresses, and ids of contacts and groups. */
  people: string[];
  /** One person as named in a mail, in the place of `people`. */
  recipient?: Recipient;
  label: string;
  /** A row of the collected book. */
  collected?: { hidden: boolean };
  /** A group in the address book: show who is in it. */
  showMembers?: () => void;
  /** The mail it was opened from. */
  messages?: number[];
}

export type BulkKind =
  | "trash"
  | "restore"
  | "mark_read"
  | "mark_unread"
  | "flag"
  | "unflag"
  | "move_to_box"
  | "to_inbox"
  | "add_tag"
  | "remove_tag"
  | "move_to_device"
  | "move_to_server"
  | "move_on_server"
  | "delete_from_server";

/** An attachment the viewer can show. */
export interface ViewerItem {
  id: number;
  filename: string;
  mime_type: string;
  size: number;
  message_id: number;
}

export type Dialog =
  | { kind: "filter"; messageId?: number; ruleId?: string; boxId?: string; query?: string }
  | { kind: "filters" }
  | { kind: "box"; id?: string }
  | { kind: "tag"; id?: string }
  | { kind: "view"; id?: string; query?: string }
  | { kind: "layout" }
  | { kind: "accounts" }
  | { kind: "import" }
  | { kind: "contacts"; id?: string; add?: { name: string; address: string } }
  | { kind: "add_to_group"; people: string[]; recipients?: Recipient[]; label: string }
  | { kind: "rename_group"; id: string; name: string }
  | { kind: "compose"; request: ComposeRequest }
  | { kind: "bulk"; query: string; scope?: Scope; action?: BulkKind; label?: string }
  | { kind: "duplicates" }
  | { kind: "viewer"; items: ViewerItem[]; index: number }
  | { kind: "settings" }
  | { kind: "help" }
  | { kind: "ops" };

export interface Notice {
  id: number;
  text: string;
  error?: boolean;
  undo?: () => Promise<void>;
}

interface Store {
  views: View[];
  boxes: MailBox[];
  /** The filters, in their order. */
  rules: Rule[];
  tags: Tag[];
  /** Keywords in mail that are not tags. */
  keywords: UnknownKeyword[];
  accounts: Account[];
  /** There is mail that belongs to no account. */
  imported: boolean;
  counts: MailCounts | null;
  settings: Settings | null;
  status: StatusInfo | null;
  pendingOps: number;
  place: Place;
  goTo: (p: Place) => void;
  /** What is shown, in words: the name of the box or the view. */
  title: string;
  /** The query of the place: that of the view, or the box. */
  placeQuery: string;
  only: Only;
  setOnly: (patch: Partial<Only>) => void;
  /** Accounts (and `none`, Imported) that are not ticked; remembered. */
  accountsOff: string[];
  setAccountsOff: (ids: string[]) => void;
  /** "Show only" as the core takes it. */
  scope: Scope;
  showAll: () => void;
  search: string;
  setSearch: (s: string) => void;
  selection: number[];
  setSelection: (ids: number[]) => void;
  current: number | null;
  setCurrent: (id: number | null) => void;
  /** Changes when results must be loaded again. */
  version: number;
  refresh: () => void;
  /** Opened and marked read since the list was loaded: shown as read, but
   * the list is not loaded again, so rows do not move under the pointer. */
  seen: ReadonlySet<number>;
  markSeen: (id: number) => void;
  reloadMeta: () => Promise<void>;
  /** The same when nothing more has happened for a moment: going through
   * unread mail does not wait for the counts after each message. */
  reloadSoon: () => void;
  /** The open dialogs, the last one on top. */
  dialogs: Dialog[];
  open: (d: Dialog) => void;
  /** Open a dialog over the present one, which comes back when it closes. */
  openOver: (d: Dialog) => void;
  close: () => void;
  /** Write a message, in a window of its own where there are windows. */
  compose: (request: ComposeRequest) => Promise<void>;
  /** Write a new message to these people. */
  writeTo: (r: PeopleRecipients | Recipient[], field?: "to" | "cc" | "bcc") => Promise<void>;
  /** Copy names and addresses, or the addresses alone. */
  copyPeople: (r: PeopleRecipients, bare?: boolean) => Promise<void>;
  /** The open menu for people. */
  peopleMenu: PeopleRequest | null;
  setPeopleMenu: (r: PeopleRequest | null) => void;
  /** Goes up when the address books have changed, but no mail. */
  peopleVersion: number;
  peopleChanged: () => void;
  notices: Notice[];
  notify: (text: string, opts?: { error?: boolean; undo?: () => Promise<void> }) => void;
  dismiss: (id: number) => void;
  /** Run an action; errors become notices. */
  attempt: <T>(p: () => Promise<T>) => Promise<T | undefined>;
  view: View | undefined;
  saveView: (v: View) => Promise<void>;
}

const Ctx = createContext<Store | null>(null);

export function useStore(): Store {
  const s = useContext(Ctx);
  if (!s) throw new Error("no store");
  return s;
}

export function StoreProvider({ children }: { children: ReactNode }) {
  const [views, setViews] = useState<View[]>([]);
  const [boxes, setBoxes] = useState<MailBox[]>([]);
  const [rules, setRules] = useState<Rule[]>([]);
  const [tags, setTags] = useState<Tag[]>([]);
  const [keywords, setKeywords] = useState<UnknownKeyword[]>([]);
  const [imported, setImported] = useState(false);
  const [counts, setCounts] = useState<MailCounts | null>(null);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [status, setStatus] = useState<StatusInfo | null>(null);
  const [pendingOps, setPendingOps] = useState(0);
  const [place, setPlace] = useState<Place>({ viewId: "" });
  const [only, setOnlyRaw] = useState<Only>(NOTHING_LEFT_OUT);
  const [accountsOff, setOffRaw] = useState<string[]>(() => storedList(OFF_KEY));
  const [search, setSearchRaw] = useState("");
  const [selection, setSelection] = useState<number[]>([]);
  const [current, setCurrent] = useState<number | null>(null);
  const [version, setVersion] = useState(0);
  const [seen, setSeen] = useState<ReadonlySet<number>>(new Set());
  const markSeen = useCallback((id: number) => setSeen((old) => new Set(old).add(id)), []);
  const [dialogs, setDialogs] = useState<Dialog[]>([]);
  const [notices, setNotices] = useState<Notice[]>([]);
  const nextNotice = useRef(1);
  const later = useRef<number | undefined>(undefined);

  const notify = useCallback((text: string, opts?: { error?: boolean; undo?: () => Promise<void> }) => {
    const id = nextNotice.current++;
    setNotices((n) => [...n.slice(-3), { id, text, ...opts }]);
    window.setTimeout(() => setNotices((n) => n.filter((x) => x.id !== id)), opts?.undo ? 15000 : opts?.error ? 10000 : 5000);
  }, []);
  const dismiss = useCallback((id: number) => setNotices((n) => n.filter((x) => x.id !== id)), []);

  const attempt = useCallback(
    async <T,>(p: () => Promise<T>): Promise<T | undefined> => {
      try {
        return await p();
      } catch (e) {
        notify(e instanceof CoreError ? e.message : String(e), { error: true });
        return undefined;
      }
    },
    [notify],
  );

  const compose = useCallback(
    async (request: ComposeRequest) => {
      const opened = await attempt(() => openComposeWindow(request));
      // Over a message that is being written already, which comes back.
      if (!opened) setDialogs((all) => [...(all.some((d) => d.kind === "compose") ? all : []), { kind: "compose", request }]);
    },
    [attempt],
  );

  const writeTo = useCallback(
    async (r: PeopleRecipients | Recipient[], field: "to" | "cc" | "bcc" = "to") => {
      const [list, without] = Array.isArray(r) ? [r, 0] : [r.recipients, r.without_address];
      if (without) notify(`${plural(without, "person", "people")} without a usable address`, { error: true });
      if (list.length) await compose({ kind: "new", [field]: list });
      else if (!without) notify("There is nobody to write to");
    },
    [compose, notify],
  );
  const copyPeople = useCallback(
    async (r: PeopleRecipients, bare?: boolean) => {
      await attempt(async () => {
        await copyText(bare ? r.addresses : r.text);
        notify(`Copied ${plural(r.recipients.length, "address", "addresses")}`);
      });
    },
    [attempt, notify],
  );
  const [peopleMenu, setPeopleMenu] = useState<PeopleRequest | null>(null);
  const [peopleVersion, setPeopleVersion] = useState(0);
  const peopleChanged = useCallback(() => {
    setPeopleVersion((v) => v + 1);
    void announcePeople();
  }, []);
  useEffect(() => onPeople(() => setPeopleVersion((v) => v + 1)), []);

  // The skin, when the settings have loaded and when it is changed there.
  const skin = settings?.skin;
  const effects = settings?.screen_effects;
  useEffect(() => {
    if (skin !== undefined && effects !== undefined) wearSaved({ skin, screen_effects: effects });
  }, [skin, effects]);

  const reloadMeta = useCallback(async () => {
    window.clearTimeout(later.current);
    await attempt(async () => {
      // First what the list needs to know what to show.
      const [v, r, a, s, st, ops, noAccount] = await Promise.all([
        ask({ cmd: "list_views" }, "views"),
        ask({ cmd: "list_rules" }, "rules"),
        ask({ cmd: "list_accounts" }, "accounts"),
        ask({ cmd: "get_settings" }, "settings"),
        ask({ cmd: "status" }, "status"),
        ask({ cmd: "list_pending_ops", args: {} }, "pending_ops"),
        ask({ cmd: "search", args: { query: "account:none", target: "messages", limit: 1, counts: false } }, "search"),
      ]);
      setViews(v);
      setRules(r);
      setAccounts(a);
      setImported(noAccount.messages.length > 0);
      setSettings(s);
      setStatus(st);
      setPendingOps(ops.filter((o) => o.state !== "done").length);
      setPlace((cur) => (v.some((x) => x.id === cur.viewId) ? cur : { viewId: (v.find((x) => x.builtin === "inbox") ?? v[0])?.id ?? "" }));
      // The counts take longer on a lot of mail: the list asks before them.
      await new Promise((go) => window.setTimeout(go, 0));
      const unread = (id: string) => ask({ cmd: "run_view", args: { id, query: "is:unread", limit: 0 } }, "search");
      const [b, t, k, inbox, unseen, drafts, draftsUnread] = await Promise.all([
        ask({ cmd: "list_boxes" }, "mail_boxes"),
        ask({ cmd: "list_tags" }, "tags"),
        ask({ cmd: "unknown_keywords" }, "unknown_keywords"),
        unread("inbox"),
        unread("unread"),
        ask({ cmd: "run_view", args: { id: "drafts", limit: 0 } }, "search"),
        unread("drafts"),
      ]);
      setBoxes(b);
      setTags(t);
      setKeywords(k);
      setCounts({ inbox: inbox.total, unread: unseen.total, drafts: drafts.total, draftsUnread: draftsUnread.total });
      // A box or a tag deleted since is no longer shown or asked for.
      setPlace((cur) => (cur.boxId && !b.some((x) => x.id === cur.boxId) ? { viewId: (v.find((x) => x.builtin === "inbox") ?? v[0])?.id ?? "" } : cur));
      setOnlyRaw((o) => (o.tags.every((id) => t.some((x) => x.id === id)) ? o : { ...o, tags: o.tags.filter((id) => t.some((x) => x.id === id)) }));
    });
  }, [attempt]);
  const reloadSoon = useCallback(() => {
    window.clearTimeout(later.current);
    later.current = window.setTimeout(() => void reloadMeta(), 500);
  }, [reloadMeta]);

  useEffect(() => {
    void reloadMeta();
  }, [reloadMeta]);

  const refresh = useCallback(() => {
    setVersion((v) => v + 1);
    setSeen(new Set());
    void reloadMeta();
  }, [reloadMeta]);

  // What is shown changes: nothing stays selected that may be out of sight.
  const letGo = useCallback(() => {
    setSelection([]);
    setSeen(new Set());
    setCurrent(null);
  }, []);
  const goTo = useCallback(
    (p: Place) => {
      setPlace(p);
      letGo();
    },
    [letGo],
  );
  const setOnly = useCallback(
    (patch: Partial<Only>) => {
      setOnlyRaw((o) => ({ ...o, ...patch }));
      letGo();
    },
    [letGo],
  );
  const setAccountsOff = useCallback(
    (ids: string[]) => {
      setOffRaw(ids);
      localStorage.setItem(OFF_KEY, JSON.stringify(ids));
      letGo();
    },
    [letGo],
  );
  const showAll = useCallback(() => {
    setOnlyRaw(NOTHING_LEFT_OUT);
    setAccountsOff([]);
  }, [setAccountsOff]);
  const setSearch = useCallback((s: string) => {
    setSearchRaw(s);
    setSelection([]);
    setSeen(new Set());
  }, []);

  const view = views.find((v) => v.id === place.viewId);
  const box = boxes.find((b) => b.id === place.boxId);
  const title = box?.name ?? view?.name ?? "";
  const placeQuery = box ? `box:${box.builtin ?? q(box.name)}` : (view?.query ?? "");

  const scope = useMemo<Scope>(() => {
    const all = [...accounts.map((a) => a.id), ...(imported ? [IMPORTED] : [])];
    const ticked = all.filter((id) => !accountsOff.includes(id));
    return {
      location: only.location,
      // An empty list would show all mail; with nothing ticked, none is shown.
      accounts: ticked.length === all.length ? [] : ticked.length ? ticked : ["nothing-ticked"],
      people: only.people.map((p) => p.key),
      tags: only.tags,
    };
  }, [accounts, imported, accountsOff, only]);

  const saveView = useCallback(
    async (v: View) => {
      await attempt(async () => {
        const saved = await ask(
          {
            cmd: "save_view",
            args: { id: v.id, name: v.name, target: v.target, query: v.query, grouping: v.grouping ?? "none", sort: v.sort ?? undefined, layout: v.layout },
          },
          "view",
        );
        setViews((all) => all.map((x) => (x.id === saved.id ? saved : x)));
      });
    },
    [attempt],
  );

  const value = useMemo<Store>(
    () => ({
      views,
      boxes,
      rules,
      tags,
      keywords,
      accounts,
      imported,
      counts,
      settings,
      status,
      pendingOps,
      place,
      goTo,
      title,
      placeQuery,
      only,
      setOnly,
      accountsOff,
      setAccountsOff,
      scope,
      showAll,
      search,
      setSearch,
      selection,
      setSelection,
      current,
      setCurrent,
      version,
      refresh,
      seen,
      markSeen,
      reloadMeta,
      reloadSoon,
      dialogs,
      open: (d) => setDialogs([d]),
      openOver: (d) => setDialogs((all) => [...all, d]),
      close: () => setDialogs((all) => all.slice(0, -1)),
      compose,
      writeTo,
      copyPeople,
      peopleMenu,
      setPeopleMenu,
      peopleVersion,
      peopleChanged,
      notices,
      notify,
      dismiss,
      attempt,
      view,
      saveView,
    }),
    [views, boxes, rules, tags, keywords, accounts, imported, counts, settings, status, pendingOps, place, goTo, title, placeQuery, only, setOnly, accountsOff, setAccountsOff, scope, showAll, search, setSearch, selection, current, version, refresh, seen, markSeen, reloadMeta, reloadSoon, dialogs, compose, writeTo, copyPeople, peopleMenu, peopleVersion, peopleChanged, notices, notify, dismiss, attempt, view, saveView],
  );
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}
