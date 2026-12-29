// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import { ask, CoreError } from "../api";
import { hasFileDialog, pick } from "../files";
import type { Account } from "../generated/Account";
import type { Draft } from "../generated/Draft";
import type { DraftAttachment } from "../generated/DraftAttachment";
import type { Recipient } from "../generated/Recipient";
import { useStore } from "../store";
import { formatSize, plural } from "../util";
import { announceSent, closeThisWindow, onCloseAsked, onFilesDragged, type ComposeRequest } from "../windows";
import { AsyncButton, Field, Icon, Modal } from "./common";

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

function AddressInput({ label, value, onChange, autoFocus }: { label: string; value: string; onChange: (v: string) => void; autoFocus?: boolean }) {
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
      <input value={value} onChange={(e) => onChange(e.target.value)} list={id} aria-label={label} spellCheck={false} autoComplete="off" autoFocus={autoFocus} />
      <datalist id={id}>
        {options.map((o) => (
          <option key={o} value={o} />
        ))}
      </datalist>
    </Field>
  );
}

const TITLE: Record<ComposeRequest["kind"], string> = { new: "New message", reply: "Reply", reply_all: "Reply to all", forward: "Forward" };

interface Fields {
  account: string;
  to: string;
  cc: string;
  bcc: string;
  subject: string;
  text: string;
}

/** A file in the message, as the list shows it. */
interface Attached {
  key: number;
  what: DraftAttachment;
  name: string;
  size: number;
}

const wrong = (e: unknown) => (e instanceof CoreError ? e.message : String(e));

/** The content of a file the page was given, for files without a path. */
function base64(f: File): Promise<string> {
  return new Promise((res, rej) => {
    const r = new FileReader();
    r.onload = () => res(String(r.result).split(",", 2)[1] ?? "");
    r.onerror = () => rej(new Error(`cannot read ${f.name}; only files can be attached`));
    r.readAsDataURL(f);
  });
}

/**
 * Write, reply, forward (with attachments). The same in a window of its own
 * and over the list on a phone; `frame` puts the parts in their places.
 */
