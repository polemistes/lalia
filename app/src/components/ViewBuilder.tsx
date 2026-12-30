// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useRef, useState } from "react";

import { ask } from "../api";
import type { QueryExpr } from "../generated/QueryExpr";
import type { SearchTarget } from "../generated/SearchTarget";
import { useStore } from "../store";
import { ATTACHMENT_GROUPINGS, ATTACHMENT_SORTS, GROUPINGS, layoutOf, MODE_LABEL, plural, SORT_LABEL, SORTS, type Mode } from "../util";
import { AsyncButton, Field, Modal } from "./common";

const FIELDS: [string, string][] = [
  ["text", "Any text"],
  ["from", "From"],
  ["to", "To"],
  ["recipient", "To or Cc"],
  ["domain", "Sender domain"],
  ["list", "Mailing list"],
  ["subject", "Subject"],
  ["body", "Body"],
  ["box", "Box (a name, or none)"],
  ["tag", "Tag (a name, or none)"],
  ["has", "Has (attachment, box, tag…)"],
  ["is", "Is (read, unread, flagged…)"],
  ["in", "In (inbox, sent, drafts, trash)"],
  ["larger", "Larger than"],
  ["smaller", "Smaller than"],
  ["after", "After date"],
  ["before", "Before date"],
  ["older", "Older than"],
  ["newer", "Newer than"],
  ["location", "Location"],
  ["folder", "Folder"],
  ["account", "Account (a name, or none)"],
  ["role", "Folder role (junk, archive…)"],
  ["keyword", "IMAP keyword"],
  ["attachment:type", "Attachment type"],
  ["attachment:name", "Attachment name"],
  ["attachment:larger", "Attachment larger than"],
  ["attachment:smaller", "Attachment smaller than"],
  ["contact", "Contact"],
  ["contact-group", "Contact group"],
  ["duplicate", "Duplicate (yes/no)"],
];

interface Cond {
  not: boolean;
  field: string;
  value: string;
}

/** A flat list of conditions, or null when the query is too complex to show as one. */
function flatten(e: QueryExpr | null): { conds: Cond[]; any: boolean } | null {
  if (!e) return { conds: [], any: false };
  const one = (x: QueryExpr): Cond | null => {
    if (x.op === "term") return { not: false, field: x.field, value: x.value };
    if (x.op === "not" && x.item.op === "term") return { not: true, field: x.item.field, value: x.item.value };
    return null;
  };
  if (e.op === "and" || e.op === "or") {
    const conds = e.items.map(one);
    return conds.every(Boolean) ? { conds: conds as Cond[], any: e.op === "or" } : null;
  }
  const c = one(e);
  return c ? { conds: [c], any: false } : null;
}

function build(conds: Cond[], any: boolean): QueryExpr | null {
  const items: QueryExpr[] = conds.filter((c) => c.value.trim()).map((c) => {
    const t: QueryExpr = { op: "term", field: c.field, value: c.value.trim() };
    return c.not ? { op: "not", item: t } : t;
  });
  if (items.length === 0) return null;
  if (items.length === 1) return items[0];
  return { op: any ? "or" : "and", items };
}

