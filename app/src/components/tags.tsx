// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useState } from "react";

import { ask } from "../api";
import { useStore } from "../store";
import { COLORS, idsQuery } from "../util";
import { Icon, Menu } from "./common";

/** A message's tags as small coloured marks (message list). */
export function TagMarks({ ids }: { ids: string[] }) {
  const { tags } = useStore();
  const mine = tags.filter((t) => ids.includes(t.id));
  if (mine.length === 0) return null;
  const names = mine.map((t) => t.name).join(", ");
  return (
    <span className="tag-marks" role="img" aria-label={`Tags: ${names}`} title={names}>
      {mine.map((t) => (
        <span key={t.id} className="tag-mark" style={{ background: t.color ?? "var(--muted)" }} />
      ))}
    </span>
  );
}

function Items({ ids, current, onChanged }: { ids: number[]; current?: string[]; onChanged: () => void }) {
  const s = useStore();
  // How many of the messages have each tag; null until known.
  const [have, setHave] = useState<Map<string, number> | null>(() => (current ? new Map(current.map((t) => [t, ids.length])) : null));
  const [name, setName] = useState("");
  useEffect(() => {
    if (current) {
      setHave(new Map(current.map((t) => [t, ids.length])));
      return;
    }
    let live = true;
    void s.attempt(async () => {
      const r = await ask({ cmd: "search", args: { query: idsQuery(ids), target: "messages", limit: ids.length, counts: false } }, "search");
      const n = new Map<string, number>();
      for (const m of r.messages) for (const t of m.tags) n.set(t, (n.get(t) ?? 0) + 1);
      if (live) setHave(n);
    });
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ids.join(), current?.join(), s.version]);

  const set = async (tag: string, on: boolean) => {
    setHave((h) => new Map(h ?? []).set(tag, on ? ids.length : 0));
    await s.attempt(() => ask({ cmd: on ? "tag_messages" : "untag_messages", args: { tag, message_ids: ids } }, "count"));
    onChanged();
  };

  return (
    <>
      {s.tags.map((t) => {
        const n = have?.get(t.id) ?? 0;
        const state = n === 0 ? "false" : n >= ids.length ? "true" : "mixed";
        return (
          <button key={t.id} role="menuitemcheckbox" aria-checked={state} disabled={!have} onClick={() => void set(t.id, state !== "true")}>
            <span className="tick" aria-hidden>
              {state === "true" ? "✓" : state === "mixed" ? "–" : ""}
            </span>
            <span className="swatch" style={{ background: t.color ?? "var(--muted)" }} />
            {t.name}
          </button>
        );
      })}
      <form
        className="row menu-form"
        onSubmit={(e) => {
          e.preventDefault();
          void s.attempt(async () => {
            const t = await ask({ cmd: "save_tag", args: { name: name.trim(), color: COLORS[s.tags.length % COLORS.length] } }, "tag");
            setName("");
            await set(t.id, true);
          });
        }}
      >
        <input value={name} onChange={(e) => setName(e.target.value)} placeholder="New tag" aria-label="New tag" className="grow" />
        <button disabled={!name.trim()}>Add</button>
      </form>
    </>
  );
}

/**
 * The tag button: sets and removes tags on messages, and makes new ones.
 * `current` says which tags the message has, when the caller knows.
 */
export function TagMenu({ ids, current, name, className, onChanged }: { ids: number[]; current?: string[]; name?: string; className?: string; onChanged: () => void }) {
  return (
    <Menu
      label={
        <>
          <Icon name="tag" /> Tag
        </>
      }
      name={name ?? "Tag"}
      title={ids.length ? "Set or remove tags" : "Select messages to tag them"}
      className={className}
      disabled={ids.length === 0}
      keepOpen
    >
      <Items ids={ids} current={current} onChanged={onChanged} />
    </Menu>
  );
}
