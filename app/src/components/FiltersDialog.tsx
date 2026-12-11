// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useState } from "react";

import { ask } from "../api";
import type { Rule } from "../generated/Rule";
import type { RuleRun } from "../generated/RuleRun";
import { useStore } from "../store";
import { plural } from "../util";
import { AsyncButton, Icon, Modal } from "./common";

/** What running filters did, or would do, in words. */
export function describeRun(run: RuleRun): string {
  const parts = [
    ...run.boxes.map((b) => `${plural(b.added, "message")} into ${b.name}`),
    ...run.tags.map((t) => `${t.name} on ${plural(t.added, "message")}${t.server_copies ? ` (${plural(t.server_copies, "copy", "copies")} on servers)` : ""}`),
  ];
  return parts.join(", ");
}

/**
 * Filters with a switch, what they do, and buttons to edit and delete them.
 * `move` puts a filter one place up or down; without it the list has no
 * order to change.
 */
export function FilterList({ rules, move }: { rules: Rule[]; move?: (id: string, by: number) => Promise<void> }) {
  const s = useStore();
  const [deleting, setDeleting] = useState<string | null>(null);
  // A box follows the click at once; the core's answer replaces it.
  const [switched, setSwitched] = useState<Map<string, boolean>>(new Map());

  const turn = async (r: Rule, enabled: boolean) => {
    setSwitched((m) => new Map(m).set(r.id, enabled));
    await s.attempt(() => ask({ cmd: "save_rule", args: { id: r.id, query: r.query, box_id: r.box_id ?? undefined, tags: r.tags, enabled } }, "rule"));
    await s.reloadMeta();
    setSwitched((m) => {
      const next = new Map(m);
      next.delete(r.id);
      return next;
    });
  };
  const remove = async (r: Rule, takeOut: boolean) => {
    const n = await s.attempt(() => ask({ cmd: "delete_rule", args: { id: r.id, remove_members: takeOut } }, "count"));
    if (n && takeOut) s.notify(`Filter deleted; ${plural(n.count, "message")} taken out of its box`);
    setDeleting(null);
    s.refresh();
  };

  return (
    <ol className="rules" data-testid="filter-list">
      {rules.map((r, i) => {
        const box = s.boxes.find((b) => b.id === r.box_id);
        const on = switched.get(r.id) ?? r.enabled;
        return (
          <li key={r.id} data-filter={r.query} className={on ? "" : "off"}>
            <div className="row">
              {move && (
                <span className="order">
                  <AsyncButton className="link" label={`Move ${r.query} up`} title="Move up" disabled={!!r.builtin || i === 0 || !!rules[i - 1].builtin} onClick={() => move(r.id, -1)}>
                    <Icon name="up" size={12} />
                  </AsyncButton>
                  <AsyncButton className="link" label={`Move ${r.query} down`} title="Move down" disabled={!!r.builtin || i === rules.length - 1} onClick={() => move(r.id, 1)}>
                    <Icon name="down" size={12} />
                  </AsyncButton>
                </span>
              )}
              <input type="checkbox" checked={on} title="On or off" aria-label={`Filter ${r.query} is on`} onChange={(e) => void turn(r, e.target.checked)} />
              <span className="grow what">
                <code>{r.builtin === "junk" ? "Mail in junk folders" : r.query}</code>
                <span className="does">
                  {box && (
                    <span className="mark">
                      → <span className="swatch" style={{ background: box.color ?? "var(--muted)" }} /> {box.name}
                    </span>
                  )}
                  {s.tags
                    .filter((t) => r.tags.includes(t.id))
                    .map((t) => (
                      <span key={t.id} className="mark">
                        <span className="tag-mark" style={{ background: t.color ?? "var(--muted)" }} /> {t.name}
                      </span>
                    ))}
                </span>
              </span>
              {!r.builtin && (
                <>
                  <button className="link" aria-label={`Edit ${r.query}`} onClick={() => s.openOver({ kind: "filter", ruleId: r.id })}>
                    Edit
                  </button>
                  <button className="link" aria-label={`Delete ${r.query}`} onClick={() => setDeleting(deleting === r.id ? null : r.id)}>
                    Delete
                  </button>
                </>
              )}
            </div>
            {deleting === r.id && (
              <div className="row wrap confirm" role="group" aria-label="Delete this filter?">
                <span>Delete this filter?</span>
                <AsyncButton className="danger" onClick={() => remove(r, false)}>
                  Delete, leave its mail
                </AsyncButton>
                {box && (
                  <AsyncButton className="danger" onClick={() => remove(r, true)} title={`Mail this filter put in ${box.name} leaves it. Mail you put there yourself stays.`}>
                    Delete and take its mail out of {box.name}
                  </AsyncButton>
                )}
                <button onClick={() => setDeleting(null)}>Keep it</button>
              </div>
            )}
          </li>
        );
      })}
    </ol>
  );
}

/** All filters in their order: reorder, switch, edit, delete, and run them on the mail already here. */
export function FiltersDialog() {
  const s = useStore();
  const [report, setReport] = useState<{ text: string; dry: boolean } | null>(null);

  const move = async (id: string, by: number) => {
    const ids = s.rules.filter((r) => !r.builtin).map((r) => r.id);
    const at = ids.indexOf(id);
    ids.splice(at, 1);
    ids.splice(at + by, 0, id);
    await s.attempt(() => ask({ cmd: "order_rules", args: { ids } }, "done"));
    setReport(null);
    await s.reloadMeta();
  };
  const run = async (dry_run: boolean) => {
    const r = await s.attempt(() => ask({ cmd: "run_rules", args: { dry_run } }, "rule_run"));
    if (!r) return;
    const what = describeRun(r);
    setReport({ dry: dry_run, text: !what ? "All mail is already sorted as the filters say." : dry_run ? `Would put ${what}.` : `Put ${what}.` });
    if (!dry_run) s.refresh();
  };

  return (
    <Modal
      title="Filters"
      onClose={s.close}
      wide
      testId="filters-dialog"
      footer={
        <>
          <button onClick={() => s.openOver({ kind: "filter" })}>New filter…</button>
          <span className="grow" />
          <AsyncButton onClick={() => run(true)}>Preview on existing mail</AsyncButton>
          <AsyncButton disabled={!report?.dry} title="Preview first" onClick={() => run(false)}>
            Run on existing mail
          </AsyncButton>
          <button className="primary" onClick={s.close}>
            Close
          </button>
        </>
      }
    >
      <p className="muted">New mail goes through this list from the top. The first filter that matches and names a box decides the box; every filter that matches adds its tags.</p>
      <FilterList rules={s.rules} move={move} />
      {report && (
        <p className="outcome" data-testid="rule-run">
          {report.text}
        </p>
      )}
    </Modal>
  );
}