/** Create or change a view: query, grouping, sort and display mode (workflows 10, 11). */
export function ViewBuilder({ id, query }: { id?: string; query?: string }) {
  const s = useStore();
  const existing = s.views.find((v) => v.id === id);
  const [name, setName] = useState(existing?.name ?? "");
  const [target, setTarget] = useState<SearchTarget>(existing?.target ?? "messages");
  const [text, setText] = useState(existing?.query ?? query ?? "");
  const [grouping, setGrouping] = useState(existing?.grouping ?? "none");
  const [sort, setSort] = useState(existing?.sort ?? "date-desc");
  const [mode, setMode] = useState<Mode>(layoutOf(existing).mode);
  const [flat, setFlat] = useState<{ conds: Cond[]; any: boolean } | null>({ conds: [], any: false });
  const [count, setCount] = useState<string>("");

  // The text the conditions already say. Reading it back would drop a
  // condition that has no value yet.
  const said = useRef("");

  // Text → conditions. An answer that comes when the text has changed is
  // about what is no longer there.
  useEffect(() => {
    let live = true;
    const t = window.setTimeout(async () => {
      try {
        const ast = await ask({ cmd: "parse_query", args: { text } }, "query");
        if (!live) return;
        if (text !== said.current) setFlat(flatten(ast.filter));
        said.current = text;
        const r = await ask({ cmd: "search", args: { query: `${text} ${grouping !== "none" ? `group:${grouping}` : ""} sort:${sort}`, target, limit: 0 } }, "search");
        if (live) setCount(`${plural(r.total, target === "attachments" ? "attachment" : "message")}${r.group_total ? ` in ${plural(r.group_total, "group")}` : ""}`);
      } catch (e) {
        if (live) setCount(e instanceof Error ? e.message : String(e));
      }
    }, 200);
    return () => {
      live = false;
      window.clearTimeout(t);
    };
  }, [text, grouping, sort, target]);

  // Conditions → text. The last change counts, in whatever order the
  // answers come.
  const changes = useRef(0);
  const setConds = async (conds: Cond[], any: boolean) => {
    const change = ++changes.current;
    setFlat({ conds, any });
    const filter = build(conds, any);
    const r = await s.attempt(() => ask({ cmd: "print_query", args: { query: { filter, group: null, sort: null } } }, "query_text"));
    if (r && change === changes.current) {
      said.current = r.text;
      setText(r.text);
    }
  };

  const groupings = target === "attachments" ? ATTACHMENT_GROUPINGS : GROUPINGS;
  const sorts = target === "attachments" ? ATTACHMENT_SORTS : SORTS;

  const save = async (asNew: boolean) => {
    const layout = { ...layoutOf(existing), ...(existing?.layout ?? {}), mode };
    const v = await s.attempt(() =>
      ask({ cmd: "save_view", args: { id: asNew ? undefined : existing?.id, name: name.trim(), target, query: text, grouping, sort, layout } }, "view"),
    );
    if (v) {
      await s.reloadMeta();
      s.goTo({ viewId: v.id });
      s.setSearch("");
      s.close();
      s.notify(`Saved view ${v.name}`);
    }
  };

  return (
    <Modal
      title={existing ? `View: ${existing.name}` : "New view"}
      onClose={s.close}
      wide
      testId="view-builder"
      footer={
        <>
          {existing && !existing.builtin && (
            <AsyncButton
              className="danger"
              onClick={async () => {
                await s.attempt(() => ask({ cmd: "delete_view", args: { id: existing.id } }, "done"));
                s.close();
                s.refresh();
              }}
            >
              Delete view
            </AsyncButton>
          )}
          <span className="grow" />
          <span className="muted" data-testid="view-count">
            {count}
          </span>
          {existing && (
            <AsyncButton disabled={!name.trim()} onClick={() => save(true)}>
              Save as new
            </AsyncButton>
          )}
          <AsyncButton className="primary" disabled={!name.trim()} onClick={() => save(false)}>
            Save view
          </AsyncButton>
        </>
      }
    >
      <div className="cols">
        <Field label="Name">
          <input value={name} onChange={(e) => setName(e.target.value)} aria-label="View name" />
        </Field>
        <Field label="Show">
          <select value={target} onChange={(e) => setTarget(e.target.value as SearchTarget)} aria-label="Show">
            <option value="messages">Messages</option>
            <option value="attachments">Attachments</option>
          </select>
        </Field>
      </div>
      <fieldset>
        <legend>Which mail</legend>
        {flat ? (
          <div className="conds">
            {flat.conds.length > 1 && (
              <div className="row">
                <label className="check">
                  <input type="radio" checked={!flat.any} onChange={() => void setConds(flat.conds, false)} /> All conditions
                </label>
                <label className="check">
                  <input type="radio" checked={flat.any} onChange={() => void setConds(flat.conds, true)} /> Any condition
                </label>
              </div>
            )}
            {flat.conds.map((c, i) => (
              <div key={i} className="row cond">
                <select
                  value={c.not ? "not" : "is"}
                  aria-label="Condition sense"
                  onChange={(e) => void setConds(flat.conds.map((x, k) => (k === i ? { ...x, not: e.target.value === "not" } : x)), flat.any)}
                >
                  <option value="is">is</option>
                  <option value="not">is not</option>
                </select>
                <select value={c.field} aria-label="Field" onChange={(e) => void setConds(flat.conds.map((x, k) => (k === i ? { ...x, field: e.target.value } : x)), flat.any)}>
                  {FIELDS.map(([f, label]) => (
                    <option key={f} value={f}>
                      {label}
                    </option>
                  ))}
                </select>
                <input
                  defaultValue={c.value}
                  key={`${i}-${c.field}-${c.value}`}
                  aria-label="Value"
                  className="grow"
                  onBlur={(e) => e.target.value !== c.value && void setConds(flat.conds.map((x, k) => (k === i ? { ...x, value: e.target.value } : x)), flat.any)}
                />
                <button className="link" onClick={() => void setConds(flat.conds.filter((_, k) => k !== i), flat.any)} aria-label="Remove condition">
                  ×
                </button>
              </div>
            ))}
            <button className="link" onClick={() => setFlat({ conds: [...flat.conds, { not: false, field: "from", value: "" }], any: flat.any })}>
              + Add condition
            </button>
          </div>
        ) : (
          <p className="muted">This query has nested groups; edit it as text.</p>
        )}
        <Field label="As text">
          <input value={text} onChange={(e) => setText(e.target.value)} aria-label="Query text" spellCheck={false} />
        </Field>
      </fieldset>
      <div className="cols">
        <Field label="Group by">
          <select value={grouping} onChange={(e) => setGrouping(e.target.value)} aria-label="Group by">
            {groupings.map((g) => (
              <option key={g} value={g}>
                {g}
              </option>
            ))}
          </select>
        </Field>
        <Field label="Sort within groups">
          <select value={sort} onChange={(e) => setSort(e.target.value)} aria-label="Sort">
            {sorts.map((g) => (
              <option key={g} value={g}>
                {SORT_LABEL[g] ?? g}
              </option>
            ))}
          </select>
        </Field>
        <Field label="Display">
          <select value={mode} onChange={(e) => setMode(e.target.value as Mode)} aria-label="Display">
            {(Object.keys(MODE_LABEL) as Mode[]).map((m) => (
              <option key={m} value={m}>
                {MODE_LABEL[m]}
              </option>
            ))}
          </select>
        </Field>
      </div>
    </Modal>
  );
}
