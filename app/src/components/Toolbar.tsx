// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useState } from "react";

import { ask } from "../api";
import { useStore } from "../store";
import { andQuery, layoutOf, MODE_LABEL, plural, type Mode } from "../util";
import { AsyncButton, Icon } from "./common";

export const MODES: Mode[] = ["list", "table", "conversation", "grid"];

/** Search, display modes (workflow 15), and the commands that are not tied to one message. */
export function Toolbar({ onMenu }: { onMenu?: () => void }) {
  const s = useStore();
  const { view, search, setSearch, open, scope } = s;
  const [text, setText] = useState(search);
  useEffect(() => setText(search), [search]);
  const layout = layoutOf(view);

  const setMode = (mode: Mode) => {
    if (view) void s.saveView({ ...view, layout: { ...layout, mode } });
  };
  const currentFilter = andQuery(view?.query, scope.filter, search);

  const sync = async () => {
    const out = await s.attempt(() => ask({ cmd: "sync", args: {} }, "sync"));
    if (!out) return;
    const errors = out.filter((o) => o.error);
    const fresh = out.reduce((n, o) => n + (o.report?.new_messages ?? 0), 0);
    const deviceError = out.find((o) => o.report?.device_sync_error)?.report?.device_sync_error;
    const received = out.reduce((n, o) => n + (o.report?.device_sync?.received ?? 0), 0);
    const fromDevices = received ? `; ${plural(received, "change")} from your other devices` : "";
    if (out.length === 0) s.notify("No accounts to sync. Add one under Accounts.");
    else if (errors.length) s.notify(`Sync failed for ${errors.length} account(s): ${errors[0].error?.message}`, { error: true });
    else if (deviceError) s.notify(`Synced: ${plural(fresh, "new message")}. Sync between devices failed: ${deviceError}`, { error: true });
    else s.notify(`Synced: ${plural(fresh, "new message")}${fromDevices}`);
    s.refresh();
  };

  return (
    <header className="toolbar">
      {onMenu && (
        <button className="menu-button" onClick={onMenu} aria-label="Views, categories and places">
          <Icon name="menu" size={18} />
        </button>
      )}
      <form
        className="search"
        role="search"
        onSubmit={(e) => {
          e.preventDefault();
          setSearch(text);
        }}
      >
        <Icon name="search" />
        <input
          id="search"
          type="search"
          value={text}
          placeholder="Search: from:anna has:attachment before:2020…"
          aria-label="Search"
          spellCheck={false}
          onChange={(e) => {
            setText(e.target.value);
            if (!e.target.value) setSearch("");
          }}
        />
        {search && (
          <button type="button" className="link" onClick={() => open({ kind: "view", query: andQuery(scope.filter, search) })} title="Save this search as a view">
            Save as view
          </button>
        )}
      </form>

      <div className="modes" role="radiogroup" aria-label="Display mode">
        {MODES.map((m, i) => (
          <button key={m} role="radio" aria-checked={layout.mode === m} className={layout.mode === m ? "active" : ""} onClick={() => setMode(m)} title={`${MODE_LABEL[m]} (${i + 1})`}>
            {MODE_LABEL[m]}
          </button>
        ))}
        <button onClick={() => open({ kind: "layout" })} title="Layout: columns, header fields, reader">
          Layout…
        </button>
      </div>

      <div className="actions">
        <button className="primary" onClick={() => open({ kind: "compose" })} title="Write a message (c)">
          Write
        </button>
        <AsyncButton onClick={sync} title="Sync all accounts" label="Sync">
          <Icon name="sync" /> <span className="wide-only">Sync</span>
        </AsyncButton>
        <details className="menu">
          <summary>More</summary>
          <div className="menu-items" onClick={(e) => (e.currentTarget.parentElement as HTMLDetailsElement).removeAttribute("open")}>
            <button onClick={() => open({ kind: "bulk", query: currentFilter, label: scope.label || view?.name })}>Bulk actions…</button>
            <button onClick={() => open({ kind: "duplicates" })}>Duplicates…</button>
            <button onClick={() => open({ kind: "import" })}>Import mail…</button>
            <button onClick={() => open({ kind: "contacts" })}>Address book</button>
            <button onClick={() => open({ kind: "accounts" })}>Accounts…</button>
            <button onClick={() => open({ kind: "ops" })}>Server changes ({s.pendingOps})</button>
            <button onClick={() => open({ kind: "settings" })}>Settings…</button>
            <button onClick={() => open({ kind: "help" })}>Keyboard shortcuts</button>
          </div>
        </details>
      </div>
    </header>
  );
}
