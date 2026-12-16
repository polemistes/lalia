// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useState } from "react";

import { ask } from "../api";
import type { BulkAction } from "../generated/BulkAction";
import type { BulkRecord } from "../generated/BulkRecord";
import type { Command } from "../generated/Command";
import type { Folder } from "../generated/Folder";
import type { Scope } from "../generated/Scope";
import { EVERYTHING, useStore, type BulkKind } from "../store";
import { formatSize, plural, shortDate } from "../util";
import { AsyncButton, Field, Modal } from "./common";

export const ACTION_LABEL: Record<BulkKind, string> = {
  trash: "Move to the trash",
  restore: "Restore from the trash",
  mark_read: "Mark read",
  mark_unread: "Mark unread",
  flag: "Flag",
  unflag: "Remove flag",
  move_to_box: "Move to box",
  to_inbox: "Move back to the Inbox",
  add_tag: "Add tag",
  remove_tag: "Remove tag",
  move_to_device: "Keep on this device only (remove from server)",
  move_to_server: "Put on a server folder",
  move_on_server: "Move to another server folder",
  delete_from_server: "Delete from the server (local copy to trash)",
};

const MOVES: BulkKind[] = ["move_to_device", "move_to_server", "move_on_server", "delete_from_server"];

interface Outcome {
  dryRun: boolean;
  text: string;
  actionId: number | null;
  nothing: boolean;
}


