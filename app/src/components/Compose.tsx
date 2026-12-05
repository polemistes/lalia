// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useState } from "react";

import { ask } from "../api";
import type { Draft } from "../generated/Draft";
import type { DraftAttachment } from "../generated/DraftAttachment";
import type { Recipient } from "../generated/Recipient";
import { useStore } from "../store";
import { formatSize, plural } from "../util";
import { AsyncButton, Field, Modal, PathField } from "./common";

export function formatRecipients(list: Recipient[]): string {
  return list.map((r) => (r.name ? `${r.name.includes(",") ? `"${r.name}"` : r.name} <${r.address}>` : r.address)).join(", ");
}

/** "Anna <a@x>, b@y" → recipients. Commas inside quotes are kept. */
export function parseRecipients(text: string): Recipient[] {
  const parts: string[] = [];
  let cur = "";
  let quoted = false;
  for (const ch of text) {
    if (ch === '"') quoted = !quoted;
    if ((ch === "," || ch === ";") && !quoted) {
      parts.push(cur);
      cur = "";
    } else cur += ch;
  }
  parts.push(cur);
  return parts
    .map((p) => p.trim())
    .filter(Boolean)
    .map((p) => {
      const m = /^(.*?)\s*<([^>]+)>$/.exec(p);
      return m ? { name: m[1].replace(/^"|"$/g, "").trim(), address: m[2].trim() } : { name: "", address: p };
    });
}

function AddressInput({ label, value, onChange }: { label: string; value: string; onChange: (v: string) => void }) {
  const [options, setOptions] = useState<string[]>([]);
  const id = `ac-${label}`;
  useEffect(() => {
    const last = value.split(",").pop()?.trim() ?? "";
    if (last.length < 2) return setOptions([]);
    const t = window.setTimeout(async () => {
      try {
        const r = await ask({ cmd: "list_contacts", args: { text: last, limit: 8 } }, "contacts");
        const head = value.includes(",") ? `${value.slice(0, value.lastIndexOf(",") + 1)} ` : "";
        setOptions(r.contacts.flatMap((c) => c.addresses.map((a) => `${head}${formatRecipients([{ name: c.display_name, address: a.address }])}`)));
      } catch {
        setOptions([]);
      }
    }, 150);
    return () => window.clearTimeout(t);
  }, [value]);
  return (
    <Field label={label}>
      <input value={value} onChange={(e) => onChange(e.target.value)} list={id} aria-label={label} spellCheck={false} autoComplete="off" />
      <datalist id={id}>
        {options.map((o) => (
          <option key={o} value={o} />
        ))}
      </datalist>
    </Field>
  );
}

/** Write, reply, forward (with attachments). */
export function Compose({ draft }: { draft?: Draft }) {
  const s = useStore();
  const sendable = s.accounts.filter((a) => a.smtp);
  const [account, setAccount] = useState(draft?.account || sendable[0]?.id || "");
  const [to, setTo] = useState(formatRecipients(draft?.to ?? []));
  const [cc, setCc] = useState(formatRecipients(draft?.cc ?? []));
  const [bcc, setBcc] = useState(formatRecipients(draft?.bcc ?? []));
  const [subject, setSubject] = useState(draft?.subject ?? "");
  const [text, setText] = useState(draft?.text ?? "");
  const [attachments, setAttachments] = useState<DraftAttachment[]>(draft?.attachments ?? []);
  const [path, setPath] = useState("");
  const [check, setCheck] = useState<string | null>(null);

  const build = (): Draft => ({
    account,
    to: parseRecipients(to),
    cc: parseRecipients(cc),
    bcc: parseRecipients(bcc),
    subject,
    text,
    in_reply_to: draft?.in_reply_to,
    attachments,
  });

  return (
    <Modal
      title={draft?.in_reply_to ? (subject.toLowerCase().startsWith("fwd") ? "Forward" : "Reply") : "New message"}
      onClose={s.close}
      wide
      testId="compose"
      footer={
        <>
          {check && (
            <span className="muted grow" data-testid="compose-check">
              {check}
            </span>
          )}
          <span className="grow" />
          <button onClick={s.close}>Discard</button>
          <AsyncButton
            disabled={!account}
            onClick={async () => {
              const r = await s.attempt(() => ask({ cmd: "send", args: { draft: build(), dry_run: true } }, "sent"));
              if (r) setCheck(`Ready: ${plural(r.recipients, "recipient")}, ${formatSize(r.bytes)}${r.sent_folder ? `; a copy goes to ${r.sent_folder}` : ""}.`);
            }}
          >
            Check
          </AsyncButton>
          <AsyncButton
            className="primary"
            disabled={!account}
            onClick={async () => {
              const r = await s.attempt(() => ask({ cmd: "send", args: { draft: build(), dry_run: false } }, "sent"));
              if (r) {
                s.notify(`Sent to ${plural(r.recipients, "recipient")}`);
                s.close();
                s.refresh();
              }
            }}
          >
            Send
          </AsyncButton>
        </>
      }
    >
      {sendable.length === 0 && <p className="error">Add an account with an outgoing (SMTP) server to send mail.</p>}
      <Field label="From">
        <select value={account} onChange={(e) => setAccount(e.target.value)} aria-label="From">
          {sendable.map((a) => (
            <option key={a.id} value={a.id}>
              {a.name} &lt;{a.email}&gt;
            </option>
          ))}
        </select>
      </Field>
      <AddressInput label="To" value={to} onChange={setTo} />
      <div className="cols">
        <AddressInput label="Cc" value={cc} onChange={setCc} />
        <AddressInput label="Bcc" value={bcc} onChange={setBcc} />
      </div>
      <Field label="Subject">
        <input value={subject} onChange={(e) => setSubject(e.target.value)} aria-label="Subject" />
      </Field>
      <textarea className="compose-text" value={text} onChange={(e) => setText(e.target.value)} aria-label="Message text" rows={14} />
      <fieldset>
        <legend>Attachments</legend>
        <ul className="plain-list">
          {attachments.map((a, i) => (
            <li key={i} className="row">
              <span className="grow">{a.source === "file" ? a.path : `Attachment ${a.id} from the original mail`}</span>
              <button className="link" onClick={() => setAttachments(attachments.filter((_, k) => k !== i))}>
                Remove
              </button>
            </li>
          ))}
        </ul>
        <div className="row">
          <div className="grow">
            <PathField label="Attach a file" value={path} onChange={setPath} mode="open-file" />
          </div>
          <button
            disabled={!path}
            onClick={() => {
              setAttachments([...attachments, { source: "file", path }]);
              setPath("");
            }}
          >
            Attach
          </button>
        </div>
      </fieldset>
    </Modal>
  );
}
