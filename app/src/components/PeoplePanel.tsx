// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useVirtualizer } from "@tanstack/react-virtual";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";

import { ask } from "../api";
import { useRemembered } from "../fold";
import type { AddressFilter } from "../generated/AddressFilter";
import type { ContactGroup } from "../generated/ContactGroup";
import type { PeopleRecipients } from "../generated/PeopleRecipients";
import type { PeopleSort } from "../generated/PeopleSort";
import { copyText, dragPeople, plainly, recipientsOf } from "../people";
import { useStore, type Dialog, type PeopleRequest, type Person } from "../store";
import { plural, shortDate } from "../util";
import { AsyncButton, Icon } from "./common";
import { menuAt } from "./Popup";

const PAGE = 100;
/** The most people one Shift-click selects. */
const MOST = 1000;

/** A row of either book, or a group. */
export interface Row extends Person {
  name: string;
  address: string;
  /** The preferred address, if there is one. */
  first?: string;
  /** A group: how many are in it. */
  members?: number;
  /** In the collected book: when its newest mail is from, and how much there is. */
  info?: string;
  hidden: boolean;
  contactId: string | null;
}

type Fetch = (offset: number) => Promise<{ total: number; rows: Row[] }>;

type Attempt = <T>(p: () => Promise<T>) => Promise<T | undefined>;

/** Rows loaded a page at a time, as they come into view. `key` names the list; another key starts afresh. */
function usePages(key: string, version: number, fetch: Fetch, attempt: Attempt) {
  const pages = useRef(new Map<number, Row[]>());
  const pending = useRef(new Map<number, Promise<void>>());
  const generation = useRef(0);
  const [total, setTotal] = useState<number | null>(null);
  const [, setTick] = useState(0);
  const fetcher = useRef(fetch);
  fetcher.current = fetch;

  const load = useCallback(
    (page: number): Promise<void> => {
      if (pages.current.has(page)) return Promise.resolve();
      const busy = pending.current.get(page);
      if (busy) return busy;
      const gen = generation.current;
      const p = attempt(() => fetcher.current(page * PAGE)).then((r) => {
        if (gen !== generation.current) return;
        pending.current.delete(page);
        if (!r) return;
        pages.current.set(page, r.rows);
        setTotal(r.total);
        setTick((t) => t + 1);
      });
      pending.current.set(page, p);
      return p;
    },
    [attempt],
  );

  useEffect(() => {
    generation.current += 1;
    pages.current = new Map();
    pending.current = new Map();
    void load(0);
  }, [key, version, load]);

  const row = (i: number): Row | undefined => pages.current.get(Math.floor(i / PAGE))?.[i % PAGE];
  /** Load the rows in [from, to]. */
  const want = async (from: number, to: number) => {
    const wanted: Promise<void>[] = [];
    for (let p = Math.floor(from / PAGE); p <= Math.floor(to / PAGE); p++) wanted.push(load(p));
    await Promise.all(wanted);
  };
  return { total, row, want };
}

interface Criteria {
  domain: string;
  automatic: boolean;
  never_written: boolean;
  fewer: string;
  since: string;
}
const NO_CRITERIA: Criteria = { domain: "", automatic: false, never_written: false, fewer: "", since: "" };

/** A date typed as YYYY, YYYY-MM or YYYY-MM-DD, as Unix seconds (local time). */
export function parseDay(text: string): number | undefined {
  const m = /^(\d{4})(?:-(\d{1,2}))?(?:-(\d{1,2}))?$/.exec(text.trim());
  if (!m) return undefined;
  const t = new Date(Number(m[1]), Number(m[2] ?? 1) - 1, Number(m[3] ?? 1)).getTime();
  return Number.isNaN(t) ? undefined : Math.floor(t / 1000);
}

/** Who is selected, and what they give when it is ready. */
export interface Choice {
  people: Person[];
  given: PeopleRecipients | null;
}

/**
 * The two address books as a list to choose people from. A click selects;
 * what is done with the selection is up to where the list is shown.
 */
