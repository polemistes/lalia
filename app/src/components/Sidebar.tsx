// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useStore } from "../store";
import { q } from "../util";
import { Icon } from "./common";

/** Views, categories, locations and accounts (workflows 1-5, 10). */
export function Sidebar() {
  const { views, categories, accounts, scope, setScope, open, status } = useStore();
  const all = views.find((v) => v.builtin === "all");
  const pick = (viewId: string, filter: string, label: string) => setScope({ viewId, filter, label });
  const active = (viewId: string, filter: string) => scope.viewId === viewId && scope.filter === filter;
  const builtins = views.filter((v) => v.builtin);
  const saved = views.filter((v) => !v.builtin);

  return (
    <nav className="sidebar" aria-label="Mail">
      <section>
        <h3>Views</h3>
        <ul>
          {builtins.map((v) => (
            <li key={v.id}>
              <button className={active(v.id, "") ? "active" : ""} onClick={() => pick(v.id, "", v.name)} data-view={v.builtin ?? v.id}>
                {v.name}
              </button>
            </li>
          ))}
          {saved.map((v) => (
            <li key={v.id} className="with-tool">
              <button className={active(v.id, "") ? "active" : ""} onClick={() => pick(v.id, "", v.name)} data-view={v.id}>
                {v.name}
              </button>
              <button className="tool" title={`Edit view ${v.name}`} aria-label={`Edit view ${v.name}`} onClick={() => open({ kind: "view", id: v.id })}>
                <Icon name="edit" size={13} />
              </button>
            </li>
          ))}
          <li>
            <button className="add" onClick={() => open({ kind: "view" })}>
              <Icon name="plus" size={12} /> New view
            </button>
          </li>
        </ul>
      </section>

      <section>
        <h3>Categories</h3>
        <ul>
          {categories.map((c) => (
            <li key={c.id} className="with-tool">
              <button
                className={all && active(all.id, `category:${q(c.name)}`) ? "active" : ""}
                onClick={() => all && pick(all.id, `category:${q(c.name)}`, c.name)}
                data-category={c.name}
              >
                <span className="swatch" style={{ background: c.color ?? "var(--muted)" }} />
                <span className="grow">{c.name}</span>
                {c.unread > 0 && <span className="count unread" title={`${c.unread} unread`}>{c.unread}</span>}
                <span className="count">{c.total}</span>
              </button>
              <button className="tool" title={`Edit category ${c.name}`} aria-label={`Edit category ${c.name}`} onClick={() => open({ kind: "category", id: c.id })}>
                <Icon name="edit" size={13} />
              </button>
            </li>
          ))}
          <li>
            <button className="add" onClick={() => open({ kind: "category" })}>
              <Icon name="plus" size={12} /> New category
            </button>
          </li>
        </ul>
      </section>

      {all && (
        <section>
          <h3>Where</h3>
          <ul>
            {[
              ["location:server-only", "Server only", "server"],
              ["location:both", "Server and this device", "both"],
              ["location:device-only", "This device only", "device"],
            ].map(([f, label, icon]) => (
              <li key={f}>
                <button className={active(all.id, f) ? "active" : ""} onClick={() => pick(all.id, f, label)} data-location-filter={icon}>
                  <span className={`loc loc-${icon}`}>
                    {(icon === "server" || icon === "both") && <Icon name="server" />}
                    {(icon === "device" || icon === "both") && <Icon name="device" />}
                  </span>
                  {label}
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}

      {all && accounts.length > 0 && (
        <section>
          <h3>Accounts</h3>
          <ul>
            {accounts.map((a) => (
              <li key={a.id}>
                <button className={active(all.id, `account:${q(a.id)}`) ? "active" : ""} onClick={() => pick(all.id, `account:${q(a.id)}`, a.name)}>
                  {a.name}
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}
      <footer className="sidebar-foot">{status ? `${status.messages.toLocaleString()} messages` : ""}</footer>
    </nav>
  );
}
