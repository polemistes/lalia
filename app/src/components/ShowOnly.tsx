// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import type { ReactNode } from "react";

import type { ScopeLocation } from "../generated/ScopeLocation";
import { IMPORTED, useStore } from "../store";

export const WHERE_LABEL: Record<ScopeLocation, string> = {
  anywhere: "Anywhere",
  server_only: "Only on the server",
  device_only: "Only on this device",
  both: "Both",
};

/** As many people as have a chip of their own; the rest share one. */
const CHIPS = 12;

function Chip({ children, what, title, onRemove }: { children: ReactNode; what: string; title?: string; onRemove: () => void }) {
  return (
    <span className="chip" title={title}>
      <span className="chip-text">{children}</span>
      <button aria-label={`Stop showing only ${what}`} onClick={onRemove}>
        ×
      </button>
    </span>
  );
}

/** What narrows the list, above it: one chip each, and "Show all". */
export function ShowOnly() {
  const s = useStore();
  const { only, setOnly, accounts, accountsOff, setAccountsOff } = s;
  const places = [...accounts.map((a) => ({ id: a.id, name: a.name })), ...(s.imported ? [{ id: IMPORTED, name: "Imported" }] : [])];
  const ticked = places.filter((p) => !accountsOff.includes(p.id));
  const narrowedByAccount = accounts.length > 0 && ticked.length < places.length;
  const tags = s.tags.filter((t) => only.tags.includes(t.id));
  const shown = only.people.slice(0, only.people.length > CHIPS ? CHIPS - 1 : CHIPS);
  const more = only.people.length - shown.length;
  if (only.location === "anywhere" && !narrowedByAccount && only.people.length === 0 && tags.length === 0) return null;
  const names = ticked.map((p) => p.name).join(", ") || "no account";
  return (
    <div className="show-only" data-testid="show-only" role="group" aria-label="Show only">
      <span className="muted">Show only</span>
      {only.location !== "anywhere" && (
        <Chip what={WHERE_LABEL[only.location]} onRemove={() => setOnly({ location: "anywhere" })}>
          {only.location === "both" ? "On the server and this device" : WHERE_LABEL[only.location]}
        </Chip>
      )}
      {narrowedByAccount && (
        <Chip what={`these accounts: ${names}`} title={names} onRemove={() => setAccountsOff([])}>
          {names}
        </Chip>
      )}
      {shown.map((p) => (
        <Chip key={p.key} what={p.label} title={p.key.includes("@") ? p.key : undefined} onRemove={() => setOnly({ people: only.people.filter((x) => x.key !== p.key) })}>
          {p.label}
        </Chip>
      ))}
      {more > 0 && (
        <Chip what={`${more} more people`} onRemove={() => setOnly({ people: shown })}>
          and {more} more people
        </Chip>
      )}
      {tags.map((t) => (
        <Chip key={t.id} what={t.name} onRemove={() => setOnly({ tags: only.tags.filter((x) => x !== t.id) })}>
          <span className="swatch" style={{ background: t.color ?? "var(--muted)" }} /> {t.name}
        </Chip>
      ))}
      <button className="link" onClick={s.showAll}>
        Show all
      </button>
    </div>
  );
}
