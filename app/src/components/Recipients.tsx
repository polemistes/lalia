// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { ask } from "../api";
import type { Contact } from "../generated/Contact";
import type { FoundRecipient } from "../generated/FoundRecipient";
import type { ParsedRecipient } from "../generated/ParsedRecipient";
import type { PeopleRecipients } from "../generated/PeopleRecipients";
import type { Recipient } from "../generated/Recipient";
import { copyText, dragPeople, droppedPeople, mayHoldPeople, plainly, recipientsOf } from "../people";
import { plural } from "../util";
import { Icon } from "./common";
import { Item, menuAt, Popup, type At } from "./Popup";

export type FieldName = "to" | "cc" | "bcc";
const FIELDS: FieldName[] = ["to", "cc", "bcc"];
const LABEL: Record<FieldName, string> = { to: "To", cc: "Cc", bcc: "Bcc" };

/** One recipient in a field. */
export interface Block {
  id: number;
  name: string;
  address: string;
  /** Why nothing can be sent to it. */
  problem?: string | null;
}

export type Blocks = Record<FieldName, Block[]>;

const plain = ({ name, address }: Block): Recipient => ({ name, address });

/** The recipients of a message being written, and what is typed in the fields. */
export function useRecipients(onError: (e: unknown) => void) {
  const [blocks, setBlocks] = useState<Blocks>({ to: [], cc: [], bcc: [] });
  const [typed, setTypedState] = useState<Record<FieldName, string>>({ to: "", cc: "", bcc: "" });
  // One that was already there when it was added again: shown for a moment.
  const [flash, setFlash] = useState<number | null>(null);
  // The newest, also before the next render: "Send" must not miss any.
  const now = useRef({ blocks, typed });
  const nextId = useRef(1);
  // Texts being read by the core, one after the other.
  const reading = useRef<Promise<void>>(Promise.resolve());
  const failed = useRef(onError);
  failed.current = onError;

  const actions = useMemo(() => {
    const change = (f: (b: Blocks) => Blocks) => {
      now.current.blocks = f(now.current.blocks);
      setBlocks(now.current.blocks);
    };
    const setTyped = (field: FieldName, text: string) => {
      now.current.typed = { ...now.current.typed, [field]: text };
      setTypedState(now.current.typed);
    };
    const all = () => FIELDS.flatMap((f) => now.current.blocks[f]);
    /** Add people to a field. One who is in the message already is not added again. */
    const add = (field: FieldName, list: (Recipient | ParsedRecipient)[]) => {
      const there = new Map(all().map((b) => [b.address.toLowerCase(), b.id]));
      const fresh: Block[] = [];
      for (const r of list) {
        const key = r.address.toLowerCase();
        const known = there.get(key);
        if (known !== undefined) {
          setFlash(known);
          window.setTimeout(() => setFlash((x) => (x === known ? null : x)), 900);
          continue;
        }
        const b: Block = { id: nextId.current++, name: r.name, address: r.address, problem: "problem" in r ? r.problem : null };
        there.set(key, b.id);
        fresh.push(b);
      }
      if (fresh.length) change((x) => ({ ...x, [field]: [...x[field], ...fresh] }));
    };
    /**
     * Read a text and add who is in it. When there is no address in it at
     * all, `none` gets it back instead.
     */
    const read = (field: FieldName, text: string, none?: () => void): Promise<void> => {
      reading.current = reading.current.then(async () => {
        try {
          const list = await ask({ cmd: "parse_recipients", args: { text } }, "parsed_recipients");
          if (none && !list.some((r) => !r.problem)) none();
          else add(field, list);
        } catch (e) {
          setTyped(field, text);
          failed.current(e);
        }
      });
      return reading.current;
    };
    const remove = (ids: Iterable<number>) => {
      const gone = new Set(ids);
      change((x) => ({ to: x.to.filter((b) => !gone.has(b.id)), cc: x.cc.filter((b) => !gone.has(b.id)), bcc: x.bcc.filter((b) => !gone.has(b.id)) }));
    };
    return {
      now,
      setTyped,
      add,
      read,
      remove,
      /** Make what is typed in a field a recipient. */
      commit: (field: FieldName): Promise<void> => {
        const text = now.current.typed[field];
        if (!text.trim()) return reading.current;
        setTyped(field, "");
        return read(field, text);
      },
      move: (ids: Iterable<number>, field: FieldName) => {
        const some = new Set(ids);
        const moved = all().filter((b) => some.has(b.id));
        remove(some);
        change((x) => ({ ...x, [field]: [...x[field], ...moved] }));
      },
      replace: (id: number, r: Partial<Block>) => {
        const put = (list: Block[]) => list.map((b) => (b.id === id ? { ...b, ...r } : b));
        change((x) => ({ to: put(x.to), cc: put(x.cc), bcc: put(x.bcc) }));
      },
      /** Everything typed, read and added; then the recipients as they are. */
      settle: async (): Promise<Record<FieldName, Recipient[]>> => {
        for (const f of FIELDS) {
          const text = now.current.typed[f];
          if (text.trim()) {
            setTyped(f, "");
            void read(f, text);
          }
        }
        await reading.current;
        const b = now.current.blocks;
        return { to: b.to.map(plain), cc: b.cc.map(plain), bcc: b.bcc.map(plain) };
      },
    };
  }, []);
  return { ...actions, blocks, typed, flash };
}

