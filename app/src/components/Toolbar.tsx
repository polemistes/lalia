// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useState } from "react";

import { ask } from "../api";
import { summarize } from "../checkmail";
import { useStore } from "../store";
import { andQuery, layoutOf, MODE_LABEL, plural, type Mode } from "../util";
import { AsyncButton, Icon, Menu } from "./common";
import { TagMenu } from "./tags";

export const MODES: Mode[] = ["list", "table", "conversation", "grid"];

/** Search, display modes (workflow 15), and the commands that are not tied to one message. */
export function Toolbar({ onMenu }: { onMenu?: () => void }) {
  const s = useStore();
  const { view, search, setSearch, open, scope, placeQuery, title } = s;
  const [text, setText] = useState(search);
  useEffect(() => setText(search), [search]);
  const layout = layoutOf(view);

  const setMode = (mode: Mode) => {
    if (view) void s.saveView({ ...view, layout: { ...layout, mode } });
  };
  const currentFilter = andQuery(placeQuery, search);

  // Check every account now (a sync with its server), whatever its own
  // settings for automatic checks say.
  const checkMail = async () => {
    const out = await s.attempt(() => ask({ cmd: "sync", args: {} }, "sync"));
    if (!out) return;
    const sum = summarize(out);
    const fresh = sum.fresh ? plural(sum.fresh, "new message") : "no new mail";
    const fromDevices = sum.received ? `; ${plural(sum.received, "change")} from your other devices` : "";
    if (out.length === 0) s.notify("No accounts to check. Add one under Accounts.");
    else if (sum.failed.length) s.notify(`Could not check ${plural(sum.failed.length, "account")}: ${sum.failed[0].error?.message}`, { error: true });
    else if (sum.deviceError) s.notify(`Mail checked: ${fresh}. Sync between devices failed: ${sum.deviceError}`, { error: true });
    else s.notify(`Mail checked: ${fresh}${fromDevices}`);
    s.refresh();
  };

  return (
    <header className="toolbar">
      {onMenu && (
        <button className="menu-button" onClick={onMenu} aria-label="Boxes, views and address book">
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
          <button type="button" className="link" onClick={() => open({ kind: "view", query: s.place.boxId ? andQuery(placeQuery, search) : search })} title="Save this search as a view">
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
        <button onClick={() => void s.compose({ kind: "new" })} title="Write a message (c)">
          Write
        </button>
        <AsyncButton onClick={checkMail} title="Check all accounts for new mail" label="Check mail">
          <Icon name="sync" /> <span className="wide-only">Check mail</span>
        </AsyncButton>
        <TagMenu ids={s.selection.length ? s.selection : s.current !== null ? [s.current] : []} name="Tag selected messages" className="wide-only" onChanged={s.refresh} />
        <Menu label="More">
          <button role="menuitem" onClick={() => open({ kind: "bulk", query: currentFilter || "in:all", scope, label: title })}>
            Bulk actions…
          </button>
          <button role="menuitem" onClick={() => open({ kind: "filters" })}>
            Filters…
          </button>
          <button role="menuitem" onClick={() => open({ kind: "duplicates" })}>
            Duplicates…
          </button>
          <button role="menuitem" onClick={() => open({ kind: "import" })}>
            Import mail…
          </button>
          <button role="menuitem" onClick={() => open({ kind: "contacts" })}>
            Address book
          </button>
          <button role="menuitem" onClick={() => open({ kind: "accounts" })}>
            Accounts…
          </button>
          <button role="menuitem" onClick={() => open({ kind: "ops" })}>
            Server changes ({s.pendingOps})
          </button>
          <button role="menuitem" onClick={() => open({ kind: "settings" })}>
            Settings…
          </button>
          <button role="menuitem" onClick={() => open({ kind: "help" })}>
            Keyboard shortcuts
          </button>
        </Menu>
      </div>
    </header>
  );
}
