// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useRef, useState } from "react";

import { act } from "./actions";
import { ask } from "./api";
import { useAutoCheck } from "./checkmail";
import { AccountsDialog } from "./components/AccountsDialog";
import { AddressBook } from "./components/AddressBook";
import { AttachmentGrid } from "./components/AttachmentGrid";
import { AttachmentViewer } from "./components/AttachmentViewer";
import { BoxDialog, TagDialog } from "./components/BoxDialog";
import { BulkDialog } from "./components/BulkDialog";
import { Menu, Splitter } from "./components/common";
import { ComposeDialog } from "./components/Compose";
import { FilterDialog } from "./components/FilterDialog";
import { FiltersDialog } from "./components/FiltersDialog";
import { ImportWizard } from "./components/ImportWizard";
import { LayoutEditor } from "./components/LayoutEditor";
import { MessageList, type ListHandle } from "./components/MessageList";
import { DuplicatesDialog, HelpDialog, OpsDialog, SettingsDialog } from "./components/MiscDialogs";
import { GroupDialog, PeopleMenu, RenameGroupDialog } from "./components/PeopleMenu";
import { Reader } from "./components/Reader";
import { ShowOnly } from "./components/ShowOnly";
import { Sidebar } from "./components/Sidebar";
import { TagMenu } from "./components/tags";
import { MODES, Toolbar } from "./components/Toolbar";
import { ViewBuilder } from "./components/ViewBuilder";
import type { ReplyKind } from "./generated/ReplyKind";
import { clamp, DEFAULT_PANES, MAX_SIDEBAR, MIN_LIST, MIN_READER, MIN_SIDEBAR, usePanes } from "./panes";
import { fullQuery } from "./results";
import { useStore, type Dialog } from "./store";
import { andQuery, idsQuery, layoutOf, plural } from "./util";
import { onMailLinks, onSent, PHONE } from "./windows";

function DialogHost({ d }: { d: Dialog }) {
  const s = useStore();
  switch (d.kind) {
    case "filter":
      return <FilterDialog messageId={d.messageId} ruleId={d.ruleId} boxId={d.boxId} query={d.query} />;
    case "filters":
      return <FiltersDialog />;
    case "box":
      return <BoxDialog id={d.id} />;
    case "tag":
      return <TagDialog id={d.id} />;
    case "view":
      return <ViewBuilder id={d.id} query={d.query} />;
    case "layout":
      return <LayoutEditor />;
    case "accounts":
      return <AccountsDialog />;
    case "import":
      return <ImportWizard />;
    case "contacts":
      return <AddressBook id={d.id} add={d.add} />;
    case "add_to_group":
      return (
        <GroupDialog
          label={d.label}
          people={d.people}
          recipients={d.recipients}
          attempt={s.attempt}
          onClose={s.close}
          onDone={(text) => {
            s.notify(text);
            s.peopleChanged();
            // The members of a group may be what the list is narrowed to.
            if (s.only.people.length) s.refresh();
          }}
        />
      );
    case "rename_group":
      return <RenameGroupDialog id={d.id} name={d.name} />;
    case "compose":
      return <ComposeDialog request={d.request} />;
    case "bulk":
      return <BulkDialog query={d.query} scope={d.scope} action={d.action} label={d.label} />;
    case "duplicates":
      return <DuplicatesDialog />;
    case "viewer":
      return <AttachmentViewer items={d.items} index={d.index} />;
    case "settings":
      return <SettingsDialog />;
    case "help":
      return <HelpDialog />;
    case "ops":
      return <OpsDialog />;
  }
}

