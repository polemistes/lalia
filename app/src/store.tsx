// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Shared UI state: what is shown, what is selected, open dialogs and
// notices. All data comes from the core through api.ts.

import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import { ask, CoreError } from "./api";
import type { Account } from "./generated/Account";
import type { Category } from "./generated/Category";
import type { Draft } from "./generated/Draft";
import type { Settings } from "./generated/Settings";
import type { StatusInfo } from "./generated/StatusInfo";
import type { View } from "./generated/View";

/** What the main area shows: a view, optionally narrowed (a category, a location). */
export interface Scope {
  viewId: string;
  filter: string;
  label: string;
}

export type BulkKind =
  | "trash"
  | "restore"
  | "mark_read"
  | "mark_unread"
  | "flag"
  | "unflag"
  | "assign_category"
  | "unassign_category"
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
  | { kind: "filter"; messageId: number }
  | { kind: "category"; id?: string }
  | { kind: "view"; id?: string; query?: string }
  | { kind: "layout" }
  | { kind: "accounts" }
  | { kind: "import" }
  | { kind: "contacts" }
  | { kind: "compose"; draft?: Draft }
  | { kind: "bulk"; query: string; action?: BulkKind; label?: string }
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
  categories: Category[];
  accounts: Account[];
  settings: Settings | null;
  status: StatusInfo | null;
  pendingOps: number;
  scope: Scope;
  setScope: (s: Scope) => void;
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
  dialog: Dialog | null;
  open: (d: Dialog) => void;
  close: () => void;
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
  const [categories, setCategories] = useState<Category[]>([]);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [status, setStatus] = useState<StatusInfo | null>(null);
  const [pendingOps, setPendingOps] = useState(0);
  const [scope, setScopeRaw] = useState<Scope>({ viewId: "", filter: "", label: "" });
  const [search, setSearchRaw] = useState("");
  const [selection, setSelection] = useState<number[]>([]);
  const [current, setCurrent] = useState<number | null>(null);
  const [version, setVersion] = useState(0);
  const [seen, setSeen] = useState<ReadonlySet<number>>(new Set());
  const markSeen = useCallback((id: number) => setSeen((old) => new Set(old).add(id)), []);
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [notices, setNotices] = useState<Notice[]>([]);
  const nextNotice = useRef(1);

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

  const reloadMeta = useCallback(async () => {
    await attempt(async () => {
      const [v, c, a, s, st, ops] = await Promise.all([
        ask({ cmd: "list_views" }, "views"),
        ask({ cmd: "list_categories" }, "categories"),
        ask({ cmd: "list_accounts" }, "accounts"),
        ask({ cmd: "get_settings" }, "settings"),
        ask({ cmd: "status" }, "status"),
        ask({ cmd: "list_pending_ops", args: {} }, "pending_ops"),
      ]);
      setViews(v);
      setCategories(c);
      setAccounts(a);
      setSettings(s);
      setStatus(st);
      setPendingOps(ops.filter((o) => o.state !== "done").length);
      setScopeRaw((cur) => {
        if (cur.viewId && v.some((x) => x.id === cur.viewId)) return cur;
        const inbox = v.find((x) => x.builtin === "inbox") ?? v[0];
        return inbox ? { viewId: inbox.id, filter: "", label: inbox.name } : cur;
      });
    });
  }, [attempt]);

  useEffect(() => {
    void reloadMeta();
  }, [reloadMeta]);

  const refresh = useCallback(() => {
    setVersion((v) => v + 1);
    setSeen(new Set());
    void reloadMeta();
  }, [reloadMeta]);

  const setScope = useCallback((s: Scope) => {
    setScopeRaw(s);
    setSelection([]);
    setSeen(new Set());
    setCurrent(null);
  }, []);
  const setSearch = useCallback((s: string) => {
    setSearchRaw(s);
    setSelection([]);
    setSeen(new Set());
  }, []);

  const view = views.find((v) => v.id === scope.viewId);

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
      categories,
      accounts,
      settings,
      status,
      pendingOps,
      scope,
      setScope,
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
      dialog,
      open: setDialog,
      close: () => setDialog(null),
      notices,
      notify,
      dismiss,
      attempt,
      view,
      saveView,
    }),
    [views, categories, accounts, settings, status, pendingOps, scope, setScope, search, setSearch, selection, current, version, refresh, seen, markSeen, reloadMeta, dialog, notices, notify, dismiss, attempt, view, saveView],
  );
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}