export type Recipients = ReturnType<typeof useRecipients>;

/**
 * Blocks being dragged within this window: dropped on another field they
 * move. Forgotten at the drop, and not only at the end of the drag, which
 * is not told of when the block it began on is gone.
 */
let dragging: number[] = [];
window.addEventListener("pointerdown", () => (dragging = []), true);

/** An address that looks complete is taken as it was typed. */
const complete = (text: string) => /^[^\s@]+@[^\s@]+\.[^\s@.]{2,}$/.test(text.trim());

function Suggestions({ id, list, active, onTake }: { id: string; list: FoundRecipient[]; active: number; onTake: (f: FoundRecipient) => void }) {
  return (
    <ul className="suggestions" role="listbox" id={id} aria-label="Suggestions">
      {list.map((f, i) => (
        <li
          key={f.key}
          id={`${id}-${i}`}
          role="option"
          aria-selected={i === active}
          // Not the click: the field would lose the focus before it.
          onMouseDown={(e) => {
            e.preventDefault();
            if (e.button === 0) onTake(f);
          }}
        >
          <Icon name={f.kind === "group" ? "group" : f.kind === "contact" ? "person" : "clock"} size={14} title={f.kind === "group" ? "Group" : f.kind === "contact" ? "In Personal" : f.kind === "own" ? "Yours" : "From your mail"} />
          <span className="name">{f.name || f.address}</span>
          {f.kind === "group" ? <small>{plural(f.members, "member")}</small> : f.name && <small>{f.address}</small>}
          {f.label && <small className="label">{f.label}</small>}
        </li>
      ))}
    </ul>
  );
}

