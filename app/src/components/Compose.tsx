// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";

import { ask, CoreError } from "../api";
import { hasFileDialog, pick } from "../files";
import type { Account } from "../generated/Account";
import type { Draft } from "../generated/Draft";
import type { DraftAttachment } from "../generated/DraftAttachment";
import type { PeopleRecipients } from "../generated/PeopleRecipients";
import type { Recipient } from "../generated/Recipient";
import { copyText, recipientsOf } from "../people";
import { useStore } from "../store";
import { formatSize, plural } from "../util";
import { announcePeople, announceSent, closeThisWindow, onCloseAsked, onFilesDragged, onPeople, shellTakesFiles, type ComposeRequest } from "../windows";
import { AsyncButton, Field, Icon, Modal } from "./common";
import { GroupDialog } from "./PeopleMenu";
import { PeopleBook } from "./PeoplePanel";
import { RecipientFields, useRecipients, type FieldName } from "./Recipients";

const TITLE: Record<ComposeRequest["kind"], string> = { new: "New message", mailto: "New message", reply: "Reply", reply_all: "Reply to all", forward: "Forward" };

interface Fields {
  account: string;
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

const wrong = (e: unknown) => (e instanceof CoreError || e instanceof Error ? e.message : String(e));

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
  frame: (parts: { title: string; close: () => void; body: ReactNode; side: ReactNode; footer: ReactNode }) => ReactNode;
}) {
  const [accounts, setAccounts] = useState<Account[] | null>(null);
  const [f, setF] = useState<Fields>({ account: "", subject: "", text: "" });
  const fail = useCallback((e: unknown) => setError(wrong(e)), []);
  const r = useRecipients(fail);
  // Closing, or many who would see each other's addresses (their number).
  const [many, setMany] = useState<number | null>(null);
  // The address book beside the message.
  const [book, setBook] = useState(false);
  const [bookVersion, setBookVersion] = useState(0);
  useEffect(() => onPeople(() => setBookVersion((v) => v + 1)), []);
  const peopleChanged = useCallback(() => {
    setBookVersion((v) => v + 1);
    void announcePeople();
  }, []);
  // Everyone in the message, about to be put in a group.
  const [grouping, setGrouping] = useState<Recipient[] | null>(null);
  // The account was chosen here, for the people it is to.
  const [accountNote, setAccountNote] = useState(false);
  const ownChoice = useRef(false);
  /** Where writing starts. */
  const startAt = useRef<"to" | "subject" | "text">("to");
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
  const people = JSON.stringify((["to", "cc", "bcc"] as const).map((k) => r.blocks[k].map((b) => b.address)));
  const written = JSON.stringify([people, Object.values(r.typed).join("").trim(), f.subject, f.text, files.map((a) => a.key)]);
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
        setError(wrong(e));
      }
    },
    [add],
  );

  useEffect(() => {
    let live = true;
    (async () => {
      const [all, draft] = await Promise.all([
        ask({ cmd: "list_accounts" }, "accounts"),
        request.kind === "new"
          ? null
          : request.kind === "mailto"
            ? ask({ cmd: "parse_mailto", args: { link: request.link } }, "draft")
            : ask({ cmd: "reply_draft", args: { message: request.message, kind: request.kind } }, "draft"),
      ]);
      if (!live) return;
      const sendable = all.filter((a) => a.smtp);
      const fields = {
        account: (sendable.find((a) => a.id === draft?.account) ?? sendable[0])?.id ?? "",
        subject: draft?.subject ?? "",
        text: draft?.text ?? "",
      };
      const who = request.kind === "new" ? request : draft;
      for (const k of ["to", "cc", "bcc"] as const) {
        const list = who?.[k] ?? [];
        if (!list.length) continue;
        // What a link has for an address may be none.
        if (request.kind === "mailto") await r.read(k, (await recipientsOf([], list)).text);
        else r.add(k, list);
      }
      const had = draft?.attachments.length ? await add(draft.attachments) : [];
      if (!live) return;
      const there = r.now.current.blocks;
      const start_people = JSON.stringify((["to", "cc", "bcc"] as const).map((k) => there[k].map((b) => b.address)));
      start.current = JSON.stringify([start_people, "", fields.subject, fields.text, had.map((a) => a.key)]);
      startAt.current = !there.to.length && !there.cc.length && !there.bcc.length ? "to" : fields.subject ? "text" : "subject";
      ownChoice.current = request.kind !== "new" && request.kind !== "mailto";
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
  const { read } = r;
  useEffect(() => (inWindow ? onFilesDragged(setDragged, addPaths, (link) => void read("to", link)) : undefined), [inWindow, addPaths, read]);
  // A new message is sent from the account last used with those it is to.
  useEffect(() => {
    if (!accounts || ownChoice.current) return;
    const addresses = (["to", "cc", "bcc"] as const).flatMap((k) => r.blocks[k].filter((b) => !b.problem).map((b) => b.address));
    let live = true;
    void (async () => {
      const id = addresses.length ? (await ask({ cmd: "account_for", args: { addresses } }, "account_id")).id : null;
      if (!live || ownChoice.current) return;
      const known = accounts.some((a) => a.id === id);
      const account = known ? id! : (accounts[0]?.id ?? "");
      setF((old) => (old.account === account ? old : { ...old, account }));
      setAccountNote(known && account !== accounts[0]?.id);
    })().catch(fail);
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [people, accounts]);
  // The question about Bcc, and what was checked, are about who was there then.
  useEffect(() => {
    setMany(null);
    setCheck(null);
  }, [people]);
  useEffect(() => {
    if (inWindow) document.title = f.subject.trim() || TITLE[request.kind];
  }, [inWindow, f.subject, request.kind]);

  const set = (patch: Partial<Fields>) => {
    setF((old) => ({ ...old, ...patch }));
    setCheck(null);
  };
  const deliver = async (dry_run: boolean, asked = false) => {
    setError(null);
    setMany(null);
    try {
      // What is still being typed counts too.
      const to = await r.settle();
      const draft: Draft = { account: f.account, ...to, subject: f.subject, text: f.text, in_reply_to: inReplyTo, attachments: files.map((a) => a.what) };
      const sent = await ask({ cmd: "send", args: { draft, dry_run, careful: !asked } }, "sent");
      if (dry_run) return setCheck(`Ready: ${plural(sent.recipients, "recipient")}, ${formatSize(sent.bytes)}${sent.sent_folder ? `; a copy goes to ${sent.sent_folder}` : ""}.`);
      if (sent.dry_run) return setMany(sent.visible);
      changed.current = false;
      start.current = null;
      await onSent(sent.recipients);
      onClose();
    } catch (e) {
      setError(wrong(e));
    }
  };
  /** Something that was done; it stands where the check of the message does. */
  const note = useCallback((text: string) => {
    setError(null);
    setCheck(text);
  }, []);
  const attempt = useCallback(
    async <T,>(p: () => Promise<T>): Promise<T | undefined> => {
      try {
        return await p();
      } catch (e) {
        fail(e);
        return undefined;
      }
    },
    [fail],
  );
  const everyone = (): Recipient[] => (["to", "cc", "bcc"] as const).flatMap((k) => r.blocks[k].filter((b) => !b.problem).map(({ name, address }) => ({ name, address })));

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

  // Writing starts at the first field that is empty; in a reply, above the
  // quoted text.
  const textEl = useCallback((el: HTMLTextAreaElement | null) => {
    if (!el || startAt.current !== "text") return;
    el.focus();
    el.setSelectionRange(0, 0);
    el.scrollTop = 0;
  }, []);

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
          // On Linux the paths come from the shell (onFilesDragged).
          if (!shellTakesFiles) void addContent([...e.dataTransfer.files]);
        }}
        onPaste={(e) => {
          const pasted = [...e.clipboardData.files];
          if (!pasted.length || e.clipboardData.getData("text/plain")) return;
          e.preventDefault();
          void addContent(pasted);
        }}
      >
        {accounts.length === 0 && <p className="error">Add an account with an outgoing (SMTP) server to send mail.</p>}
        <Field label="From" hint={accountNote ? "The account you last wrote to them from" : undefined}>
          <select
            value={f.account}
            onChange={(e) => {
              ownChoice.current = true;
              setAccountNote(false);
              set({ account: e.target.value });
            }}
            aria-label="From"
          >
            {accounts.map((a) => (
              <option key={a.id} value={a.id}>
                {a.name} &lt;{a.email}&gt;
              </option>
            ))}
          </select>
        </Field>
        <RecipientFields
          r={r}
          onError={fail}
          onAdded={(text) => {
            note(text);
            peopleChanged();
          }}
          autoFocus={startAt.current === "to"}
        />
        <div className="row recipients-tools">
          <button type="button" className="link" aria-pressed={book} onClick={() => setBook(!book)}>
            <Icon name="person" size={14} /> Address book
          </button>
          {everyone().length > 1 && (
            <button type="button" className="link" onClick={() => setGrouping(everyone())}>
              Save as a group…
            </button>
          )}
        </div>
        <Field label="Subject">
          <input value={f.subject} onChange={(e) => set({ subject: e.target.value })} aria-label="Subject" autoFocus={startAt.current === "subject"} />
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
        {grouping && (
          <GroupDialog
            label={plural(grouping.length, "recipient")}
            people={[]}
            recipients={grouping}
            attempt={attempt}
            onClose={() => setGrouping(null)}
            onDone={(text) => {
              note(text);
              peopleChanged();
            }}
          />
        )}
      </div>
    );
  const put = (field: FieldName, given: PeopleRecipients | null) => given && r.add(field, given.recipients);
  const side = book && accounts !== null && (
    <aside className="compose-people" aria-label="Address book">
      <PeopleBook
        attempt={attempt}
        notify={note}
        version={bookVersion}
        onUse={(given) => put("to", given)}
        actions={({ given }) => {
          const none = !given?.recipients.length;
          return (
            <>
              {(["to", "cc", "bcc"] as const).map((k) => (
                <button key={k} disabled={none} onClick={() => put(k, given)} title={`Add the selected people to ${{ to: "To", cc: "Cc", bcc: "Bcc" }[k]}`}>
                  {{ to: "To", cc: "Cc", bcc: "Bcc" }[k]}
                </button>
              ))}
              <button disabled={none} onClick={() => given && void attempt(() => copyText(given.text))}>
                Copy
              </button>
            </>
          );
        }}
      />
      <p className="muted" aria-live="polite">
        {everyone().length ? `${plural(everyone().length, "recipient")} in the message` : "Nobody in the message yet"}
      </p>
      <button className="compose-people-done" onClick={() => setBook(false)}>
        Done
      </button>
    </aside>
  );

  const footer = many !== null ? (
    <div className="ask-close" role="alertdialog" aria-label="Many see each other">
      <span className="grow">
        <strong>{many} people will see each other's addresses.</strong> In Bcc nobody sees who else got the message.
      </span>
      <button onClick={() => setMany(null)}>Keep writing</button>
      <AsyncButton onClick={() => deliver(false, true)}>Send as it is</AsyncButton>
      <button autoFocus className="primary" onClick={() => r.move([...r.blocks.to, ...r.blocks.cc].map((b) => b.id), "bcc")}>
        Move all to Bcc
      </button>
    </div>
  ) : asking ? (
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

  return frame({ title: TITLE[request.kind], close, body, side, footer });
}

/** Writing in a window of its own: all there is in that window. */
export function ComposeWindow({ request }: { request: ComposeRequest }) {
  return (
    <ComposeForm
      request={request}
      inWindow
      onClose={() => void closeThisWindow()}
      onSent={announceSent}
      frame={({ title, body, side, footer }) => (
        <main className="compose-window" data-testid="compose" aria-label={title}>
          <div className="compose-both">
            <div className="compose-main">{body}</div>
            {side}
          </div>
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
      frame={({ title, close, body, side, footer }) => (
        <Modal title={title} onClose={close} wide testId="compose" footer={footer}>
          {body}
          {side}
        </Modal>
      )}
    />
  );
}