export function PeopleBook({
  attempt,
  notify,
  version,
  onUse,
  actions,
  tools,
  onMenu,
  manage,
}: {
  attempt: Attempt;
  notify: (text: string) => void;
  /** Another number when the books may have changed. */
  version: number;
  /** Double click or Enter: write to them, or add them to the message. */
  onUse: (r: PeopleRecipients) => void;
  /** The buttons for the selection. */
  actions: (c: Choice) => ReactNode;
  /** The buttons of a row, shown on hover. */
  tools?: (r: Row) => ReactNode;
  onMenu?: (r: PeopleRequest) => void;
  /** Where the books are looked after too: hiding, and new contacts. */
  manage?: { newContact: () => void; changed: () => void };
}) {
  const [book, setBook] = useRemembered<"personal" | "collected">("people.book", "personal");
  const [sort, setSort] = useRemembered<PeopleSort>("people.sort", "name");
  const [typed, setTyped] = useState("");
  const [text, setText] = useState("");
  const [showHidden, setHidden] = useState(false);
  const [filtering, setFiltering] = useState(false);
  const [criteria, setCriteria] = useState<Criteria>(NO_CRITERIA);
  // Only the members of this group.
  const [group, setGroup] = useState<{ id: string; name: string } | null>(null);
  const [allGroups, setAllGroups] = useState<ContactGroup[]>([]);
  const [picked, setPicked] = useState<Person[]>([]);
  const [given, setGiven] = useState<PeopleRecipients | null>(null);
  const collected = book === "collected";
  const hidden = !!manage && showHidden;

  useEffect(() => {
    const t = window.setTimeout(() => setText(typed), 200);
    return () => window.clearTimeout(t);
  }, [typed]);

  const c = filtering ? criteria : NO_CRITERIA;
  const fewer = Number.parseInt(c.fewer, 10);
  const filter: AddressFilter = {
    text,
    domain: c.domain.trim() || undefined,
    automatic: c.automatic,
    never_written: c.never_written,
    seen_fewer: Number.isFinite(fewer) ? fewer : undefined,
    not_seen_since: parseDay(c.since),
    hidden,
  };
  const narrowed = !!(text.trim() || filter.domain || filter.automatic || filter.never_written || filter.seen_fewer !== undefined || filter.not_seen_since !== undefined);

  // Something typed that is not a number or a date narrows nothing, so
  // nothing may be done to "all shown" while it stands there.
  const unclear = { fewer: c.fewer.trim() !== "" && !/^\d+$/.test(c.fewer.trim()), since: c.since.trim() !== "" && parseDay(c.since) === undefined };

  // The groups come first among the contacts.
  useEffect(() => {
    if (collected) return;
    void attempt(async () => {
      const all = await ask({ cmd: "list_contact_groups" }, "contact_groups");
      setAllGroups(all);
      // Renamed, or deleted while its members were shown.
      setGroup((g) => g && (all.find((x) => x.id === g.id) ?? null));
    });
  }, [collected, version, attempt]);
  const wanted = text.trim().toLowerCase();
  const groups = collected || group ? [] : allGroups.filter((g) => g.name.toLowerCase().includes(wanted));

  const key = JSON.stringify(collected ? ["c", sort, filter] : ["p", sort, text, group?.id]);
  const list = usePages(
    key,
    version,
    async (offset) => {
      if (collected) {
        const r = await ask({ cmd: "list_addresses", args: { filter, sort, offset, limit: PAGE } }, "addresses");
        return {
          total: r.total,
          rows: r.addresses.map((a) => ({
            key: a.address,
            label: a.name || a.address,
            name: a.name,
            address: a.address,
            first: a.address,
            info: `${plural(a.seen, "message")}${a.last_seen ? `, the last ${shortDate(a.last_seen)}` : ""}`,
            hidden: a.hidden,
            contactId: a.contact_id,
          })),
        };
      }
      const r = await ask({ cmd: "list_contacts", args: { text, sort, offset, limit: PAGE, group: group?.id } }, "contacts");
      return {
        total: r.total,
        rows: r.contacts.map((p) => {
          const address = p.addresses.map((a) => a.address).join(", ");
          return { key: p.id, label: p.display_name || address || "(no name)", name: p.display_name, address, first: p.addresses[0]?.address, hidden: false, contactId: p.id };
        }),
      };
    },
    attempt,
  );
  const rowAt = (i: number): Row | undefined => {
    const g = groups[i];
    if (g) return { key: g.id, label: g.name, name: g.name, address: "", members: g.members, hidden: false, contactId: null };
    return list.row(i - groups.length);
  };

  const scroller = useRef<HTMLDivElement>(null);
  const total = (list.total ?? 0) + groups.length;
  const v = useVirtualizer({ count: total, getScrollElement: () => scroller.current, estimateSize: () => 40, overscan: 8 });
  const items = v.getVirtualItems();
  const first = items[0]?.index ?? 0;
  const last = items[items.length - 1]?.index ?? 0;
  const load = (from: number, to: number) => list.want(Math.max(0, from - groups.length), Math.max(0, Math.min(to, total - 1) - groups.length));
  useEffect(() => {
    if (total > 0) void load(first, last);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [first, last, total, key, version]);

  // Where a Shift-click starts from; another list has another order. The
  // cursor is the row the keyboard is at.
  const anchor = useRef<number | null>(null);
  const [cursor, setCursor] = useState<number | null>(null);
  const focusAt = useRef<number | null>(null);
  useEffect(() => {
    anchor.current = null;
    setCursor(null);
    scroller.current?.scrollTo({ top: 0 });
  }, [key]);
  useEffect(() => {
    // The row to go to is there only after the list has scrolled.
    if (focusAt.current === null) return;
    const el = scroller.current?.querySelector<HTMLElement>(`[data-index="${focusAt.current}"] .who`);
    if (!el) return;
    focusAt.current = null;
    el.focus({ preventScroll: true });
  });

  // What the selection gives is asked for at once: a drag and a copy must
  // have their text the moment they start.
  const keys = picked.map((p) => p.key);
  const chosen = JSON.stringify(keys);
  useEffect(() => {
    setGiven(null);
    if (!keys.length) return;
    let live = true;
    recipientsOf(keys).then(
      (r) => live && setGiven(r),
      // Someone in it has been deleted.
      () => live && setPicked([]),
    );
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [chosen, version]);
  // The same for a row that is not selected, from when the pointer comes to it.
  const pressed = useRef<{ key: string; r: PeopleRecipients | null } | null>(null);
  const prepare = (r: Row) => {
    if (isOn(r) || pressed.current?.key === r.key) return;
    const p: { key: string; r: PeopleRecipients | null } = { key: r.key, r: null };
    pressed.current = p;
    recipientsOf([r.key]).then(
      (x) => (p.r = x),
      () => {},
    );
  };

  const person = (r: Row): Person => ({ key: r.key, label: r.label });
  const isOn = (r: Row) => picked.some((p) => p.key === r.key);
  const toggle = (i: number, r: Row) => {
    anchor.current = i;
    setPicked(isOn(r) ? picked.filter((p) => p.key !== r.key) : [...picked, person(r)]);
  };
  const choose = async (i: number, r: Row, e: { shiftKey: boolean; ctrlKey: boolean; metaKey: boolean }) => {
    setCursor(i);
    if (e.shiftKey && anchor.current !== null) {
      const a = Math.min(anchor.current, i);
      const b = Math.min(Math.max(anchor.current, i), a + MOST - 1);
      await load(a, b);
      const people: Person[] = [];
      for (let k = a; k <= b; k++) {
        const x = rowAt(k);
        if (x) people.push(person(x));
      }
      setPicked(people);
      if (Math.max(anchor.current, i) > b) notify(`Only the first ${MOST.toLocaleString()} are selected`);
    } else if (e.ctrlKey || e.metaKey) toggle(i, r);
    else {
      anchor.current = i;
      setPicked([person(r)]);
    }
  };

  const use = (r: Row, whole: boolean) =>
    void attempt(async () => {
      const got = await recipientsOf(whole && isOn(r) ? keys : [r.key]);
      if (got.recipients.length) onUse(got);
      else notify(`${r.label} has no address`);
    });
  const copy = () => {
    if (!given?.recipients.length) return;
    void attempt(async () => {
      await copyText(given.text);
      notify(`Copied ${plural(given.recipients.length, "address", "addresses")}`);
    });
  };
  const go = async (i: number, shift: boolean) => {
    const to = Math.max(0, Math.min(total - 1, i));
    await load(to, to);
    const r = rowAt(to);
    if (!r) return;
    v.scrollToIndex(to, { align: "auto" });
    focusAt.current = to;
    await choose(to, r, { shiftKey: shift, ctrlKey: false, metaKey: false });
  };
  const onKey = (i: number, r: Row, e: React.KeyboardEvent) => {
    const cmd = e.ctrlKey || e.metaKey;
    if (e.key === "ArrowDown") void go(i + 1, e.shiftKey);
    else if (e.key === "ArrowUp") void go(i - 1, e.shiftKey);
    else if (e.key === "Home") void go(0, e.shiftKey);
    else if (e.key === "End") void go(total - 1, e.shiftKey);
    else if (e.key === "Enter") use(r, true);
    else if (e.key === " ") toggle(i, r);
    else if (e.key === "Escape" && picked.length) setPicked([]);
    else if (cmd && e.key.toLowerCase() === "c") copy();
    else return;
    // Not for the message list.
    e.preventDefault();
    e.stopPropagation();
  };

  // Everything the filter finds, not only what is in view; counted first.
  const hideAll = async () => {
    const cmd = hidden ? "unhide_addresses" : "hide_addresses";
    const dry = await attempt(() => ask({ cmd, args: { filter, dry_run: true } }, "count"));
    if (!dry) return;
    const n = plural(dry.count, "address", "addresses");
    if (!window.confirm(hidden ? `Show ${n} in the collected address book again?` : `Hide ${n} from the collected address book?\n\nNo mail is changed, and "Show hidden" finds them again.`)) return;
    const r = await attempt(() => ask({ cmd, args: { filter, dry_run: false } }, "count"));
    if (r) notify(`${hidden ? "Showing" : "Hid"} ${plural(r.count, "address", "addresses")}`);
    manage?.changed();
  };
  const set = (patch: Partial<Criteria>) => setCriteria((x) => ({ ...x, ...patch }));
  const tabStop = cursor !== null && cursor >= first && cursor <= last ? cursor : first;

  return (
    <div className="people-panel" data-testid="people">
      <div className="tabs" role="tablist" aria-label="Address book">
        {(["personal", "collected"] as const).map((b) => (
          <button key={b} role="tab" aria-selected={book === b} className={book === b ? "active" : ""} onClick={() => setBook(b)} title={b === "personal" ? "The contacts you have added, and your groups" : "Everyone found in your mail"}>
            {b === "personal" ? "Personal" : "Collected"}
          </button>
        ))}
      </div>
      <div className="people-tools">
        <input
          type="search"
          value={typed}
          onChange={(e) => setTyped(e.target.value)}
          onKeyDown={(e) => {
            if (e.key !== "ArrowDown" || !total) return;
            e.preventDefault();
            void go(0, false);
          }}
          placeholder="Find a person"
          aria-label="Find a person"
          spellCheck={false}
        />
        {collected && (
          <button className={`icon-button ${filtering ? "active" : ""}`} aria-pressed={filtering} aria-label="Filter addresses" title="Filter addresses" onClick={() => setFiltering(!filtering)}>
            <Icon name="filter" size={14} />
          </button>
        )}
      </div>
      {collected && filtering && (
        <div className="address-filter" role="group" aria-label="Address filter">
          <label>
            <span>Domain</span>
            <input value={criteria.domain} onChange={(e) => set({ domain: e.target.value })} placeholder="example.com" spellCheck={false} aria-label="Domain" />
          </label>
          <label>
            <span>In fewer than</span>
            <input value={criteria.fewer} onChange={(e) => set({ fewer: e.target.value })} inputMode="numeric" className="short" aria-invalid={unclear.fewer} aria-label="Fewer mails than" />
            <span>mails</span>
          </label>
          <label>
            <span>Not seen since</span>
            <input value={criteria.since} onChange={(e) => set({ since: e.target.value })} placeholder="2020-01-31" aria-label="Not seen since" aria-invalid={unclear.since} />
          </label>
          <label className="check">
            <input type="checkbox" checked={criteria.automatic} onChange={(e) => set({ automatic: e.target.checked })} /> Automatic senders
          </label>
          <label className="check">
            <input type="checkbox" checked={criteria.never_written} onChange={(e) => set({ never_written: e.target.checked })} /> Never written to
          </label>
        </div>
      )}
      <div className="people-status">
        <select value={sort} onChange={(e) => setSort(e.target.value as PeopleSort)} aria-label="Sort people" title="Sort by name, or with the newest mail first">
          <option value="name">By name</option>
          <option value="recent">Recent first</option>
        </select>
        {manage &&
          (collected ? (
            <label className="check">
              <input type="checkbox" checked={hidden} onChange={(e) => setHidden(e.target.checked)} /> Show hidden
            </label>
          ) : (
            <button className="link" onClick={manage.newContact}>
              New contact
            </button>
          ))}
      </div>
      {group && !collected && (
        <div className="people-status">
          <span className="chip" data-testid="members-of">
            <span className="chip-text">Members of {group.name}</span>
            <button aria-label="Show all contacts" onClick={() => setGroup(null)}>
              ×
            </button>
          </span>
        </div>
      )}
      {/* Always there: a list that moves would put a double click on another row. */}
      <div className="people-actions" role="toolbar" aria-label="With the selected people">
        {actions({ people: picked, given })}
      </div>
      <div className="people-status">
        <span className="count" data-testid="people-count">
          {picked.length
            ? `${picked.length.toLocaleString()} selected`
            : list.total === null
              ? ""
              : collected
                ? plural(total, "address", "addresses")
                : [groups.length && plural(groups.length, "group"), plural(list.total, "person", "people")].filter(Boolean).join(", ")}
        </span>
        {picked.length > 0 ? (
          <span>
            {onMenu && (
              <button
                className="link"
                aria-haspopup="menu"
                title="More that can be done with the selected people"
                onClick={(e) => {
                  const r = e.currentTarget.getBoundingClientRect();
                  onMenu({ at: { x: r.left, y: r.bottom + 2 }, people: keys, label: picked.length === 1 ? picked[0].label : `${picked.length} selected` });
                }}
              >
                More…
              </button>
            )}
            <button className="link" onClick={() => setPicked([])}>
              Clear
            </button>
          </span>
        ) : (
          manage &&
          collected &&
          narrowed &&
          total > 0 &&
          !unclear.fewer &&
          !unclear.since && (
            <AsyncButton className="link" onClick={hideAll}>
              {hidden ? "Show all shown…" : "Hide all shown…"}
            </AsyncButton>
          )
        )}
      </div>
      <div className="people-list" ref={scroller} role="list" aria-label={collected ? "Collected addresses" : "Personal contacts"} tabIndex={-1}>
        {list.total !== null && total === 0 && (
          <p className="muted">{collected ? (hidden ? "No hidden addresses." : "Nobody found.") : text || group ? "Nobody found." : "Nobody here yet. Add people from Collected, or make a new contact."}</p>
        )}
        <div style={{ height: v.getTotalSize(), position: "relative" }}>
          {items.map((it) => {
            const r = rowAt(it.index);
            return (
              <div key={it.key} data-index={it.index} className="vrow" style={{ transform: `translateY(${it.start}px)`, height: 40 }} role="listitem">
                {r && (
                  <div
                    className={`person ${isOn(r) ? "active" : ""}`}
                    data-person={r.address || undefined}
                    data-group={r.members === undefined ? undefined : r.name}
                    title={[r.name, r.address, r.info].filter(Boolean).join("\n")}
                    draggable
                    onPointerEnter={() => prepare(r)}
                    onPointerDown={() => prepare(r)}
                    onDragStart={(e) => {
                      const got = isOn(r) ? given : pressed.current?.key === r.key ? pressed.current.r : null;
                      if (got?.recipients.length) dragPeople(e, got);
                      // Not known yet: one person can go without the core's word for it.
                      else if (!got && r.first && (!isOn(r) || picked.length === 1)) dragPeople(e, plainly({ name: r.name, address: r.first }));
                      else e.preventDefault();
                    }}
                    onDoubleClick={(e) => !(e.target as Element).closest("input, button") && use(r, false)}
                    onContextMenu={(e) => {
                      if (!onMenu) return;
                      e.preventDefault();
                      const on = isOn(r) && picked.length > 1;
                      onMenu({
                        at: menuAt(e),
                        people: on ? keys : [r.key],
                        label: on ? `${picked.length} selected` : r.label,
                        collected: collected && !on ? { hidden: r.hidden } : undefined,
                        showMembers: r.members !== undefined && !on ? () => setGroup({ id: r.key, name: r.name }) : undefined,
                      });
                    }}
                  >
                    <input type="checkbox" tabIndex={-1} checked={isOn(r)} onChange={() => toggle(it.index, r)} aria-label={`Select ${r.label}`} />
                    <div className="who" role="button" tabIndex={it.index === tabStop ? 0 : -1} aria-pressed={isOn(r)} onClick={(e) => void choose(it.index, r, e)} onKeyDown={(e) => onKey(it.index, r, e)}>
                      <span className="name">{r.name || r.address}</span>
                      {r.members !== undefined ? <small>{plural(r.members, "member")}</small> : r.name && <small>{r.address || "no address"}</small>}
                    </div>
                    {r.members !== undefined && (
                      <span className="in-personal">
                        <Icon name="group" size={14} title="Group" />
                      </span>
                    )}
                    {collected && r.contactId && (
                      <span className="in-personal">
                        <Icon name="person" size={13} title="In Personal" />
                      </span>
                    )}
                    {tools && <span className="person-tools">{tools(r)}</span>}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}

/** The address book in the left pane: write to people, copy and drag them, show their mail. */
export function PeoplePanel({ dialog }: { dialog: (d: Dialog) => void }) {
  const s = useStore();
  return (
    <PeopleBook
      attempt={s.attempt}
      notify={s.notify}
      version={s.version + s.peopleVersion}
      onUse={(r) => void s.writeTo(r)}
      onMenu={s.setPeopleMenu}
      manage={{ newContact: () => dialog({ kind: "contacts", add: { name: "", address: "" } }), changed: s.peopleChanged }}
      actions={({ people, given }) => {
        const none = !given?.recipients.length;
        return (
          <>
            <button disabled={none} onClick={() => given && void s.writeTo(given)} title="Write to the selected people">
              Write
            </button>
            <button disabled={none} onClick={() => given && void s.copyPeople(given)} title="Copy their names and addresses">
              Copy
            </button>
            <button disabled={!people.length} onClick={() => s.setOnly({ people })} title="Show only messages from or to them">
              Show messages
            </button>
          </>
        );
      }}
      tools={(r) => (
        <>
          {r.members !== 0 && (
            <AsyncButton label={`Write to ${r.label}`} title="Write" onClick={() => s.attempt(async () => s.writeTo(await recipientsOf([r.key])))}>
              <Icon name="mail" size={14} />
            </AsyncButton>
          )}
          {r.members === undefined && !r.contactId && (
            <button aria-label={`Add ${r.label} to Personal`} title="Add to Personal" onClick={() => dialog({ kind: "contacts", add: { name: r.name, address: r.address } })}>
              <Icon name="person-add" size={14} />
            </button>
          )}
          {r.members === undefined && r.key.includes("@") && (
            <AsyncButton
              label={`${r.hidden ? "Show" : "Hide"} ${r.label}`}
              title={r.hidden ? "Show" : "Hide"}
              onClick={async () => {
                await s.attempt(() => ask({ cmd: r.hidden ? "unhide_address" : "hide_address", args: { address: r.address } }, "done"));
                s.peopleChanged();
              }}
            >
              <Icon name={r.hidden ? "show" : "hide"} size={14} />
            </AsyncButton>
          )}
          {!r.key.includes("@") && r.members === undefined && (
            <button aria-label={`Edit ${r.label}`} title="Edit" onClick={() => dialog({ kind: "contacts", id: r.key })}>
              <Icon name="edit" size={13} />
            </button>
          )}
        </>
      )}
    />
  );
}