function RecipientField({
  field,
  r,
  picked,
  setPicked,
  given,
  onMenu,
  onEdit,
  onError,
  autoFocus,
}: {
  field: FieldName;
  r: Recipients;
  picked: ReadonlySet<number>;
  setPicked: (ids: Iterable<number>) => void;
  /** The chosen blocks as text, when it is ready. */
  given: PeopleRecipients | null;
  onMenu: (b: Block, at: At) => void;
  onEdit: (b: Block) => void;
  onError: (e: unknown) => void;
  autoFocus?: boolean;
}) {
  const input = useRef<HTMLInputElement>(null);
  const row = useRef<HTMLDivElement>(null);
  const blocks = r.blocks[field];
  const text = r.typed[field];
  const [found, setFound] = useState<FoundRecipient[]>([]);
  const [active, setActive] = useState(0);
  // Chosen with the arrow keys, so meant even when the text is an address.
  const chosen = useRef(false);
  const [over, setOver] = useState(false);
  const anchor = useRef<number | null>(null);
  /** The block, if it was chosen before the pointer went down on it. */
  const wasPicked = useRef<number | null>(null);
  const listId = `suggest-${field}`;

  useEffect(() => {
    if (!text.trim()) return setFound([]);
    let live = true;
    const t = window.setTimeout(async () => {
      try {
        const there = Object.values(r.now.current.blocks)
          .flat()
          .map((b) => b.address);
        const list = await ask({ cmd: "suggest_recipients", args: { text, exclude: there } }, "found_recipients");
        if (!live) return;
        setFound(list);
        setActive(0);
        chosen.current = false;
      } catch {
        if (live) setFound([]);
      }
    }, 60);
    return () => {
      live = false;
      window.clearTimeout(t);
    };
  }, [text, r.now]);

  const take = async (f: FoundRecipient) => {
    r.setTyped(field, "");
    setFound([]);
    input.current?.focus();
    if (f.kind !== "group") return r.add(field, [{ name: f.name, address: f.address }]);
    try {
      // Its members, so that everyone who gets the mail is seen.
      const all = await recipientsOf([f.key]);
      r.add(field, all.recipients);
      if (all.without_address) onError(`${plural(all.without_address, "member")} of ${f.name} without an address`);
    } catch (e) {
      onError(e);
    }
  };

  /** Several at once, or one with a name: read the whole text with it in its place. */
  const put = (more: string) => {
    const el = input.current;
    const [a, b] = [el?.selectionStart ?? text.length, el?.selectionEnd ?? text.length];
    const whole = text.slice(0, a) + more + text.slice(b);
    r.setTyped(field, "");
    void r.read(field, whole, () => r.setTyped(field, whole.replace(/\s+/g, " ")));
  };

  const list = found.length > 0 && text.trim() !== "";
  const best = found[active];
  const takeBest = list && best && (chosen.current || !complete(text) || best.address.toLowerCase() === text.trim().toLowerCase());

  const onKey = (e: React.KeyboardEvent<HTMLInputElement>) => {
    const el = e.currentTarget;
    if (list && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
      chosen.current = true;
      setActive((active + (e.key === "ArrowDown" ? 1 : found.length - 1)) % found.length);
    } else if (list && e.key === "Escape") setFound([]);
    else if ((e.key === "Enter" || (e.key === "Tab" && !e.shiftKey)) && text.trim()) {
      if (takeBest) void take(best);
      else void r.commit(field);
    } else if (e.key === "Enter" && !e.ctrlKey && !e.metaKey) {
      // Nothing typed: nothing to do.
    } else if ((e.key === "," || e.key === ";") && text.includes("@")) void r.commit(field);
    else if ((e.key === "Backspace" || e.key === "ArrowLeft") && blocks.length && el.selectionStart === 0 && el.selectionEnd === 0) {
      const last = blocks[blocks.length - 1];
      setPicked([last.id]);
      focusBlock(last.id);
    } else return;
    e.preventDefault();
    e.stopPropagation();
  };

  const focusBlock = (id: number) => row.current?.querySelector<HTMLElement>(`[data-block="${id}"]`)?.focus();
  const choose = (b: Block, e: { shiftKey: boolean; ctrlKey: boolean; metaKey: boolean }) => {
    const from = blocks.findIndex((x) => x.id === anchor.current);
    const at = blocks.indexOf(b);
    if (e.shiftKey && from >= 0) return setPicked(blocks.slice(Math.min(from, at), Math.max(from, at) + 1).map((x) => x.id));
    anchor.current = b.id;
    if (e.ctrlKey || e.metaKey) setPicked(picked.has(b.id) ? [...picked].filter((x) => x !== b.id) : [...picked, b.id]);
    else setPicked([b.id]);
  };
  const drop = (ids: Iterable<number>, at: number) => {
    const gone = new Set(ids);
    r.remove(gone);
    setPicked([]);
    const left = blocks.filter((b) => !gone.has(b.id));
    const next = left[Math.min(at, left.length - 1)];
    // After the blocks have been drawn again.
    window.setTimeout(() => (next && at < left.length ? focusBlock(next.id) : input.current?.focus()));
  };
  const onBlockKey = (b: Block, e: React.KeyboardEvent) => {
    const at = blocks.indexOf(b);
    const go = (i: number) => {
      if (i >= blocks.length) {
        setPicked([]);
        return input.current?.focus();
      }
      const to = blocks[Math.max(0, i)];
      choose(to, { shiftKey: e.shiftKey, ctrlKey: false, metaKey: false });
      focusBlock(to.id);
    };
    const cmd = e.ctrlKey || e.metaKey;
    if (e.key === "ArrowLeft") go(at - 1);
    else if (e.key === "ArrowRight") go(at + 1);
    else if (e.key === "Home") go(0);
    else if (e.key === "End" || e.key === "Escape") go(blocks.length);
    else if (e.key === "Delete" || e.key === "Backspace") drop(picked.has(b.id) ? picked : [b.id], at);
    else if (e.key === "Enter" || e.key === "F2") onEdit(b);
    else if (e.key === " ") choose(b, { shiftKey: false, ctrlKey: true, metaKey: false });
    else if (cmd && e.key.toLowerCase() === "a") setPicked(blocks.map((x) => x.id));
    else if (cmd && (e.key.toLowerCase() === "c" || e.key.toLowerCase() === "x")) {
      if (given) void copyText(given.text).catch(onError);
      if (given && e.key.toLowerCase() === "x") drop(picked, at);
    } else if (e.key.length === 1 && !cmd && !e.altKey) {
      // Writing goes on in the field.
      setPicked([]);
      input.current?.focus();
      return;
    } else return;
    e.preventDefault();
    e.stopPropagation();
  };

  return (
    <div
      className={`recipients ${over ? "over" : ""}`}
      data-field={field}
      onDragOver={(e) => {
        if (!mayHoldPeople(e.dataTransfer)) return;
        e.preventDefault();
        e.dataTransfer.dropEffect = dragging.length ? "move" : "copy";
        setOver(true);
      }}
      onDragLeave={(e) => !e.currentTarget.contains(e.relatedTarget as Node | null) && setOver(false)}
      onDrop={(e) => {
        setOver(false);
        if (!mayHoldPeople(e.dataTransfer)) return;
        e.preventDefault();
        const moving = dragging;
        dragging = [];
        if (moving.length) return r.move(moving, field);
        const got = droppedPeople(e.dataTransfer);
        if (typeof got !== "string") r.add(field, got);
        else if (got.trim()) put(got);
      }}
    >
      <label htmlFor={`rcpt-${field}`}>{LABEL[field]}</label>
      <div
        className="blocks"
        ref={row}
        onMouseDown={(e) => {
          if (e.target !== e.currentTarget) return;
          e.preventDefault();
          setPicked([]);
          input.current?.focus();
        }}
      >
        {blocks.map((b) => (
          <span
            key={b.id}
            data-block={b.id}
            data-address={b.address}
            role="button"
            aria-pressed={picked.has(b.id)}
            aria-label={`${b.name ? `${b.name}, ` : ""}${b.address}${b.problem ? `: ${b.problem}` : ""}`}
            tabIndex={-1}
            draggable
            className={`block ${picked.has(b.id) ? "picked" : ""} ${b.problem ? "bad" : ""} ${r.flash === b.id ? "flash" : ""}`}
            title={b.problem ?? (b.name ? `${b.name}\n${b.address}` : b.address)}
            // On pressing, so that a drag has the text of what is dragged.
            onMouseDown={(e) => e.button === 0 && !picked.has(b.id) && !(e.target as Element).closest(".remove") && choose(b, e)}
            onClick={(e) => {
              if (picked.size > 1 || e.ctrlKey || e.metaKey) {
                // Pressed on one of several: now only this one, or without it.
                if (e.detail === 1 && !e.shiftKey && wasPicked.current === b.id) choose(b, e);
              }
              e.currentTarget.focus();
            }}
            onPointerDown={() => (wasPicked.current = picked.has(b.id) ? b.id : null)}
            onDoubleClick={() => onEdit(b)}
            onContextMenu={(e) => {
              e.preventDefault();
              if (!picked.has(b.id)) choose(b, { shiftKey: false, ctrlKey: false, metaKey: false });
              onMenu(b, menuAt(e));
            }}
            onKeyDown={(e) => onBlockKey(b, e)}
            onDragStart={(e) => {
              const ids = picked.has(b.id) ? [...picked] : [b.id];
              const ready = given && given.recipients.length === ids.length && picked.has(b.id);
              dragging = ids;
              dragPeople(e, ready ? given : plainly(plain(b)));
            }}
            onDragEnd={() => (dragging = [])}
          >
            <span className="name">{b.name || b.address}</span>
            {b.name && <small>{b.address}</small>}
            <button
              className="remove"
              tabIndex={-1}
              aria-label={`Remove ${b.address}`}
              title="Remove"
              onClick={(e) => {
                e.stopPropagation();
                r.remove([b.id]);
                input.current?.focus();
              }}
            >
              ×
            </button>
          </span>
        ))}
        <input
          id={`rcpt-${field}`}
          ref={input}
          value={text}
          onChange={(e) => r.setTyped(field, e.target.value)}
          onKeyDown={onKey}
          onFocus={() => setPicked([])}
          onBlur={() => {
            setFound([]);
            // Not when another window takes over: writing goes on after it.
            if (document.hasFocus()) void r.commit(field);
          }}
          onPaste={(e) => {
            const pasted = e.clipboardData.getData("text/plain");
            if (!pasted.includes("@")) return;
            e.preventDefault();
            put(pasted);
          }}
          role="combobox"
          aria-expanded={list}
          aria-controls={listId}
          aria-autocomplete="list"
          aria-activedescendant={list ? `${listId}-${active}` : undefined}
          spellCheck={false}
          autoComplete="off"
          autoCapitalize="none"
          autoFocus={autoFocus}
        />
      </div>
      {list && <Suggestions id={listId} list={found} active={takeBest || chosen.current ? active : -1} onTake={(f) => void take(f)} />}
    </div>
  );
}

