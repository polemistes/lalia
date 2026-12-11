// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useVirtualizer } from "@tanstack/react-virtual";
import { useCallback, useEffect, useRef, useState } from "react";

import { ask } from "../api";
import { useRemembered } from "../fold";
import type { AddressFilter } from "../generated/AddressFilter";
import type { PeopleSort } from "../generated/PeopleSort";
import { useStore, type Dialog, type Person } from "../store";
import { plural, shortDate } from "../util";
import { AsyncButton, Icon } from "./common";

const PAGE = 100;
/** The most people one Shift-click selects. */
const MOST = 1000;

/** A row of either book. */
interface Row extends Person {
  name: string;
  address: string;
  /** In the collected book: when its newest mail is from, and how much there is. */
  info?: string;
  hidden: boolean;
  contactId: string | null;
}

type Fetch = (offset: number) => Promise<{ total: number; rows: Row[] }>;

/** Rows loaded a page at a time, as they come into view. `key` names the list; another key starts afresh. */
function usePages(key: string, version: number, fetch: Fetch) {
  const { attempt } = useStore();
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

/** The two address books: choose people to show only their mail, and look after the collected book. */
export function PeoplePanel({ dialog }: { dialog: (d: Dialog) => void }) {
  const s = useStore();
  const { only, setOnly, attempt } = s;
  const [book, setBook] = useRemembered<"personal" | "collected">("people.book", "personal");
  const [sort, setSort] = useRemembered<PeopleSort>("people.sort", "name");
  const [typed, setTyped] = useState("");
  const [text, setText] = useState("");
  const [hidden, setHidden] = useState(false);
  const [filtering, setFiltering] = useState(false);
  const [criteria, setCriteria] = useState<Criteria>(NO_CRITERIA);
  // Goes up when a change made here must show.
  const [changes, setChanges] = useState(0);
  const collected = book === "collected";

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

  const key = JSON.stringify(collected ? ["c", sort, filter] : ["p", sort, text]);
  const list = usePages(key, s.version + changes, async (offset) => {
    if (collected) {
      const r = await ask({ cmd: "list_addresses", args: { filter, sort, offset, limit: PAGE } }, "addresses");
      return {
        total: r.total,
        rows: r.addresses.map((a) => ({
          key: a.address,
          label: a.name || a.address,
          name: a.name,
          address: a.address,
          info: `${plural(a.seen, "message")}${a.last_seen ? `, the last ${shortDate(a.last_seen)}` : ""}`,
          hidden: a.hidden,
          contactId: a.contact_id,
        })),
      };
    }
    const r = await ask({ cmd: "list_contacts", args: { text, sort, offset, limit: PAGE } }, "contacts");
    return {
      total: r.total,
      rows: r.contacts.map((p) => {
        const address = p.addresses.map((a) => a.address).join(", ");
        return { key: p.id, label: p.display_name || address || "(no name)", name: p.display_name, address, hidden: false, contactId: p.id };
      }),
    };
  });

  const scroller = useRef<HTMLDivElement>(null);
  const total = list.total ?? 0;
  const v = useVirtualizer({ count: total, getScrollElement: () => scroller.current, estimateSize: () => 40, overscan: 8 });
  const items = v.getVirtualItems();
  const first = items[0]?.index ?? 0;
  const last = items[items.length - 1]?.index ?? 0;
  useEffect(() => {
    if (total > 0) void list.want(first, Math.min(last, total - 1));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [first, last, total, key, s.version, changes]);

  // Where a Shift-click starts from; another list has another order.
  const anchor = useRef<number | null>(null);
  useEffect(() => {
    anchor.current = null;
    scroller.current?.scrollTo({ top: 0 });
  }, [key]);

  const person = (r: Row): Person => ({ key: r.key, label: r.label });
  const isOn = (r: Row) => only.people.some((p) => p.key === r.key);
  const toggle = (i: number, r: Row) => {
    anchor.current = i;
    setOnly({ people: isOn(r) ? only.people.filter((p) => p.key !== r.key) : [...only.people, person(r)] });
  };
  const choose = async (i: number, r: Row, e: React.MouseEvent) => {
    if (e.shiftKey && anchor.current !== null) {
      const a = Math.min(anchor.current, i);
      const b = Math.min(Math.max(anchor.current, i), a + MOST - 1);
      await list.want(a, b);
      const people: Person[] = [];
      for (let k = a; k <= b; k++) {
        const x = list.row(k);
        if (x) people.push(person(x));
      }
      setOnly({ people });
      if (Math.max(anchor.current, i) > b) s.notify(`Only the first ${MOST.toLocaleString()} are selected`);
    } else if (e.ctrlKey || e.metaKey) toggle(i, r);
    else {
      anchor.current = i;
      setOnly({ people: [person(r)] });
    }
  };

  const changed = () => setChanges((n) => n + 1);
  const hideOne = async (r: Row) => {
    await attempt(() => ask({ cmd: r.hidden ? "unhide_address" : "hide_address", args: { address: r.address } }, "done"));
    changed();
  };
  // Everything the filter finds, not only what is in view; counted first.
  const hideAll = async () => {
    const cmd = hidden ? "unhide_addresses" : "hide_addresses";
    const dry = await attempt(() => ask({ cmd, args: { filter, dry_run: true } }, "count"));
    if (!dry) return;
    const n = plural(dry.count, "address", "addresses");
    if (!window.confirm(hidden ? `Show ${n} in the collected address book again?` : `Hide ${n} from the collected address book?\n\nNo mail is changed, and "Show hidden" finds them again.`)) return;
    const r = await attempt(() => ask({ cmd, args: { filter, dry_run: false } }, "count"));
    if (r) s.notify(`${hidden ? "Showing" : "Hid"} ${plural(r.count, "address", "addresses")}`);
    changed();
  };
  const set = (patch: Partial<Criteria>) => setCriteria((x) => ({ ...x, ...patch }));

  return (
    <div className="people-panel" data-testid="people">
      <div className="tabs" role="tablist" aria-label="Address book">
        {(["personal", "collected"] as const).map((b) => (
          <button key={b} role="tab" aria-selected={book === b} className={book === b ? "active" : ""} onClick={() => setBook(b)} title={b === "personal" ? "The contacts you have added" : "Everyone found in your mail"}>
            {b === "personal" ? "Personal" : "Collected"}
          </button>
        ))}
      </div>
      <div className="people-tools">
        <input type="search" value={typed} onChange={(e) => setTyped(e.target.value)} placeholder="Find a person" aria-label="Find a person" spellCheck={false} />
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
        {collected ? (
          <label className="check">
            <input type="checkbox" checked={hidden} onChange={(e) => setHidden(e.target.checked)} /> Show hidden
          </label>
        ) : (
          <button className="link" onClick={() => dialog({ kind: "contacts", add: { name: "", address: "" } })}>
            New contact
          </button>
        )}
      </div>
      <div className="people-status">
        <span className="count" data-testid="people-count">
          {list.total === null ? "" : collected ? plural(total, "address", "addresses") : plural(total, "person", "people")}
        </span>
        {collected && narrowed && total > 0 && !unclear.fewer && !unclear.since && (
          <AsyncButton className="link" onClick={hideAll}>
            {hidden ? "Show all shown…" : "Hide all shown…"}
          </AsyncButton>
        )}
      </div>
      <div className="people-list" ref={scroller} role="list" aria-label={collected ? "Collected addresses" : "Personal contacts"} tabIndex={-1}>
        {list.total === 0 && <p className="muted">{collected ? (hidden ? "No hidden addresses." : "Nobody found.") : text ? "Nobody found." : "Nobody here yet. Add people from Collected, or make a new contact."}</p>}
        <div style={{ height: v.getTotalSize(), position: "relative" }}>
          {items.map((it) => {
            const r = list.row(it.index);
            return (
              <div key={it.key} className="vrow" style={{ transform: `translateY(${it.start}px)`, height: 40 }} role="listitem">
                {r && (
                  <div className={`person ${isOn(r) ? "active" : ""}`} data-person={r.address} title={[r.name, r.address, r.info].filter(Boolean).join("\n")}>
                    <input type="checkbox" checked={isOn(r)} onChange={() => toggle(it.index, r)} aria-label={`Show only mail with ${r.label}`} />
                    <button className="who" aria-pressed={isOn(r)} onClick={(e) => void choose(it.index, r, e)}>
                      <span className="name">{r.name || r.address}</span>
                      {r.name && <small>{r.address}</small>}
                    </button>
                    {collected && r.contactId && (
                      <span className="in-personal">
                        <Icon name="person" size={13} title="In Personal" />
                      </span>
                    )}
                    <span className="person-tools">
                      {collected && !r.contactId && (
                        <button aria-label={`Add ${r.label} to Personal`} title="Add to Personal" onClick={() => dialog({ kind: "contacts", add: { name: r.name, address: r.address } })}>
                          <Icon name="person-add" size={14} />
                        </button>
                      )}
                      {collected && (
                        <AsyncButton label={`${r.hidden ? "Show" : "Hide"} ${r.label}`} title={r.hidden ? "Show" : "Hide"} onClick={() => hideOne(r)}>
                          <Icon name={r.hidden ? "show" : "hide"} size={14} />
                        </AsyncButton>
                      )}
                      {!collected && (
                        <button aria-label={`Edit ${r.label}`} title="Edit" onClick={() => dialog({ kind: "contacts", id: r.key })}>
                          <Icon name="edit" size={13} />
                        </button>
                      )}
                    </span>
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