function ComposeForm({
  request,
  onClose,
  onSent,
  inWindow,
  frame,
}: {
  request: ComposeRequest;
  onClose: () => void;
  onSent: (recipients: number) => Promise<void> | void;
  inWindow?: boolean;
  frame: (parts: { title: string; close: () => void; body: ReactNode; footer: ReactNode }) => ReactNode;
}) {
  const [accounts, setAccounts] = useState<Account[] | null>(null);
  const [f, setF] = useState<Fields>({ account: "", to: "", cc: "", bcc: "", subject: "", text: "" });
  const [files, setFiles] = useState<Attached[]>([]);
  const [inReplyTo, setInReplyTo] = useState<number | undefined>();
  const [check, setCheck] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [asking, setAsking] = useState(false);
  const [dragged, setDragged] = useState(false);
  const nextKey = useRef(1);
  const filesNow = useRef(files);
  filesNow.current = files;

  // What was there from the start, to know whether anything has been written.
  const written = JSON.stringify([f.to, f.cc, f.bcc, f.subject, f.text, files.map((a) => a.key)]);
  const start = useRef<string | null>(null);
  const changed = useRef(false);
  changed.current = start.current !== null && start.current !== written;

  /** Put files in the list, with the names and sizes the core gives; say which cannot be attached. */
  const add = useCallback(async (list: DraftAttachment[]): Promise<Attached[]> => {
    const has = (a: DraftAttachment) => a.source === "file" && filesNow.current.some((x) => x.what.source === "file" && x.what.path === a.path);
    const fresh = list.filter((a) => !has(a));
    if (!fresh.length) return filesNow.current;
    const info = await ask({ cmd: "draft_attachments", args: { attachments: fresh } }, "draft_attachments");
    const good = fresh.flatMap((what, i) => (info[i].problem ? [] : [{ key: nextKey.current++, what, name: info[i].name, size: info[i].size }]));
    const bad = info.flatMap((i) => (i.problem ? [i.problem] : []));
    const all = [...filesNow.current, ...good];
    filesNow.current = all;
    setFiles(all);
    setCheck(null);
    setError(bad.length ? `Not attached: ${bad.join("; ")}` : null);
    return all;
  }, []);
  const addPaths = useCallback((paths: string[]) => void add(paths.map((path) => ({ source: "file", path }))).catch((e) => setError(wrong(e))), [add]);
  const addContent = useCallback(
    async (list: File[]) => {
      try {
        await add(await Promise.all(list.map(async (x) => ({ source: "data" as const, name: x.name || "pasted", data: await base64(x) }))));
      } catch (e) {
        setError(wrong(e instanceof Error ? e.message : e));
      }
    },
    [add],
  );

  useEffect(() => {
    let live = true;
    (async () => {
      const [all, draft] = await Promise.all([
        ask({ cmd: "list_accounts" }, "accounts"),
        request.kind === "new" ? null : ask({ cmd: "reply_draft", args: { message: request.message, kind: request.kind } }, "draft"),
      ]);
      if (!live) return;
      const sendable = all.filter((a) => a.smtp);
      const fields = {
        account: (sendable.find((a) => a.id === draft?.account) ?? sendable[0])?.id ?? "",
        to: formatRecipients(draft?.to ?? []),
        cc: formatRecipients(draft?.cc ?? []),
        bcc: formatRecipients(draft?.bcc ?? []),
        subject: draft?.subject ?? "",
        text: draft?.text ?? "",
      };
      const had = draft?.attachments.length ? await add(draft.attachments) : [];
      if (!live) return;
      start.current = JSON.stringify([fields.to, fields.cc, fields.bcc, fields.subject, fields.text, had.map((a) => a.key)]);
      setInReplyTo(draft?.in_reply_to);
      setF(fields);
      setAccounts(sendable);
    })().catch((e) => live && setError(wrong(e)));
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Nothing that was written is lost without a question.
  const close = () => (changed.current ? setAsking(true) : onClose());
  useEffect(
    () =>
      inWindow
        ? onCloseAsked(() => {
            if (changed.current) setAsking(true);
            return !changed.current;
          })
        : undefined,
    [inWindow],
  );
  useEffect(() => (inWindow ? onFilesDragged(setDragged, addPaths) : undefined), [inWindow, addPaths]);
  useEffect(() => {
    if (inWindow) document.title = f.subject.trim() || TITLE[request.kind];
  }, [inWindow, f.subject, request.kind]);

  const set = (patch: Partial<Fields>) => {
    setF((old) => ({ ...old, ...patch }));
    setCheck(null);
  };
  const build = (): Draft => ({
    account: f.account,
    to: parseRecipients(f.to),
    cc: parseRecipients(f.cc),
    bcc: parseRecipients(f.bcc),
    subject: f.subject,
    text: f.text,
    in_reply_to: inReplyTo,
    attachments: files.map((a) => a.what),
  });
  const deliver = async (dry_run: boolean) => {
    setError(null);
    try {
      const r = await ask({ cmd: "send", args: { draft: build(), dry_run } }, "sent");
      if (dry_run) return setCheck(`Ready: ${plural(r.recipients, "recipient")}, ${formatSize(r.bytes)}${r.sent_folder ? `; a copy goes to ${r.sent_folder}` : ""}.`);
      changed.current = false;
      start.current = null;
      await onSent(r.recipients);
      onClose();
    } catch (e) {
      setError(wrong(e));
    }
  };

  const chooser = useRef<HTMLInputElement>(null);
  const choose = async () => {
    // Where there is no dialog that gives paths (Android, a browser), the
    // page's own chooser gives the content.
    if (!hasFileDialog) return chooser.current?.click();
    try {
      const paths = await pick("files", "Attach files", "attach");
      if (paths) addPaths(paths);
    } catch (e) {
      setError(wrong(e));
    }
  };

  // For a reply, start writing above the quoted text.
  const textEl = useMemo(
    () => (el: HTMLTextAreaElement | null) => {
      if (!el || (request.kind !== "reply" && request.kind !== "reply_all")) return;
      el.focus();
      el.setSelectionRange(0, 0);
      el.scrollTop = 0;
    },
    [request.kind],
  );

  const holdsFiles = (d: DataTransfer) => d.types.includes("Files");
  const total = files.reduce((n, a) => n + a.size, 0);
  const body =
    accounts === null ? (
      !error && <p className="muted">Loading…</p>
    ) : (
      <div
        className={`compose ${dragged ? "dragged" : ""}`}
        onDragOver={(e) => {
          if (!holdsFiles(e.dataTransfer)) return;
          e.preventDefault();
          setDragged(true);
        }}
        onDragLeave={(e) => !e.currentTarget.contains(e.relatedTarget as Node | null) && setDragged(false)}
        onDrop={(e) => {
          if (!holdsFiles(e.dataTransfer)) return;
          e.preventDefault();
          setDragged(false);
          // In the app the paths come from the shell (onFilesDragged).
          if (!hasFileDialog) void addContent([...e.dataTransfer.files]);
        }}
        onPaste={(e) => {
          const pasted = [...e.clipboardData.files];
          if (!pasted.length || e.clipboardData.getData("text/plain")) return;
          e.preventDefault();
          void addContent(pasted);
        }}
      >
        {accounts.length === 0 && <p className="error">Add an account with an outgoing (SMTP) server to send mail.</p>}
        <Field label="From">
          <select value={f.account} onChange={(e) => set({ account: e.target.value })} aria-label="From">
            {accounts.map((a) => (
              <option key={a.id} value={a.id}>
                {a.name} &lt;{a.email}&gt;
              </option>
            ))}
          </select>
        </Field>
        <AddressInput label="To" value={f.to} onChange={(to) => set({ to })} autoFocus={!inReplyTo} />
        <div className="cols">
          <AddressInput label="Cc" value={f.cc} onChange={(cc) => set({ cc })} />
          <AddressInput label="Bcc" value={f.bcc} onChange={(bcc) => set({ bcc })} />
        </div>
        <Field label="Subject">
          <input value={f.subject} onChange={(e) => set({ subject: e.target.value })} aria-label="Subject" />
        </Field>
        <textarea className="compose-text" value={f.text} onChange={(e) => set({ text: e.target.value })} aria-label="Message text" rows={10} ref={textEl} />
        {files.length > 0 && (
          <section className="attached" aria-label="Attached files">
            <span className="muted">
              {plural(files.length, "file")}, {formatSize(total)}
            </span>
            <ul>
              {files.map((a) => (
                <li key={a.key} title={a.what.source === "file" ? a.what.path : a.name}>
                  <Icon name="clip" size={14} />
                  <span className="name">{a.name}</span>
                  <span className="meta">{formatSize(a.size)}</span>
                  <button aria-label={`Remove ${a.name}`} title="Remove" onClick={() => setFiles((all) => all.filter((x) => x.key !== a.key))}>
                    ×
                  </button>
                </li>
              ))}
            </ul>
          </section>
        )}
        <input
          type="file"
          multiple
          hidden
          ref={chooser}
          onChange={(e) => {
            void addContent([...(e.target.files ?? [])]);
            // So that the same file can be chosen again after it was removed.
            e.target.value = "";
          }}
        />
        {dragged && <div className="drop-here">Drop the files here to attach them</div>}
      </div>
    );

  const footer = asking ? (
    <div className="ask-close" role="alertdialog" aria-label="Close without sending?">
      <span className="grow">
        <strong>Close without sending?</strong> What you have written is not kept.
      </span>
      <button autoFocus onClick={() => setAsking(false)}>
        Keep writing
      </button>
      <button
        className="danger"
        onClick={() => {
          changed.current = false;
          start.current = null;
          onClose();
        }}
      >
        Discard message
      </button>
    </div>
  ) : (
    <>
      <AsyncButton onClick={choose} disabled={accounts === null} title="Attach files; they can also be dropped on the message">
        <Icon name="clip" /> Attach files…
      </AsyncButton>
      {error ? (
        <span className="error grow" role="alert">
          {error}
        </span>
      ) : (
        <span className="muted grow" data-testid="compose-check">
          {check}
        </span>
      )}
      <button onClick={close}>Discard</button>
      <AsyncButton disabled={!f.account} onClick={() => deliver(true)} title="Check the message without sending it">
        Check
      </AsyncButton>
      <AsyncButton className="primary" disabled={!f.account} onClick={() => deliver(false)}>
        Send
      </AsyncButton>
    </>
  );

  return frame({ title: TITLE[request.kind], close, body, footer });
}

/** Writing in a window of its own: all there is in that window. */
export function ComposeWindow({ request }: { request: ComposeRequest }) {
  return (
    <ComposeForm
      request={request}
      inWindow
      onClose={() => void closeThisWindow()}
      onSent={announceSent}
      frame={({ title, body, footer }) => (
        <main className="compose-window" data-testid="compose" aria-label={title}>
          <div className="compose-main">{body}</div>
          <footer className="modal-foot">{footer}</footer>
        </main>
      )}
    />
  );
}

/** Writing over the list, where there are no windows (a phone). */
export function ComposeDialog({ request }: { request: ComposeRequest }) {
  const s = useStore();
  return (
    <ComposeForm
      request={request}
      onClose={s.close}
      onSent={(n) => {
        s.notify(`Sent to ${plural(n, "recipient")}`);
        s.refresh();
      }}
      frame={({ title, close, body, footer }) => (
        <Modal title={title} onClose={close} wide testId="compose" footer={footer}>
          {body}
        </Modal>
      )}
    />
  );
}
