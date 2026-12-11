// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useState } from "react";

import { ask } from "../api";
import type { RulePreview } from "../generated/RulePreview";
import type { RuleSuggestion } from "../generated/RuleSuggestion";
import { useStore } from "../store";
import { COLORS, plural } from "../util";
import { AsyncButton, ColorField, Field, Modal } from "./common";
import { describeRun } from "./FiltersDialog";

const KIND_LABEL: Record<string, string> = {
  sender: "From this sender",
  domain: "From this domain",
  list: "From this mailing list",
  subject: "With this subject",
  recipient: "Sent to this address",
};

/** In the choice of box: a box to be made, and no box. */
const NEW = "new";
const NONE = "";

/**
 * Make a filter, from a mail's features or from nothing, or change one:
 * which mail, which box it goes to, which tags it gets (workflows 1, 2).
 */
export function FilterDialog({ messageId, ruleId, boxId, query }: { messageId?: number; ruleId?: string; boxId?: string; query?: string }) {
  const s = useStore();
  const rule = s.rules.find((r) => r.id === ruleId);
  const [suggestions, setSuggestions] = useState<RuleSuggestion[]>([]);
  const [picked, setPicked] = useState<string[]>([]);
  const [combine, setCombine] = useState<"all" | "any">("all");
  const [text, setText] = useState(rule?.query ?? query ?? "");
  const [edited, setEdited] = useState(messageId === undefined);
  const [box, setBox] = useState<string>(rule ? (rule.box_id ?? NONE) : (boxId ?? NONE));
  const [newBox, setNewBox] = useState("");
  const [newColor, setNewColor] = useState(COLORS[s.boxes.length % COLORS.length]);
  const [stay, setStay] = useState(false);
  const [announce, setAnnounce] = useState(true);
  const [tags, setTags] = useState<string[]>(rule?.tags ?? []);
  const [newTags, setNewTags] = useState<string[]>([]);
  const [tagName, setTagName] = useState("");
  const [applyNow, setApplyNow] = useState(true);
  const [preview, setPreview] = useState<RulePreview | null>(null);
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    if (messageId === undefined) return;
    void s.attempt(async () => {
      const list = await ask({ cmd: "suggest_rules", args: { message_id: messageId } }, "rule_suggestions");
      setSuggestions(list);
      if (list[0]) setPicked([list[0].query]);
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [messageId]);

  useEffect(() => {
    if (edited) return;
    setText(picked.length > 1 ? picked.map((p) => `(${p})`).join(combine === "all" ? " " : " OR ") : (picked[0] ?? ""));
  }, [picked, combine, edited]);

  // What the filter would find and do, boxes and tags still to be made included.
  const boxName = box === NEW ? newBox.trim() : box;
  const allTags = [...tags, ...newTags];
  useEffect(() => {
    if (!text.trim()) {
      setPreview(null);
      setProblem(null);
      return;
    }
    let live = true;
    const t = window.setTimeout(async () => {
      try {
        const p = await ask({ cmd: "preview_rule", args: { id: rule?.id, query: text, box_id: boxName || undefined, tags: allTags, enabled: true } }, "rule_preview");
        if (!live) return;
        setPreview(p);
        setProblem(null);
      } catch (e) {
        if (!live) return;
        setProblem(e instanceof Error ? e.message : String(e));
        setPreview(null);
      }
    }, 250);
    return () => {
      live = false;
      window.clearTimeout(t);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [text, boxName, allTags.join("\n"), rule?.id]);

  const addTag = () => {
    const name = tagName.trim();
    if (!name) return;
    const known = s.tags.find((t) => t.name.toLowerCase() === name.toLowerCase());
    if (known) setTags((x) => (x.includes(known.id) ? x : [...x, known.id]));
    else setNewTags((x) => (x.some((y) => y.toLowerCase() === name.toLowerCase()) ? x : [...x, name]));
    setTagName("");
  };

  const chosen = !!boxName || allTags.length > 0;
  const canSave = !!text.trim() && !problem && chosen && (box !== NEW || !!newBox.trim());

  const save = async () => {
    await s.attempt(async () => {
      // What is new is made first. If something later fails, it is chosen
      // as existing, so trying again does not make it twice.
      let target = box;
      if (box === NEW) {
        const b = await ask({ cmd: "save_box", args: { name: newBox.trim(), color: newColor, stay_until_read: stay, notify: announce } }, "mail_box");
        target = b.id;
        await s.reloadMeta();
        setBox(b.id);
      }
      const ids = [...tags];
      for (const [i, name] of newTags.entries()) {
        const t = await ask({ cmd: "save_tag", args: { name, color: COLORS[(s.tags.length + i) % COLORS.length] } }, "tag");
        ids.push(t.id);
        setTags([...ids]);
        setNewTags(newTags.slice(i + 1));
      }
      const saved = await ask({ cmd: "save_rule", args: { id: rule?.id, query: text, box_id: target || undefined, tags: ids, enabled: rule?.enabled ?? true } }, "rule");
      if (applyNow && saved.enabled) {
        const run = describeRun(await ask({ cmd: "run_rules", args: { rule: saved.id, dry_run: false } }, "rule_run"));
        s.notify(run ? `Filter saved: ${run}` : "Filter saved; no mail had to change");
      } else s.notify("Filter saved; it applies to new mail");
      s.close();
      s.refresh();
    });
  };

  const effect = preview && chosen ? describeRun(preview.run) : "";
  return (
    <Modal
      title={rule ? "Edit filter" : messageId !== undefined ? "Filter from this mail" : "New filter"}
      onClose={s.close}
      testId="filter-dialog"
      footer={
        <>
          <span className="grow" />
          <button onClick={s.close}>Cancel</button>
          <AsyncButton className="primary" disabled={!canSave} onClick={save} title={chosen ? undefined : "Choose a box, a tag, or both"}>
            Save filter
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
        <Field label={suggestions.length ? "As a query; you can edit it" : "Query"}>
          <input
            value={text}
            spellCheck={false}
            placeholder="from:news@example.org"
            aria-label="Filter query"
            onChange={(e) => {
              setEdited(true);
              setText(e.target.value);
            }}
          />
        </Field>
      </fieldset>

      <fieldset>
        <legend>Put in box</legend>
        <select value={box} onChange={(e) => setBox(e.target.value)} aria-label="Put in box">
          <option value={NONE}>No box</option>
          {s.boxes.map((b) => (
            <option key={b.id} value={b.id}>
              {b.name}
            </option>
          ))}
          <option value={NEW}>A new box…</option>
        </select>
        {box === NEW && (
          <div className="indent">
            <Field label="Name">
              <input value={newBox} onChange={(e) => setNewBox(e.target.value)} aria-label="New box name" autoFocus />
            </Field>
            <ColorField value={newColor} onChange={setNewColor} />
            <label className="check">
              <input type="checkbox" checked={stay} onChange={(e) => setStay(e.target.checked)} /> Stay in the Inbox until read
            </label>
            <label className="check">
              <input type="checkbox" checked={announce} onChange={(e) => setAnnounce(e.target.checked)} /> Notify about new mail
            </label>
          </div>
        )}
      </fieldset>

      <fieldset>
        <legend>Add tags</legend>
        <div className="row wrap tag-picks">
          {s.tags.map((t) => (
            <label key={t.id} className="check">
              <input type="checkbox" checked={tags.includes(t.id)} onChange={(e) => setTags(e.target.checked ? [...tags, t.id] : tags.filter((x) => x !== t.id))} />
              <span className="tag-mark" style={{ background: t.color ?? "var(--muted)" }} />
              {t.name}
            </label>
          ))}
          {newTags.map((n) => (
            <label key={n} className="check">
              <input type="checkbox" checked onChange={() => setNewTags(newTags.filter((x) => x !== n))} />
              {n} <span className="muted">(new)</span>
            </label>
          ))}
        </div>
        <div className="row">
          <input
            value={tagName}
            onChange={(e) => setTagName(e.target.value)}
            onBlur={addTag}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                addTag();
              }
            }}
            placeholder="New tag"
            aria-label="New tag"
          />
          <button disabled={!tagName.trim()} onClick={addTag}>
            Add
          </button>
        </div>
      </fieldset>

      <label className="check">
        <input type="checkbox" checked={applyNow} onChange={(e) => setApplyNow(e.target.checked)} /> Also sort the mail I already have
      </label>
      <p className={problem ? "error" : "outcome"} data-testid="rule-preview">
        {problem ??
          (preview
            ? `Matches ${plural(preview.matches, "message")} now.${
                !chosen ? " Choose a box, a tag, or both." : effect ? ` On the mail you already have: ${effect}.` : " Nothing would change for the mail you already have."
              }`
            : "Write a query, or choose what the mail has in common.")}
      </p>
    </Modal>
  );
}