function SelectionBar() {
  const s = useStore();
  if (s.selection.length < 2) return null;
  const query = idsQuery(s.selection);
  const quick = (action: "mark_read" | "mark_unread" | "flag" | "trash") => void act(s, s.selection, { action }, (n) => `${n} changed`);
  return (
    <div className="selection-bar" data-testid="selection-bar">
      <strong>{s.selection.length} selected</strong>
      <button onClick={() => quick("mark_read")}>Mark read</button>
      <button onClick={() => quick("flag")}>Flag</button>
      <button onClick={() => quick("trash")}>Trash</button>
      <TagMenu ids={s.selection} onChanged={s.refresh} />
      <Menu label="Box">
        {s.boxes.map((b) => (
          <button key={b.id} role="menuitem" onClick={() => void act(s, s.selection, { action: "move_to_box", box: b.id }, (n) => `Moved ${plural(n, "message")} to ${b.name}`)}>
            <span className="swatch" style={{ background: b.color ?? "var(--muted)" }} /> {b.name}
          </button>
        ))}
        <button role="menuitem" onClick={() => void act(s, s.selection, { action: "to_inbox" }, (n) => `${plural(n, "message")} back in the Inbox`)}>
          Back to Inbox
        </button>
      </Menu>
      <button onClick={() => s.open({ kind: "bulk", query, action: "move_to_device", label: `${s.selection.length} messages` })}>Move…</button>
      <button className="link" onClick={() => s.setSelection([])}>
        Clear
      </button>
    </div>
  );
}

function usePhone(): boolean {
  const [phone, setPhone] = useState(() => window.matchMedia(PHONE).matches);
  useEffect(() => {
    const mq = window.matchMedia(PHONE);
    const on = () => setPhone(mq.matches);
    mq.addEventListener("change", on);
    return () => mq.removeEventListener("change", on);
  }, []);
  return phone;
}