/** To, Cc and Bcc. */
export function RecipientFields({
  r,
  onError,
  onAdded,
  autoFocus,
}: {
  r: Recipients;
  onError: (e: unknown) => void;
  /** Someone was added to the address book. */
  onAdded: (text: string) => void;
  autoFocus?: boolean;
}) {
  const [picked, setPickedState] = useState<ReadonlySet<number>>(new Set());
  const setPicked = useCallback((ids: Iterable<number>) => setPickedState(new Set(ids)), []);
  const [given, setGiven] = useState<PeopleRecipients | null>(null);
  const [menu, setMenu] = useState<{ at: At; field: FieldName; block: Block; ids: number[]; contact: Contact | null } | null>(null);

  // Copying and dragging need the text at once, so it is made ready when
  // something is chosen.
  const all = FIELDS.flatMap((f) => r.blocks[f]);
  const some = all.filter((b) => picked.has(b.id)).map(plain);
  const key = JSON.stringify(some);
  useEffect(() => {
    setGiven(null);
    if (!some.length) return;
    let live = true;
    recipientsOf([], some).then((g) => live && setGiven(g), onError);
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);

  const edit = async (field: FieldName, b: Block) => {
    await r.commit(field);
    try {
      const { text } = await recipientsOf([], [plain(b)]);
      r.remove([b.id]);
      setPicked([]);
      r.setTyped(field, text);
      document.getElementById(`rcpt-${field}`)?.focus();
    } catch (e) {
      onError(e);
    }
  };
  const openMenu = async (field: FieldName, block: Block, at: At) => {
    const ids = picked.has(block.id) ? [...picked] : [block.id];
    let contact: Contact | null = null;
    try {
      if (ids.length === 1 && !block.problem) contact = (await ask({ cmd: "contact_for_address", args: { address: block.address } }, "maybe_contact")).contact;
    } catch (e) {
      onError(e);
    }
    setMenu({ at, field, block, ids, contact });
  };
  const field = (f: FieldName, first?: boolean) => (
    <RecipientField field={f} r={r} picked={picked} setPicked={setPicked} given={given} onMenu={(b, at) => void openMenu(f, b, at)} onEdit={(b) => void edit(f, b)} onError={onError} autoFocus={first} />
  );
  const m = menu;
  return (
    <>
      {field("to", autoFocus)}
      <div className="cols">
        {field("cc")}
        {field("bcc")}
      </div>
      {m && (
        <Popup at={m.at} label="Recipient" onClose={() => setMenu(null)}>
          <Item onClick={() => given && void copyText(given.text).catch(onError)}>Copy</Item>
          <Item onClick={() => given && void copyText(given.addresses).catch(onError)}>{m.ids.length > 1 ? "Copy only the addresses" : "Copy only the address"}</Item>
          {m.ids.length === 1 && <Item onClick={() => void edit(m.field, m.block)}>Edit</Item>}
          {m.contact?.addresses
            .filter((a) => a.address !== m.block.address.toLowerCase())
            .map((a) => (
              <Item key={a.address} onClick={() => r.replace(m.block.id, { address: a.address, problem: null })}>
                Use {a.address}
                {a.label && <small> ({a.label})</small>}
              </Item>
            ))}
          <hr />
          {FIELDS.filter((f) => f !== m.field).map((f) => (
            <Item key={f} onClick={() => r.move(m.ids, f)}>
              Move to {LABEL[f]}
            </Item>
          ))}
          <hr />
          {m.ids.length === 1 && !m.contact && !m.block.problem && (
            <Item
              onClick={() =>
                void ask({ cmd: "save_contact", args: { display_name: m.block.name, notes: "", addresses: [{ address: m.block.address, label: "" }], groups: [], extra: [] } }, "contact").then(
                  () => onAdded(`${m.block.name || m.block.address} is now in Personal`),
                  onError,
                )
              }
            >
              Add to Personal
            </Item>
          )}
          <Item onClick={() => r.remove(m.ids)}>Remove</Item>
        </Popup>
      )}
    </>
  );
}
