// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useRef, useState } from "react";

import { ask } from "../api";
import type { DuplicateReport } from "../generated/DuplicateReport";
import type { PendingOp } from "../generated/PendingOp";
import type { HtmlMail } from "../generated/HtmlMail";
import type { Settings } from "../generated/Settings";
import type { Skin } from "../generated/Skin";
import { SKINS, wear } from "../skins";
import { useStore } from "../store";
import { formatSize, plural, shortDate } from "../util";
import { announceSkin, mailProgram } from "../windows";
import { AsyncButton, Field, Modal } from "./common";

/** Duplicates at three levels, and moving the extra copies to the trash (workflow 8). */
export function DuplicatesDialog() {
  const s = useStore();
  const [scopeQuery, setScopeQuery] = useState("");
  const [report, setReport] = useState<DuplicateReport | null>(null);
  const [preview, setPreview] = useState<string | null>(null);
  const find = async () => {
    const r = await s.attempt(() => ask({ cmd: "find_duplicates", args: { query: scopeQuery || undefined, offset: 0, limit: 50 } }, "duplicates"));
    if (r) setReport(r);
    setPreview(null);
  };
  useEffect(() => {
    void find();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const places = (p: { kind: string; name: string }[]) => p.map((x) => (x.kind === "server" ? `server: ${x.name}` : `imported: ${x.name}`)).join(", ");

  return (
    <Modal
      title="Duplicates"
      onClose={s.close}
      wide
      testId="duplicates-dialog"
      footer={
        <>
          {preview && (
            <span className="grow" data-testid="dup-preview">
              {preview}
            </span>
          )}
          <span className="grow" />
          <AsyncButton
            disabled={!report || report.message_id + report.content === 0}
            onClick={async () => {
              const r = await s.attempt(() => ask({ cmd: "trash_duplicates", args: { query: scopeQuery || undefined, dry_run: true } }, "bulk"));
              if (r) setPreview(`Would move ${plural(r.changed, "duplicate")} (${formatSize(r.total_size)}) to the trash, keeping one of each.`);
            }}
          >
            Preview cleanup
          </AsyncButton>
          <AsyncButton
            className="primary"
            disabled={!preview}
            onClick={async () => {
              const r = await s.attempt(() => ask({ cmd: "trash_duplicates", args: { query: scopeQuery || undefined, dry_run: false } }, "bulk"));
              if (!r) return;
              const id = r.action_id;
              s.notify(`Moved ${plural(r.changed, "duplicate")} to the trash`, {
                undo:
                  id === null
                    ? undefined
                    : async () => {
                        await ask({ cmd: "undo_bulk", args: { action_id: id } }, "bulk");
                        s.refresh();
                      },
              });
              s.refresh();
              await find();
            }}
          >
            Move duplicates to trash
          </AsyncButton>
        </>
      }
    >
      <div className="row">
        <input className="grow" value={scopeQuery} onChange={(e) => setScopeQuery(e.target.value)} placeholder="Only among mail matching… (empty: all mail)" aria-label="Duplicate scope" />
        <AsyncButton onClick={find}>Find</AsyncButton>
      </div>
      {report && (
        <>
          <ul className="summary" data-testid="dup-summary">
            <li>
              <strong>{report.identical}</strong> identical copies (already stored once)
            </li>
            <li>
              <strong>{report.message_id}</strong> with the same Message-ID
            </li>
            <li>
              <strong>{report.content}</strong> with the same sender, date and text
            </li>
            <li>
              <strong>{formatSize(report.extra_size)}</strong> taken by duplicates
            </li>
          </ul>
          <table className="plain">
            <thead>
              <tr>
                <th>Keep</th>
                <th>Duplicates</th>
              </tr>
            </thead>
            <tbody>
              {report.groups.map((g) => (
                <tr key={g.keep.id}>
                  <td>
                    <button className="link" onClick={() => (s.close(), s.setCurrent(g.keep.id))}>
                      {g.keep.subject || "(no subject)"}
                    </button>
                    <div className="muted">
                      {g.keep.from_addr} · {shortDate(g.keep.date)} · {places(g.keep.places)}
                    </div>
                  </td>
                  <td>
                    {g.others.length === 0
                      ? "Identical copies only"
                      : g.others.map((o) => (
                          <div key={o.message.id} className="muted">
                            {o.level === "message_id" ? "Same Message-ID" : "Same content"} · {places(o.message.places)}
                          </div>
                        ))}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {report.total_groups > report.groups.length && <p className="muted">Showing {report.groups.length} of {report.total_groups} groups.</p>}
        </>
      )}
    </Modal>
  );
}

/** The licences of the fonts that come with the skins, which must be there to read. */
function FontLicences() {
  const [texts, setTexts] = useState<[string, string][] | null>(null);
  return (
    <details className="licences" onToggle={(e) => e.currentTarget.open && !texts && void import("../licences").then((m) => setTexts(m.FONT_LICENCES))}>
      <summary>Fonts of the skins, and their licences</summary>
      {texts?.map(([name, text]) => (
        <details key={name}>
          <summary>{name}</summary>
          <pre>{text}</pre>
        </details>
      ))}
    </details>
  );
}

/** Settings: the skin, trash, own addresses, remote content. */
export function SettingsDialog() {
  const s = useStore();
  const [form, setForm] = useState<Settings | null>(s.settings);
  const [trash, setTrash] = useState<string | null>(null);
  // Whether the system opens mail links in Lalia, where that is known.
  const [links, setLinks] = useState<boolean | null>(null);
  const { attempt } = s;
  useEffect(() => void attempt(async () => setLinks(await mailProgram())), [attempt]);
  // A skin shows as it is chosen. When the dialog closes, the one that is
  // saved comes back: the same one, if that was what "Save" did.
  const saved = useRef(s.settings);
  saved.current = s.settings;
  const [skin, effects] = [form?.skin, form?.screen_effects];
  useEffect(() => {
    if (skin !== undefined && effects !== undefined) wear({ skin, screen_effects: effects });
  }, [skin, effects]);
  useEffect(
    () => () => {
      if (saved.current) wear(saved.current);
    },
    [],
  );
  if (!form) return null;
  const lines = (v: string) =>
    v
      .split(/[\n,]/)
      .map((x) => x.trim())
      .filter(Boolean);
  return (
    <Modal
      title="Settings"
      onClose={s.close}
      testId="settings-dialog"
      footer={
        <>
          <span className="grow" />
          <button onClick={s.close}>Cancel</button>
          <AsyncButton
            className="primary"
            onClick={async () => {
              const ok = await s.attempt(() => ask({ cmd: "save_settings", args: form }, "done"));
              if (ok) {
                void announceSkin();
                await s.reloadMeta();
                s.close();
              }
            }}
          >
            Save
          </AsyncButton>
        </>
      }
    >
      <div className="cols">
        <Field label="Skin">
          <select value={form.skin} onChange={(e) => setForm({ ...form, skin: e.target.value as Skin })} aria-label="Skin">
            {Object.entries(SKINS).map(([id, k]) => (
              <option key={id} value={id}>
                {k.name}
              </option>
            ))}
          </select>
        </Field>
        <Field label="HTML mail opens">
          <select value={form.html_mail} onChange={(e) => setForm({ ...form, html_mail: e.target.value as HtmlMail })} aria-label="HTML mail opens">
            <option value="skin">As the skin does it</option>
            <option value="restyled">In the skin's style</option>
            <option value="as_sent">As it was sent</option>
          </select>
        </Field>
      </div>
      {SKINS[form.skin].effects && (
        <label className="check">
          <input type="checkbox" checked={form.screen_effects} onChange={(e) => setForm({ ...form, screen_effects: e.target.checked })} />
          Scanlines and glow
        </label>
      )}
      <FontLicences />
      <Field label="Days mail stays in the trash" hint="Emptying the trash removes only mail older than this.">
        <input type="number" min={0} max={3650} value={form.trash_retention_days} onChange={(e) => setForm({ ...form, trash_retention_days: Number(e.target.value) })} aria-label="Trash days" />
      </Field>
      <div className="row">
        <AsyncButton
          onClick={async () => {
            const r = await s.attempt(() => ask({ cmd: "empty_trash", args: { dry_run: true } }, "purge"));
            if (r) setTrash(`${plural(r.messages, "message")} (${formatSize(r.bytes)}) are due to be removed; ${r.not_yet_due} are not yet due.`);
          }}
        >
          Check the trash
        </AsyncButton>
        <AsyncButton
          className="danger"
          onClick={async () => {
            if (!window.confirm("Remove the mail that is due in the trash for good? This cannot be undone.")) return;
            const r = await s.attempt(() => ask({ cmd: "empty_trash", args: { dry_run: false } }, "purge"));
            if (r) setTrash(`Removed ${plural(r.messages, "message")} for good.`);
            s.refresh();
          }}
        >
          Empty the trash
        </AsyncButton>
      </div>
      {trash && <p data-testid="trash-status">{trash}</p>}
      <Field label="My other addresses (one per line)" hint="Used to tell mail you sent from mail you received.">
        <textarea rows={3} value={form.own_addresses.join("\n")} onChange={(e) => setForm({ ...form, own_addresses: lines(e.target.value) })} aria-label="Own addresses" />
      </Field>
      <Field label="Senders whose remote pictures load (one per line)">
        <textarea rows={3} value={form.remote_content_senders.join("\n")} onChange={(e) => setForm({ ...form, remote_content_senders: lines(e.target.value) })} aria-label="Remote content senders" />
      </Field>
      {links !== null && (
        <div className="row" data-testid="mail-links">
          {links ? (
            <span>Mail links in other programs open in Lalia.</span>
          ) : (
            <>
              <span className="grow">Mail links in other programs open in another mail program.</span>
              <AsyncButton
                onClick={async () => {
                  const now = await attempt(() => mailProgram(true));
                  if (now !== undefined) setLinks(now);
                }}
              >
                Open them in Lalia
              </AsyncButton>
            </>
          )}
        </div>
      )}
    </Modal>
  );
}

/** Changes waiting to be made on the servers. */
export function OpsDialog() {
  const s = useStore();
  const [ops, setOps] = useState<PendingOp[]>([]);
  const load = async () => setOps((await s.attempt(() => ask({ cmd: "list_pending_ops", args: {} }, "pending_ops"))) ?? []);
  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const what = (o: PendingOp) => {
    const p = o.payload;
    switch (p.op) {
      case "flags":
        return `Flags on ${plural(p.messages.length, "message")}`;
      case "delete":
        return `Delete ${plural(p.copies.length, "server copy", "server copies")}`;
      case "move":
        return `Move ${plural(p.copies.length, "message")} to ${p.to}`;
      case "upload":
        return `Upload to ${p.folder}`;
      default:
        return "Change";
    }
  };
  return (
    <Modal
      title="Server changes"
      onClose={s.close}
      testId="ops-dialog"
      footer={
        <>
          <span className="grow" />
          <AsyncButton
            onClick={async () => {
              await s.attempt(() => ask({ cmd: "retry_pending_ops", args: {} }, "count"));
              await load();
              s.refresh();
            }}
          >
            Retry failed
          </AsyncButton>
          <button onClick={s.close}>Close</button>
        </>
      }
    >
      <p className="muted">Changes to mail on the servers are queued here and sent as soon as the server can be reached, so nothing is lost when you are offline. Moves and deletions for an account that is not checked automatically wait until its mail is checked.</p>
      {ops.length === 0 && <p>Nothing waiting.</p>}
      <ul className="plain-list">
        {ops.map((o) => (
          <li key={o.id} className="row">
            <span className={`state state-${o.state}`}>{o.state}</span>
            <span className="grow">
              {what(o)}
              {o.last_error && <small className="error"> — {o.last_error}</small>}
            </span>
            {o.state !== "done" && (
              <AsyncButton
                className="link"
                onClick={async () => {
                  await s.attempt(() => ask({ cmd: "cancel_pending_op", args: { id: o.id } }, "done"));
                  await load();
                  s.refresh();
                }}
              >
                Cancel
              </AsyncButton>
            )}
          </li>
        ))}
      </ul>
    </Modal>
  );
}

export const SHORTCUTS: [string, string][] = [
  ["j / ↓", "Next message"],
  ["k / ↑", "Previous message"],
  ["/", "Search"],
  ["c", "Write a message"],
  ["r", "Reply"],
  ["a", "Reply to all"],
  ["f", "Forward"],
  ["l", "Make a filter from this mail"],
  ["s", "Flag or unflag"],
  ["u", "Mark read or unread"],
  ["Delete / #", "Move to the trash"],
  ["1 – 4", "List, table, conversations, attachment grid"],
  ["g then i", "Go to the inbox"],
  ["g then a", "Go to all mail"],
  ["g then s", "Go to sent mail"],
  ["g then d", "Go to drafts"],
  ["g then t", "Go to attachments"],
  ["b", "Bulk actions on what is shown"],
  ["Escape", "Close a dialog, or clear the selection"],
  ["?", "This list"],
];

/** In the address book, on a row. */
const BOOK_KEYS: [string, string][] = [
  ["↑ ↓", "Go to another person; with Shift, select several"],
  ["Space", "Select one more, or let go of them"],
  ["Enter", "Write to those selected"],
  ["Ctrl+C", "Copy names and addresses"],
];

export function HelpDialog() {
  const s = useStore();
  return (
    <Modal title="Keyboard shortcuts" onClose={s.close} testId="help-dialog">
      <table className="plain">
        <tbody>
          {SHORTCUTS.map(([k, v]) => (
            <tr key={k}>
              <th>
                <kbd>{k}</kbd>
              </th>
              <td>{v}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <h3>In the address book</h3>
      <table className="plain">
        <tbody>
          {BOOK_KEYS.map(([k, v]) => (
            <tr key={k}>
              <th>
                <kbd>{k}</kbd>
              </th>
              <td>{v}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </Modal>
  );
}
