// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import type { ReactNode } from "react";

import { ask } from "../api";
import { useRemembered } from "../fold";
import type { ScopeLocation } from "../generated/ScopeLocation";
import { IMPORTED, useStore } from "../store";
import { AsyncButton, Icon } from "./common";
import { PeoplePanel } from "./PeoplePanel";
import { WHERE_LABEL } from "./ShowOnly";

/** A section of the left pane that folds; whether it is folded is remembered. */
function Section({ id, title, className, startFolded, children }: { id: string; title: string; className?: string; startFolded?: boolean; children: ReactNode }) {
  const [open, setOpen] = useRemembered(`open.${id}`, !startFolded);
  return (
    <section className={`${className ?? ""} ${open ? "" : "folded"}`} data-section={id} aria-label={title}>
      <h3>
        <button className="fold" aria-expanded={open} onClick={() => setOpen(!open)}>
          <Icon name="chevron" size={11} />
          {title}
        </button>
      </h3>
      {open && children}
    </section>
  );
}

function Counts({ unread, total }: { unread: number; total?: number }) {
  return (
    <>
      {unread > 0 && (
        <span className="count unread" title={`${unread.toLocaleString()} unread`}>
          {unread.toLocaleString()}
        </span>
      )}
      {total !== undefined && (
        <span className="count" title={`${total.toLocaleString()} in all`}>
          {total.toLocaleString()}
        </span>
      )}
    </>
  );
}

const PLACES: { value: ScopeLocation; icons: string[] }[] = [
  { value: "anywhere", icons: [] },
  { value: "server_only", icons: ["server"] },
  { value: "device_only", icons: ["device"] },
  { value: "both", icons: ["server", "device"] },
];

/**
 * The left pane: the built-in views, boxes, tags and saved views choose
 * what is shown; tags, location, accounts and people narrow it. `onGo` is
 * called when a place has been chosen or a dialog opened, but not for
 * narrowing: on a phone the drawer stays open for that.
 */
