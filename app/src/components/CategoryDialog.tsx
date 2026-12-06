// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useState } from "react";

import { ask } from "../api";
import type { InboxPolicy } from "../generated/InboxPolicy";
import type { Rule } from "../generated/Rule";
import { useStore } from "../store";
import { plural } from "../util";
import { AsyncButton, Field, Modal } from "./common";
import { POLICY_LABEL } from "./FilterDialog";

const COLORS = ["#4f7cff", "#2e9e6a", "#d08a1f", "#c4453a", "#8e5bd6", "#2a9cb3", "#7a7f87"];

/** A category: name, colour, inbox policy (workflow 3) and its rules. */
export function CategoryDialog({ id }: { id?: string }) {
  const s = useStore();
  const cat = s.categories.find((c) => c.id === id);
  const [name, setName] = useState(cat?.name ?? "");
  const [color, setColor] = useState(cat?.color ?? COLORS[0]);
  const [policy, setPolicy] = useState<InboxPolicy>(cat?.inbox_policy ?? "until_read");
  const [rules, setRules] = useState<Rule[]>(cat?.rules ?? []);
  const [newRule, setNewRule] = useState("");
  const [dry, setDry] = useState<string | null>(null);

  const saveCategory = async () => {
    const c = await s.attempt(() => ask({ cmd: "save_category", args: { id, name: name.trim(), color, inbox_policy: policy } }, "category"));
    if (c) {
      s.notify(`Saved ${c.name}`);
      s.close();
      s.refresh();
    }
  };

  const saveRule = async (r: { id?: string; query: string; enabled: boolean; notify: boolean }) => {
    if (!cat) return;
    // A box follows the click at once; the core's answer replaces it.
    const before = rules;
    if (r.id) setRules((all) => all.map((x) => (x.id === r.id ? { ...x, ...r, id: x.id } : x)));
    const saved = await s.attempt(() => ask({ cmd: "save_rule", args: { id: r.id, category_id: cat.id, query: r.query, enabled: r.enabled, notify: r.notify } }, "rule"));
    if (saved) {
      setRules((all) => (r.id ? all.map((x) => (x.id === saved.id ? saved : x)) : [...all, saved]));
      s.refresh();
    } else setRules(before);
    return saved;
  };

  return (
    <Modal
      title={cat ? `Category: ${cat.name}` : "New category"}
      onClose={s.close}
      testId="category-dialog"
      footer={
        <>
          {cat && (
            <AsyncButton
              className="danger"
              onClick={async () => {
                if (!window.confirm(`Delete the category ${cat.name} and its rules? The mail stays.`)) return;
                await s.attempt(() => ask({ cmd: "delete_category", args: { id: cat.id } }, "done"));
                s.close();
                s.refresh();
              }}
            >
              Delete category
            </AsyncButton>
          )}
          <span className="grow" />
          <button onClick={s.close}>Cancel</button>
          <AsyncButton className="primary" disabled={!name.trim()} onClick={saveCategory}>
            Save
          </AsyncButton>
        </>
      }
    >
      <Field label="Name">
        <input value={name} onChange={(e) => setName(e.target.value)} aria-label="Category name" />
      </Field>
      <div className="field">
        <span>Colour</span>
        <span className="row colors">
          {COLORS.map((c) => (
            <button key={c} className={`color ${c === color ? "active" : ""}`} style={{ background: c }} onClick={() => setColor(c)} aria-label={`Colour ${c}`} />
          ))}
        </span>
      </div>
      <fieldset>
        <legend>Inbox</legend>
        {(Object.keys(POLICY_LABEL) as InboxPolicy[]).map((p) => (
          <label key={p} className="check">
            <input type="radio" name="policy" checked={policy === p} onChange={() => setPolicy(p)} /> {POLICY_LABEL[p]}
          </label>
        ))}
      </fieldset>

      {cat && (
        <fieldset>
          <legend>Rules</legend>
          <p className="muted">Mail matching any rule is put in the category. Mail you take out by hand stays out. Without "Notify", new mail the rule matches arrives without a notification.</p>
          <ul className="rules">
            {rules.map((r) => (
              <li key={r.id} className="row">
                <input type="checkbox" checked={r.enabled} title="Enabled" aria-label="Rule enabled" onChange={(e) => void saveRule({ ...r, enabled: e.target.checked })} />
                <input
                  defaultValue={r.query}
                  aria-label="Rule query"
                  spellCheck={false}
                  className="grow"
                  onBlur={(e) => e.target.value !== r.query && void saveRule({ ...r, query: e.target.value })}
                />
                <label className="check" title="Show a notification when new mail matches this rule">
                  <input type="checkbox" checked={r.notify} aria-label="Notify about new mail" onChange={(e) => void saveRule({ ...r, notify: e.target.checked })} />
                  Notify
                </label>
                <button
                  className="link"
                  onClick={async () => {
                    const remove = window.confirm("Also take out the mail only this rule put in the category?\n\nOK: take it out. Cancel: leave it in.");
                    await s.attempt(() => ask({ cmd: "delete_rule", args: { id: r.id, remove_members: remove } }, "done"));
                    setRules((all) => all.filter((x) => x.id !== r.id));
                    s.refresh();
                  }}
                >
                  Delete
                </button>
              </li>
            ))}
          </ul>
          <div className="row">
            <input value={newRule} onChange={(e) => setNewRule(e.target.value)} placeholder="New rule, such as from:news@example.org" aria-label="New rule" spellCheck={false} className="grow" />
            <AsyncButton
              disabled={!newRule.trim()}
              onClick={async () => {
                if (await saveRule({ query: newRule, enabled: true, notify: true })) setNewRule("");
              }}
            >
              Add rule
            </AsyncButton>
          </div>
          <div className="row">
            <AsyncButton
              onClick={async () => {
                const r = await s.attempt(() => ask({ cmd: "run_rules", args: { category: cat.id, dry_run: true } }, "rule_run"));
                if (r) setDry(`Running the rules now would add ${plural(r.categories.reduce((n, c) => n + c.added, 0), "message")}.`);
              }}
            >
              Check rules on existing mail
            </AsyncButton>
            <AsyncButton
              onClick={async () => {
                const r = await s.attempt(() => ask({ cmd: "run_rules", args: { category: cat.id, dry_run: false } }, "rule_run"));
                if (r) {
                  setDry(`Added ${plural(r.categories.reduce((n, c) => n + c.added, 0), "message")}.`);
                  s.refresh();
                }
              }}
            >
              Run rules on existing mail
            </AsyncButton>
          </div>
          {dry && <p data-testid="rule-run">{dry}</p>}
        </fieldset>
      )}
    </Modal>
  );
}