/** Preview, run and undo an action on the mail a query selects (workflows 4, 7, 9). */
export function BulkDialog({ query: initial, scope: shown, action: initialAction, label }: { query: string; scope?: Scope; action?: BulkKind; label?: string }) {
  const s = useStore();
  // "Show only" narrows this too, so that nothing out of sight is changed,
  // until the user lets it go.
  const narrowed = !!shown && JSON.stringify(shown) !== JSON.stringify(EVERYTHING);
  const [narrow, setNarrow] = useState(narrowed);
  const scope = shown && narrow ? shown : EVERYTHING;
  const [query, setQuery] = useState(initial);
  const [action, setAction] = useState<BulkKind>(initialAction ?? "trash");
  const [box, setBox] = useState((s.boxes.find((b) => !b.builtin) ?? s.boxes[0])?.id ?? "");
  const [tag, setTag] = useState(s.tags[0]?.id ?? "");
  const [account, setAccount] = useState(s.accounts[0]?.id ?? "");
  const [folders, setFolders] = useState<Folder[]>([]);
  const [folder, setFolder] = useState("");
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [log, setLog] = useState<BulkRecord[]>([]);

  const loadLog = async () => setLog((await s.attempt(() => ask({ cmd: "list_bulk_actions", args: { limit: 8 } }, "bulk_actions"))) ?? []);
  useEffect(() => {
    void loadLog();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  useEffect(() => {
    if (!account) return;
    void s.attempt(async () => {
      const f = (await ask({ cmd: "list_folders", args: { account } }, "folders")).filter((x) => x.selectable);
      setFolders(f);
      setFolder((cur) => (f.some((x) => x.path === cur) ? cur : (f.find((x) => x.role === "archive") ?? f.find((x) => x.role === "inbox") ?? f[0])?.path ?? ""));
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [account]);
  useEffect(() => setOutcome(null), [query, narrow, action, box, tag, account, folder]);

  const needsTag = action === "add_tag" || action === "remove_tag";
  const needsFolder = action === "move_to_server" || action === "move_on_server";
  const ready = query.trim() !== "" && (action !== "move_to_box" || !!box) && (!needsTag || !!tag) && (!needsFolder || (!!account && !!folder));

  const command = (dry_run: boolean): Command => {
    switch (action) {
      case "move_to_device":
        return { cmd: "move_to_device", args: { query, scope, dry_run } };
      case "delete_from_server":
        return { cmd: "delete_from_server", args: { query, scope, dry_run } };
      case "move_to_server":
        return { cmd: "move_to_server", args: { query, scope, account, folder, dry_run } };
      case "move_on_server":
        return { cmd: "move_on_server", args: { query, scope, account, folder, dry_run } };
      case "move_to_box":
        return { cmd: "bulk", args: { action: { action, box }, query, scope, dry_run } };
      case "add_tag":
      case "remove_tag":
        return { cmd: "bulk", args: { action: { action, tag }, query, scope, dry_run } };
      default:
        return { cmd: "bulk", args: { action: { action } as BulkAction, query, scope, dry_run } };
    }
  };

  const run = async (dry: boolean) => {
    await s.attempt(async () => {
      if (MOVES.includes(action)) {
        const r = await ask(command(dry), "move");
        const parts = [`${plural(r.messages, "message")} (${formatSize(r.bytes)})`, `${plural(r.server_copies, "server copy", "server copies")}`];
        if (r.unchanged) parts.push(`${r.unchanged} need nothing done`);
        if (r.not_verified) parts.push(`${r.not_verified} skipped: no verified copy on this device`);
        setOutcome({
          dryRun: dry,
          actionId: null,
          nothing: r.messages === 0,
          text: `${dry ? "Would change" : "Queued"}: ${parts.join(", ")}.${dry ? "" : " The server is changed as soon as it can be reached; for an account that is not checked automatically, the next time its mail is checked."}`,
        });
      } else {
        const r = await ask(command(dry), "bulk");
        setOutcome({
          dryRun: dry,
          actionId: r.action_id,
          nothing: r.changed === 0,
          text: `${plural(r.matched, "message")} match; ${dry ? "would change" : "changed"} ${r.changed} (${formatSize(r.total_size)}).`,
        });
      }
      if (!dry) {
        s.refresh();
        void loadLog();
      }
    });
  };

  const describe = (a: BulkAction): string => {
    const label = ACTION_LABEL[a.action as BulkKind] ?? a.action;
    const name = a.action === "move_to_box" ? s.boxes.find((b) => b.id === a.box)?.name : a.action === "add_tag" || a.action === "remove_tag" ? s.tags.find((t) => t.id === a.tag)?.name : undefined;
    return name ? `${label}: ${name}` : label;
  };

  const undo = async (id: number) => {
    await s.attempt(async () => {
      const r = await ask({ cmd: "undo_bulk", args: { action_id: id } }, "bulk");
      s.notify(`Undone: ${plural(r.changed, "message")} back as they were`);
      setOutcome(null);
      s.refresh();
      void loadLog();
    });
  };

  return (
    <Modal
      title={label ? `Act on ${label}` : "Bulk actions"}
      onClose={s.close}
      wide
      testId="bulk-dialog"
      footer={
        <>
          <span className="grow" />
          <button onClick={s.close}>Close</button>
          <AsyncButton disabled={!ready} onClick={() => run(true)}>
            Preview
          </AsyncButton>
          <AsyncButton className="primary" disabled={!ready || !outcome?.dryRun || outcome.nothing} onClick={() => run(false)} title="Preview first">
            Do it
          </AsyncButton>
        </>
      }
    >
      <Field label="Mail (query)">
        <input value={query} onChange={(e) => setQuery(e.target.value)} aria-label="Bulk query" spellCheck={false} />
      </Field>
      {narrowed && (
        <label className="check">
          <input type="checkbox" checked={narrow} onChange={(e) => setNarrow(e.target.checked)} /> Only the mail shown now ("Show only" is on)
        </label>
      )}
      <div className="cols">
        <Field label="Action">
          <select value={action} onChange={(e) => setAction(e.target.value as BulkKind)} aria-label="Action">
            {(Object.keys(ACTION_LABEL) as BulkKind[])
              .filter((k) => !MOVES.includes(k) || s.accounts.length > 0)
              .map((k) => (
                <option key={k} value={k}>
                  {ACTION_LABEL[k]}
                </option>
              ))}
          </select>
        </Field>
        {action === "move_to_box" && (
          <Field label="Box">
            <select value={box} onChange={(e) => setBox(e.target.value)} aria-label="Box">
              {s.boxes.map((b) => (
                <option key={b.id} value={b.id}>
                  {b.name}
                </option>
              ))}
            </select>
          </Field>
        )}
        {needsTag &&
          (s.tags.length ? (
            <Field label="Tag">
              <select value={tag} onChange={(e) => setTag(e.target.value)} aria-label="Tag">
                {s.tags.map((t) => (
                  <option key={t.id} value={t.id}>
                    {t.name}
                  </option>
                ))}
              </select>
            </Field>
          ) : (
            <p className="muted">There are no tags yet. Make one in the left pane.</p>
          ))}
        {needsFolder && (
          <>
            <Field label="Account">
              <select value={account} onChange={(e) => setAccount(e.target.value)} aria-label="Account">
                {s.accounts.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.name}
                  </option>
                ))}
              </select>
            </Field>
            <Field label="Folder">
              <select value={folder} onChange={(e) => setFolder(e.target.value)} aria-label="Folder">
                {folders.map((f) => (
                  <option key={f.id} value={f.path}>
                    {f.path}
                  </option>
                ))}
              </select>
            </Field>
          </>
        )}
      </div>
      {outcome && (
        <div className={`outcome ${outcome.dryRun ? "preview" : "done"}`} data-testid="bulk-outcome">
          <strong>{outcome.dryRun ? "Preview" : "Done"}:</strong> {outcome.text}
          {!outcome.dryRun && outcome.actionId !== null && (
            <AsyncButton className="link" onClick={() => undo(outcome.actionId!)}>
              Undo
            </AsyncButton>
          )}
        </div>
      )}
      {log.length > 0 && (
        <details className="log">
          <summary>Recent actions</summary>
          <ul>
            {log.map((r) => (
              <li key={r.id} className="row">
                <span className="grow">
                  {shortDate(r.created_at)} · {describe(r.action)} · {plural(r.message_count, "message")} <code>{r.query}</code>
                </span>
                {r.undone_at ? (
                  <span className="muted">undone</span>
                ) : (
                  <AsyncButton className="link" onClick={() => undo(r.id)}>
                    Undo
                  </AsyncButton>
                )}
              </li>
            ))}
          </ul>
        </details>
      )}
    </Modal>
  );
}