export function App() {
  const s = useStore();
  const { view, title, scope, search, dialogs } = s;
  const layout = layoutOf(view);
  const list = useRef<ListHandle>(null);
  const pendingG = useRef(false);
  const phone = usePhone();
  const [drawer, setDrawer] = useState(false);
  useAutoCheck();

  // A message was sent from a window of its own.
  const sent = useRef((_: number) => {});
  sent.current = (n) => {
    s.notify(`Sent to ${plural(n, "recipient")}`);
    s.refresh();
  };
  useEffect(() => onSent((n) => sent.current(n)), []);
  // A mail link opens a message to write, wherever it was clicked.
  const { compose } = s;
  useEffect(
    () =>
      onMailLinks((links) => {
        for (const link of links) void compose({ kind: "mailto", link });
      }),
    [compose],
  );

  // Pane sizes. While a line between panes is dragged, the size is set
  // on the frame directly, so the panes follow the pointer without the
  // lists being rendered again; it is saved when the line is let go.
  const { panes, save: savePanes } = usePanes();
  const frameEl = useRef<HTMLDivElement>(null);
  const mainEl = useRef<HTMLElement>(null);
  const shown = useRef<{ sidebar?: number; list?: number }>({});
  const showSidebar = (px: number) => {
    const room = (frameEl.current?.clientWidth ?? 1400) - MIN_LIST.right - MIN_READER.right;
    shown.current.sidebar = Math.round(clamp(px, MIN_SIDEBAR, Math.min(MAX_SIDEBAR, room)));
    frameEl.current?.style.setProperty("--sidebar-w", `${shown.current.sidebar}px`);
  };
  /** The list's share of the main area, from a size in px along `side`. */
  const showList = (side: "right" | "bottom", px: number) => {
    const el = mainEl.current;
    if (!el) return;
    const total = side === "right" ? el.clientWidth : el.clientHeight;
    if (total <= 0) return;
    shown.current.list = clamp(px, MIN_LIST[side], total - MIN_READER[side]) / total;
    frameEl.current?.style.setProperty("--list-size", `${(shown.current.list * 100).toFixed(2)}%`);
  };
  const listPx = () => (mainEl.current?.querySelector(".pane-list") as HTMLElement | null)?.getBoundingClientRect();

  const filter = andQuery(s.placeQuery, search);
  const conversation = layout.mode === "conversation";
  const grid = layout.mode === "grid";
  const grouping = conversation ? "thread" : (view?.grouping ?? null);
  const sort = conversation ? "date" : (view?.sort ?? null);
  // Attachment views sorted by message fields need a message sort key.
  const query = view ? fullQuery(filter, grouping, sort) : null;

  // Keyboard shortcuts (see the help dialog).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement;
      if (t.closest("input, textarea, select, [contenteditable]") || e.ctrlKey || e.metaKey || e.altKey) return;
      if (s.dialogs.length) {
        if (e.key === "Escape") s.close();
        return;
      }
      const go = (builtin: string) => {
        const v = s.views.find((x) => x.builtin === builtin);
        if (v) s.goTo({ viewId: v.id });
      };
      if (pendingG.current) {
        pendingG.current = false;
        if (e.key === "i") return go("inbox");
        if (e.key === "a") return go("all");
        if (e.key === "t") return go("attachments");
        if (e.key === "s") return go("sent");
        if (e.key === "d") return go("drafts");
      }
      const cur = s.current;
      const replyTo = async (kind: ReplyKind) => {
        if (cur !== null) await s.compose({ kind, message: cur });
      };
      switch (e.key) {
        case "j":
        case "ArrowDown":
          list.current?.move(1);
          break;
        case "k":
        case "ArrowUp":
          list.current?.move(-1);
          break;
        case "/":
          document.getElementById("search")?.focus();
          break;
        case "c":
          void s.compose({ kind: "new" });
          break;
        case "r":
          void replyTo("reply");
          break;
        case "a":
          void replyTo("reply_all");
          break;
        case "f":
          void replyTo("forward");
          break;
        case "l":
          if (cur !== null) s.open({ kind: "filter", messageId: cur });
          break;
        case "s":
        case "u": {
          const ids = s.selection.length ? s.selection : cur !== null ? [cur] : [];
          if (!ids.length) break;
          void (async () => {
            const r = await s.attempt(() => ask({ cmd: "search", args: { query: idsQuery(ids), target: "messages", limit: 1 } }, "search"));
            const m = r?.messages[0];
            if (!m) return;
            await s.attempt(() => ask({ cmd: "set_flags", args: e.key === "s" ? { ids, flagged: !m.is_flagged } : { ids, read: !m.is_read } }, "count"));
            s.refresh();
          })();
          break;
        }
        case "Delete":
        case "#": {
          const ids = s.selection.length ? s.selection : cur !== null ? [cur] : [];
          if (!ids.length) break;
          void (async () => {
            const done = act(s, ids, { action: "trash" }, (n) => `Moved ${n} to the trash`);
            list.current?.move(1);
            await done;
          })();
          break;
        }
        case "1":
        case "2":
        case "3":
        case "4":
          if (view) void s.saveView({ ...view, layout: { ...layout, mode: MODES[Number(e.key) - 1] } });
          break;
        case "g":
          pendingG.current = true;
          window.setTimeout(() => (pendingG.current = false), 1200);
          break;
        case "b":
          s.open({ kind: "bulk", query: filter || "in:all", scope, label: title });
          break;
        case "?":
          s.open({ kind: "help" });
          break;
        case "Escape":
          s.setSelection([]);
          break;
        default:
          return;
      }
      e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  // On a phone the reader takes the whole screen while a message is open.
  const reading = phone && s.current !== null;
  const showReader = phone ? reading : layout.reader !== "off" && (!grid || s.current !== null);
  const frame = ["app", phone && "phone", reading && "reading", phone && drawer && "drawer"].filter(Boolean).join(" ");
  const side = showReader && !phone && layout.reader !== "off" ? layout.reader : null;
  const listSize = side ? panes[side] : null;
  const vars = phone ? {} : { "--sidebar-w": `${panes.sidebar}px`, ...(listSize ? { "--list-size": `${(listSize * 100).toFixed(2)}%` } : {}) };

  return (
    <div className={frame} data-testid="app" ref={frameEl} style={vars as React.CSSProperties}>
      <Toolbar onMenu={phone ? () => setDrawer(true) : undefined} />
      <div className="body">
        {phone && drawer && <div className="drawer-backdrop" onClick={() => setDrawer(false)} />}
        <div
          className="sidebar-host"
        >
          {phone && (
            <div className="drawer-head">
              <button onClick={() => setDrawer(false)} aria-label="Close the menu">
                ← Back to the mail
              </button>
            </div>
          )}
          <Sidebar onGo={() => setDrawer(false)} />
        </div>
        {!phone && (
          <Splitter
            dir="col"
            label="Width of the sidebar"
            onDrag={(at) => showSidebar(at - (frameEl.current?.getBoundingClientRect().left ?? 0))}
            onStep={(by) => showSidebar((shown.current.sidebar ?? panes.sidebar) + by * 16)}
            onEnd={() => shown.current.sidebar !== undefined && void savePanes({ sidebar: shown.current.sidebar })}
            onReset={() => {
              shown.current.sidebar = undefined;
              void savePanes({ sidebar: DEFAULT_PANES.sidebar });
            }}
          />
        )}
        <main className={`main reader-${showReader ? layout.reader : "off"}`} ref={mainEl}>
          <div className="pane-list">
            <div className="scope-title">
              <h2>{title}</h2>
              {search && (
                <span className="chip">
                  {search}
                  <button aria-label="Clear search" onClick={() => s.setSearch("")}>
                    ×
                  </button>
                </span>
              )}
              {s.place.boxId && (
                <button className="link" onClick={() => s.open({ kind: "box", id: s.place.boxId })}>
                  Edit box
                </button>
              )}
              {view && !view.builtin && (
                <button className="link" onClick={() => s.open({ kind: "view", id: view.id })}>
                  Edit view
                </button>
              )}
            </div>
            <ShowOnly />
            <SelectionBar />
            {grid ? (
              <AttachmentGrid query={view ? fullQuery(filter, grouping, sort) : null} grouping={grouping} filterForMail={filter} />
            ) : (
              <MessageList query={view?.target === "attachments" ? fullQuery(filter, null, null) : query} layout={layout} grouping={view?.target === "attachments" ? null : grouping} handle={list} />
            )}
          </div>
          {side && (
            <Splitter
              dir={side === "right" ? "col" : "row"}
              label={side === "right" ? "Width of the message list" : "Height of the message list"}
              onDrag={(at) => {
                const r = mainEl.current?.getBoundingClientRect();
                if (r) showList(side, at - (side === "right" ? r.left : r.top));
              }}
              onStep={(by) => {
                const r = listPx();
                if (r) showList(side, (side === "right" ? r.width : r.height) + by * 16);
              }}
              onEnd={() => shown.current.list !== undefined && void savePanes({ [side]: shown.current.list })}
              onReset={() => {
                shown.current.list = undefined;
                frameEl.current?.style.removeProperty("--list-size");
                void savePanes({ [side]: null });
              }}
            />
          )}
          {showReader && phone && (
            <div className="phone-back">
              <button onClick={() => s.setCurrent(null)} aria-label="Back to the list">
                ← {title || "Back"}
              </button>
            </div>
          )}
          {showReader && <Reader layout={layout} />}
        </main>
      </div>
      <div className="notices" aria-live="polite">
        {s.notices.map((n) => (
          <div key={n.id} className={`notice ${n.error ? "error" : ""}`} role={n.error ? "alert" : "status"}>
            <span>{n.text}</span>
            {n.undo && (
              <button
                className="link"
                onClick={async () => {
                  s.dismiss(n.id);
                  await s.attempt(n.undo!);
                  s.notify("Undone");
                }}
              >
                Undo
              </button>
            )}
            <button className="link" aria-label="Dismiss" onClick={() => s.dismiss(n.id)}>
              ×
            </button>
          </div>
        ))}
      </div>
      {s.peopleMenu && <PeopleMenu request={s.peopleMenu} />}
      {/* All are kept, so that one opened over another brings it back as it was. */}
      {dialogs.map((d, i) => (
        <div key={i} className="dialog-layer" inert={i < dialogs.length - 1}>
          <DialogHost d={d} />
        </div>
      ))}
    </div>
  );
}
