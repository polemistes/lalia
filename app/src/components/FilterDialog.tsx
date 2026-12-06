// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useState } from "react";

import { ask } from "../api";
import type { InboxPolicy } from "../generated/InboxPolicy";
import type { RuleSuggestion } from "../generated/RuleSuggestion";
import { useStore } from "../store";
import { plural } from "../util";
import { AsyncButton, Field, Modal } from "./common";

const KIND_LABEL: Record<string, string> = {
  sender: "From this sender",
  domain: "From this domain",
  list: "From this mailing list",
  subject: "With this subject",
  recipient: "Sent to this address",
};

export const POLICY_LABEL: Record<InboxPolicy, string> = {
  until_read: "Show in the inbox until read, then only in the category",
  always: "Always show in the inbox too",
  never: "Never show in the inbox",
};

/** Make a rule from one mail's features and put it in new or existing categories (workflows 1, 2). */
export function FilterDialog({ messageId }: { messageId: number }) {
  const s = useStore();
  const [suggestions, setSuggestions] = useState<RuleSuggestion[]>([]);
  const [picked, setPicked] = useState<string[]>([]);
  const [combine, setCombine] = useState<"all" | "any">("all");
  const [text, setText] = useState("");
  const [edited, setEdited] = useState(false);
  const [target, setTarget] = useState<"new" | "existing">(s.categories.length ? "existing" : "new");
  const [newName, setNewName] = useState("");
  const [policy, setPolicy] = useState<InboxPolicy>("until_read");
  const [existing, setExisting] = useState<string[]>([]);
  const [applyNow, setApplyNow] = useState(true);
  const [notify, setNotify] = useState(true);
  const [preview, setPreview] = useState<{ matches: number; perCategory: Record<string, number> } | null>(null);
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    void s.attempt(async () => {
      const list = await ask({ cmd: "suggest_rules", args: { message_id: messageId } }, "rule_suggestions");
      setSuggestions(list);
      if (list[0]) setPicked([list[0].query]);
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [messageId]);

  useEffect(() => {
    if (edited) return;
    const parts = picked;
    setText(parts.length > 1 ? (combine === "all" ? parts.map((p) => `(${p})`).join(" ") : parts.map((p) => `(${p})`).join(" OR ")) : (parts[0] ?? ""));
  }, [picked, combine, edited]);

  // Count what the rule would match, and add per category.
  useEffect(() => {
    if (!text.trim()) {
      setPreview(null);
      return;
    }
    const t = window.setTimeout(async () => {
      try {
        const r = await ask({ cmd: "search", args: { query: text, target: "messages", limit: 0 } }, "search");
        const perCategory: Record<string, number> = {};
        if (target === "existing") {
          for (const id of existing) {
            const p = await ask({ cmd: "preview_rule", args: { category: id, query: text } }, "rule_preview");
            perCategory[id] = p.would_add;
          }
        }
        setPreview({ matches: r.total, perCategory });
        setProblem(null);
      } catch (e) {
        setProblem(e instanceof Error ? e.message : String(e));
        setPreview(null);
      }
    }, 250);
    return () => window.clearTimeout(t);
  }, [text, existing, target]);

  const canSave = !!text.trim() && !problem && (target === "new" ? !!newName.trim() : existing.length > 0);

  const save = async () => {
    await s.attempt(async () => {
      let ids = existing;
      if (target === "new") {
        const c = await ask({ cmd: "save_category", args: { name: newName.trim(), inbox_policy: policy } }, "category");
        ids = [c.id];
      }
      let added = 0;
      for (const id of ids) {
        await ask({ cmd: "save_rule", args: { category_id: id, query: text, enabled: true, notify } }, "rule");
        if (applyNow) {
          const run = await ask({ cmd: "run_rules", args: { category: id, dry_run: false } }, "rule_run");
          added += run.categories.reduce((n, c) => n + c.added, 0);
        }
      }
      const names = target === "new" ? newName.trim() : s.categories.filter((c) => ids.includes(c.id)).map((c) => c.name).join(", ");
      s.notify(applyNow ? `Rule saved in ${names}; ${plural(added, "message")} added` : `Rule saved in ${names}; it applies to new mail`);
      s.close();
      s.refresh();
    });
  };

  return (
    <Modal
      title="Filter mail like this"
      onClose={s.close}
      testId="filter-dialog"
      footer={
        <>
          <button onClick={s.close}>Cancel</button>
          <AsyncButton className="primary" disabled={!canSave} onClick={save}>
            Save rule
          </AsyncButton>
        </>
      }
    >
      <fieldset>
        <legend>Match mail</legend>
        {suggestions.map((sg) => (
          <label key={sg.query} className="check">
            <input
              type="checkbox"
              checked={picked.includes(sg.query)}
              onChange={(e) => {
                setEdited(false);
                setPicked(e.target.checked ? [...picked, sg.query] : picked.filter((p) => p !== sg.query));
              }}
            />
            <span>
              {KIND_LABEL[sg.kind] ?? sg.kind}: <code>{sg.query}</code> <span className="muted">({plural(sg.matches, "message")} now)</span>
            </span>
          </label>
        ))}
        {picked.length > 1 && (
          <div className="row">
            <label className="check">
              <input type="radio" checked={combine === "all"} onChange={() => setCombine("all")} /> All of these
            </label>
            <label className="check">
              <input type="radio" checked={combine === "any"} onChange={() => setCombine("any")} /> Any of these
            </label>
          </div>
        )}
        <Field label="Rule (query language; you can edit it)">
          <input
            value={text}
            spellCheck={false}
            aria-label="Rule query"
            onChange={(e) => {
              setEdited(true);
              setText(e.target.value);
            }}
          />
        </Field>
        <p className="muted" data-testid="rule-preview">
          {problem ? <span className="error">{problem}</span> : preview ? `Matches ${plural(preview.matches, "message")} now.` : ""}
        </p>
      </fieldset>

      <fieldset>
        <legend>Put it in</legend>
        <label className="check">
          <input type="radio" checked={target === "new"} onChange={() => setTarget("new")} /> A new category
        </label>
        {target === "new" && (
          <div className="indent">
            <Field label="Name">
              <input value={newName} onChange={(e) => setNewName(e.target.value)} aria-label="New category name" />
            </Field>
            <Field label="Inbox">
              <select value={policy} onChange={(e) => setPolicy(e.target.value as InboxPolicy)} aria-label="Inbox policy">
                {Object.entries(POLICY_LABEL).map(([k, v]) => (
                  <option key={k} value={k}>
                    {v}
                  </option>
                ))}
              </select>
            </Field>
          </div>
        )}
        <label className="check">
          <input type="radio" checked={target === "existing"} disabled={!s.categories.length} onChange={() => setTarget("existing")} /> Existing categories
        </label>
        {target === "existing" && (
          <div className="indent cat-picks">
            {s.categories.map((c) => (
              <label key={c.id} className="check">
                <input type="checkbox" checked={existing.includes(c.id)} onChange={(e) => setExisting(e.target.checked ? [...existing, c.id] : existing.filter((x) => x !== c.id))} />
                {c.name}
                {preview && existing.includes(c.id) && <span className="muted"> — would add {plural(preview.perCategory[c.id] ?? 0, "message")}</span>}
              </label>
            ))}
          </div>
        )}
      </fieldset>
      <label className="check">
        <input type="checkbox" checked={applyNow} onChange={(e) => setApplyNow(e.target.checked)} /> Also sort the mail I already have
      </label>
      <label className="check">
        <input type="checkbox" checked={notify} onChange={(e) => setNotify(e.target.checked)} /> Show a notification when new mail like this arrives
      </label>
    </Modal>
  );
}