export function Sidebar({ onGo }: { onGo?: () => void }) {
  const s = useStore();
  const { views, boxes, tags, keywords, accounts, place, goTo, open, only, setOnly, counts, accountsOff, setAccountsOff, status } = s;
  const all = views.find((v) => v.builtin === "all");
  const builtins = views.filter((v) => v.builtin);
  const saved = views.filter((v) => !v.builtin);
  const go = (viewId: string, boxId?: string) => {
    goTo({ viewId, boxId });
    onGo?.();
  };
  const dialog: typeof open = (d) => {
    open(d);
    onGo?.();
  };
  const active = (viewId: string, boxId?: string) => (place.viewId === viewId && place.boxId === boxId ? "active" : "");
  const countsOf = (builtin: string | null): ReactNode => {
    if (!counts) return null;
    if (builtin === "inbox") return <Counts unread={counts.inbox} />;
    if (builtin === "unread") return <Counts unread={counts.unread} />;
    if (builtin === "drafts") return <Counts unread={counts.draftsUnread} total={counts.drafts || undefined} />;
    return null;
  };
  const toggleTag = (id: string) => setOnly({ tags: only.tags.includes(id) ? only.tags.filter((t) => t !== id) : [...only.tags, id] });
  const places = [...accounts.map((a) => ({ id: a.id, name: a.name })), ...(s.imported ? [{ id: IMPORTED, name: "Imported" }] : [])];

  return (
    <nav className="sidebar" aria-label="Mail">
      <Section id="mail" title="Mail">
        <ul>
          {builtins.map((v) => (
            <li key={v.id}>
              <button className={active(v.id)} onClick={() => go(v.id)} data-view={v.builtin ?? v.id}>
                <span className="grow">{v.name}</span>
                {countsOf(v.builtin)}
              </button>
            </li>
          ))}
        </ul>
      </Section>

      <Section id="boxes" title="Boxes">
        <ul>
          {boxes.map((b) => (
            <li key={b.id} className="with-tool">
              <button className={all && active(all.id, b.id)} onClick={() => all && go(all.id, b.id)} data-box={b.name}>
                <span className="swatch" style={{ background: b.color ?? "var(--muted)" }} />
                <span className="grow">{b.name}</span>
                <Counts unread={b.unread} total={b.total} />
              </button>
              <button className="tool" title={`Edit box ${b.name}`} aria-label={`Edit box ${b.name}`} onClick={() => dialog({ kind: "box", id: b.id })}>
                <Icon name="edit" size={13} />
              </button>
            </li>
          ))}
          <li>
            <button className="add" onClick={() => dialog({ kind: "box" })}>
              <Icon name="plus" size={12} /> New box
            </button>
          </li>
        </ul>
      </Section>

      <Section id="tags" title="Tags">
        <ul>
          {tags.map((t) => {
            const on = only.tags.includes(t.id);
            return (
              <li key={t.id} className="with-tool">
                <input
                  type="checkbox"
                  className="swatch-check"
                  style={{ "--c": t.color ?? "var(--muted)" } as React.CSSProperties}
                  checked={on}
                  onChange={() => toggleTag(t.id)}
                  aria-label={`Show only mail tagged ${t.name}`}
                />
                <button
                  className={`main-button ${on ? "active" : ""}`}
                  aria-pressed={on}
                  data-tag={t.name}
                  title="Click to show only mail with this tag; Ctrl-click to add it to the tags shown"
                  onClick={(e) => (e.ctrlKey || e.metaKey ? toggleTag(t.id) : setOnly({ tags: [t.id] }))}
                >
                  <span className="grow">{t.name}</span>
                  <Counts unread={0} total={t.total} />
                </button>
                <button className="tool" title={`Edit tag ${t.name}`} aria-label={`Edit tag ${t.name}`} onClick={() => dialog({ kind: "tag", id: t.id })}>
                  <Icon name="edit" size={13} />
                </button>
              </li>
            );
          })}
          <li>
            <button className="add" onClick={() => dialog({ kind: "tag" })}>
              <Icon name="plus" size={12} /> New tag
            </button>
          </li>
        </ul>
        {keywords.length > 0 && (
          <div className="sub">
            <Section id="keywords" title={`Keywords from other programs (${keywords.length})`} startFolded>
              <ul>
                {keywords.map((k) => (
                  <li key={k.keyword} className="keyword" data-keyword={k.keyword}>
                    <span className="grow name" title={k.keyword}>
                      {k.keyword}
                    </span>
                    <span className="count">{k.messages.toLocaleString()}</span>
                    <AsyncButton
                      className="link"
                      label={`Make a tag of ${k.keyword}`}
                      onClick={async () => {
                        const t = await s.attempt(() => ask({ cmd: "adopt_keyword", args: { keyword: k.keyword } }, "tag"));
                        if (t) s.notify(`${t.name} is now a tag`);
                        s.refresh();
                      }}
                    >
                      Make a tag
                    </AsyncButton>
                  </li>
                ))}
              </ul>
            </Section>
          </div>
        )}
      </Section>

      <Section id="views" title="Views">
        <ul>
          {saved.map((v) => (
            <li key={v.id} className="with-tool">
              <button className={active(v.id)} onClick={() => go(v.id)} data-view={v.id}>
                <span className="grow">{v.name}</span>
              </button>
              <button className="tool" title={`Edit view ${v.name}`} aria-label={`Edit view ${v.name}`} onClick={() => dialog({ kind: "view", id: v.id })}>
                <Icon name="edit" size={13} />
              </button>
            </li>
          ))}
          <li>
            <button className="add" onClick={() => dialog({ kind: "view" })}>
              <Icon name="plus" size={12} /> New view
            </button>
          </li>
        </ul>
      </Section>

      <Section id="location" title="Location">
        <div role="radiogroup" aria-label="Location">
          {PLACES.map((p) => (
            <label key={p.value} className={`pick ${only.location === p.value ? "active" : ""}`} data-location-filter={p.value}>
              <input type="radio" name="only-location" checked={only.location === p.value} onChange={() => setOnly({ location: p.value })} />
              <span className="grow">{WHERE_LABEL[p.value]}</span>
              <span className="loc">
                {p.icons.map((i) => (
                  <Icon key={i} name={i} size={14} />
                ))}
              </span>
            </label>
          ))}
        </div>
      </Section>

      {accounts.length > 0 && (
        <Section id="accounts" title="Accounts">
          {places.map((a) => (
            <label key={a.id} className="pick" data-account={a.name}>
              <input type="checkbox" checked={!accountsOff.includes(a.id)} onChange={(e) => setAccountsOff(e.target.checked ? accountsOff.filter((x) => x !== a.id) : [...accountsOff, a.id])} />
              <span className="grow" title={a.id === IMPORTED ? "Mail imported from files that no account has" : undefined}>
                {a.name}
              </span>
            </label>
          ))}
        </Section>
      )}

      <Section id="people" title="Address book" className="people">
        <PeoplePanel dialog={dialog} />
      </Section>
      <footer className="sidebar-foot">{status ? `${status.messages.toLocaleString()} messages` : ""}</footer>
    </nav>
  );
}
