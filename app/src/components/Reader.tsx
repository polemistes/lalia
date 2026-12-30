// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useMemo, useRef, useState } from "react";

import { act } from "../actions";
import { ask, attachmentUrl, inTauri, thumbUrl } from "../api";
import { saveAll, saveAs } from "../files";
import type { HeaderAddress } from "../generated/HeaderAddress";
import type { MessageDetail } from "../generated/MessageDetail";
import type { PlacementSource } from "../generated/PlacementSource";
import type { ReplyKind } from "../generated/ReplyKind";
import { EVERYTHING, useStore, type BulkKind } from "../store";
import { formatSize, idsQuery, longDate, plural, type Layout } from "../util";
import { AsyncButton, Icon, LocationBadge, locationOf } from "./common";
import { MailAddress } from "./PeopleMenu";
import { mailStyle, useSkin } from "../skins";
import { TagMenu } from "./tags";

function addrs(list: HeaderAddress[], message: number) {
  return list.map((a, i) => (
    <span key={i}>
      <MailAddress person={a} messages={[message]} />
      {i < list.length - 1 ? ", " : ""}
    </span>
  ));
}

/** What a mail looks like that says nothing about it itself. */
const AS_SENT = "body{font:14px/1.5 system-ui,sans-serif;margin:12px;color:#222;background:#fff;overflow-wrap:anywhere}img{max-width:100%;height:auto}";

/** The HTML for the sandboxed frame: the cleaned mail plus a strict policy. */
export function frameDoc(html: string, remote: boolean, style = AS_SENT): string {
  const assetOrigin = inTauri ? "lalia: http://lalia.localhost" : window.location.origin;
  const img = `img-src ${assetOrigin} data:${remote ? " https: http:" : ""}`;
  const csp = `default-src 'none'; ${img}; style-src 'unsafe-inline'${remote ? " https: http:" : ""}; font-src data:`;
  const body = html.replace(/lalia-att:(\d+)/g, (_, id: string) => attachmentUrl(Number(id)));
  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${csp}"><base target="_blank"><style>${style}</style></head><body>${body}</body></html>`;
}

const SOURCE_TITLE: Record<PlacementSource, string> = {
  filter: "Put here by a filter",
  reply: "Here because it answers mail in this box",
  hand: "Put here by you",
};

/** One message (workflows 1, 2, 4, 5, 14). */
export function Reader({ layout }: { layout: Layout }) {
  const s = useStore();
  const { current, open } = s;
  const [msg, setMsg] = useState<MessageDetail | null>(null);
  const [allowRemote, setAllowRemote] = useState(false);
  // How this message is shown, where the user has chosen: HTML in the
  // skin's style or as it was sent, and plain text in fixed width.
  const [restyled, setRestyled] = useState<boolean | null>(null);
  const [fixedWidth, setFixedWidth] = useState(false);
  const skin = useSkin();
  const [error, setError] = useState<string | null>(null);
  const [reload, setReload] = useState(0);

  // The message shown. Only opening a message marks it read: showing it
  // again after a change does not, so that "Mark unread" holds.
  const opened = useRef<number | null>(null);

  useEffect(() => {
    setAllowRemote(false);
    setRestyled(null);
    setFixedWidth(false);
  }, [current]);
  useEffect(() => {
    let live = true;
    if (current === null) {
      setMsg(null);
      opened.current = null;
      return;
    }
    ask({ cmd: "read_message", args: { id: current, allow_remote: allowRemote, restyled: restyled ?? undefined } }, "message")
      .then(async (m) => {
        if (!live) return;
        setMsg(m);
        setError(null);
        const opening = opened.current !== m.id;
        opened.current = m.id;
        if (opening && !m.is_read) {
          await ask({ cmd: "set_flags", args: { ids: [m.id], read: true } }, "count");
          if (live) {
            setMsg({ ...m, is_read: true });
            s.markSeen(m.id);
            s.reloadSoon();
          }
        }
      })
      .catch((e) => live && setError(String(e.message ?? e)));
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [current, allowRemote, restyled, reload, s.version, s.settings?.skin, s.settings?.html_mail]);

  // The style for mail in the skin's style. It has the skin's fonts in it,
  // which are loaded the first time.
  const [style, setStyle] = useState<string | null>(null);
  const inSkin = msg?.restyled ? msg.html : null;
  useEffect(() => {
    if (!inSkin) return;
    let live = true;
    void mailStyle(inSkin).then((css) => live && setStyle(css));
    return () => {
      live = false;
    };
  }, [inSkin, skin.look]);
  const doc = useMemo(() => {
    if (!msg?.html) return null;
    const remote = msg.remote_allowed || allowRemote;
    if (!msg.restyled) return frameDoc(msg.html, remote);
    return style === null ? "" : frameDoc(msg.html, remote, style);
  }, [msg, allowRemote, style]);

  if (current === null) return <section className="reader empty-reader">Select a message to read it.</section>;
  if (error) return <section className="reader error">{error}</section>;
  if (!msg) return <section className="reader">Loading…</section>;

  const f = new Set(layout.header);
  const state = locationOf(msg.kept, msg.places.length > 0);
  const self = idsQuery([msg.id]);
  const changed = s.refresh;
  const setFlag = async (args: { read?: boolean; flagged?: boolean }) => {
    await s.attempt(() => ask({ cmd: "set_flags", args: { ids: [msg.id], ...args } }, "count"));
    changed();
  };
  const reply = async (kind: ReplyKind) => {
    await s.compose({ kind, message: msg.id });
  };
  const listed = msg.attachments.filter((a) => !a.in_body);
  const bulk = (action: BulkKind) => open({ kind: "bulk", query: self, action, label: "this message" });
  const trash = async () => {
    const r = await s.attempt(() => ask({ cmd: "bulk", args: { action: { action: msg.trashed ? "restore" : "trash" }, query: self, scope: EVERYTHING, dry_run: false } }, "bulk"));
    if (r?.action_id != null) {
      const id = r.action_id;
      s.notify(msg.trashed ? "Restored from the trash" : "Moved to the trash", {
        undo: async () => {
          await ask({ cmd: "undo_bulk", args: { action_id: id } }, "bulk");
          s.refresh();
        },
      });
    }
    s.setCurrent(null);
    s.refresh();
  };

  return (
    <section className="reader" data-testid="reader" aria-label="Message">
      <div className="reader-actions" role="toolbar" aria-label="Message actions">
        <button onClick={() => void reply("reply")} title="Reply (r)">
          Reply
        </button>
        <button onClick={() => void reply("reply_all")} title="Reply to all (a)">
          Reply all
        </button>
        <button onClick={() => void reply("forward")} title="Forward (f)">
          Forward
        </button>
        <button onClick={() => open({ kind: "filter", messageId: msg.id })} title="Make a filter from this mail (l)">
          Filter from this mail…
        </button>
        <TagMenu ids={[msg.id]} current={msg.tags.map((t) => t.id)} onChanged={changed} />
        <AsyncButton onClick={() => setFlag({ flagged: !msg.is_flagged })} title="Flag (s)">
          {msg.is_flagged ? "Unflag" : "Flag"}
        </AsyncButton>
        <AsyncButton onClick={() => setFlag({ read: !msg.is_read })} title="Mark unread (u)">
          {msg.is_read ? "Mark unread" : "Mark read"}
        </AsyncButton>
        <AsyncButton onClick={trash} title="Move to the trash (Delete)">
          {msg.trashed ? "Restore" : "Trash"}
        </AsyncButton>
        {msg.html ? (
          <div className="look" role="radiogroup" aria-label="Show HTML">
            <button role="radio" aria-checked={msg.restyled} className={msg.restyled ? "active" : ""} onClick={() => setRestyled(true)} title="Without the sender's colours and fonts">
              Skin
            </button>
            <button role="radio" aria-checked={!msg.restyled} className={msg.restyled ? "" : "active"} onClick={() => setRestyled(false)} title="With the sender's own colours and fonts">
              As sent
            </button>
          </div>
        ) : (
          msg.available &&
          !skin.info.fixedWidth && (
            <button aria-pressed={fixedWidth} className={fixedWidth ? "active" : ""} onClick={() => setFixedWidth(!fixedWidth)} title="For tables and drawings made of spaces">
              Fixed width
            </button>
          )
        )}
      </div>

      <header className="reader-head">
        {f.has("subject") && <h1 className="subject">{msg.subject || "(no subject)"}</h1>}
        <dl>
          {f.has("from") && msg.from.length > 0 && (
            <>
              <dt>From</dt>
              <dd>{addrs(msg.from, msg.id)}</dd>
            </>
          )}
          {f.has("to") && msg.to.length > 0 && (
            <>
              <dt>To</dt>
              <dd>{addrs(msg.to, msg.id)}</dd>
            </>
          )}
          {f.has("cc") && msg.cc.length > 0 && (
            <>
              <dt>Cc</dt>
              <dd>{addrs(msg.cc, msg.id)}</dd>
            </>
          )}
          {/* In the user's own mail: who else got it. */}
          {f.has("to") && msg.bcc.length > 0 && (
            <>
              <dt>Bcc</dt>
              <dd>{addrs(msg.bcc, msg.id)}</dd>
            </>
          )}
          {f.has("date") && (
            <>
              <dt>Date</dt>
              <dd>{longDate(msg.date)}</dd>
            </>
          )}
          {f.has("list") && msg.list_id && (
            <>
              <dt>List</dt>
              <dd>{msg.list_id}</dd>
            </>
          )}
          {f.has("message_id") && msg.message_id && (
            <>
              <dt>Message-ID</dt>
              <dd className="mono">{msg.message_id}</dd>
            </>
          )}
          {f.has("location") && (
            <>
              <dt>Where</dt>
              <dd className="where" data-testid="where">
                <LocationBadge state={state} text />
                {msg.places.map((p, i) => (
                  <span key={i} className="place">
                    {p.account_name} / {p.folder}
                  </span>
                ))}
                <span className="move-actions">
                  {msg.places.length > 0 && (
                    <button className="link" onClick={() => bulk("move_to_device")} title="Keep a copy here and remove it from the server">
                      Keep on this device only
                    </button>
                  )}
                  {msg.kept && s.accounts.length > 0 && (
                    <button className="link" onClick={() => bulk("move_to_server")}>
                      Put on the server…
                    </button>
                  )}
                  {msg.places.length > 0 && (
                    <button className="link" onClick={() => bulk("move_on_server")}>
                      Move to folder…
                    </button>
                  )}
                  {msg.places.length > 0 && msg.kept && (
                    <button className="link" onClick={() => bulk("delete_from_server")}>
                      Delete from server
                    </button>
                  )}
                </span>
              </dd>
            </>
          )}
          {f.has("box") && (
            <>
              <dt>Box</dt>
              <dd className="marks" data-testid="message-box">
                {msg.box && (
                  <span className="chip plain" title={SOURCE_TITLE[msg.box.source]}>
                    <span className="swatch" style={{ background: s.boxes.find((b) => b.id === msg.box?.box_id)?.color ?? "var(--muted)" }} /> {msg.box.name}
                  </span>
                )}
                <select
                  aria-label="Move to box"
                  value=""
                  onChange={(e) => {
                    const b = s.boxes.find((x) => x.id === e.target.value);
                    if (b) void act(s, [msg.id], { action: "move_to_box", box: b.id }, () => `Moved to ${b.name}`);
                  }}
                >
                  <option value="">Move to box…</option>
                  {s.boxes
                    .filter((b) => b.id !== msg.box?.box_id)
                    .map((b) => (
                      <option key={b.id} value={b.id}>
                        {b.name}
                      </option>
                    ))}
                </select>
                {msg.box && (
                  <button className="link" onClick={() => void act(s, [msg.id], { action: "to_inbox" }, () => "Back in the Inbox")}>
                    Back to Inbox
                  </button>
                )}
              </dd>
            </>
          )}
          {f.has("tags") && msg.tags.length > 0 && (
            <>
              <dt>Tags</dt>
              <dd className="marks" data-testid="message-tags">
                {msg.tags.map((t) => (
                  <span key={t.id} className="chip" style={{ "--c": t.color ?? "var(--muted)" } as React.CSSProperties}>
                    <span className="tag-mark" style={{ background: t.color ?? "var(--muted)" }} /> {t.name}
                    <button
                      aria-label={`Remove tag ${t.name}`}
                      onClick={async () => {
                        await s.attempt(() => ask({ cmd: "untag_messages", args: { tag: t.id, message_ids: [msg.id] } }, "count"));
                        changed();
                      }}
                    >
                      ×
                    </button>
                  </span>
                ))}
              </dd>
            </>
          )}
        </dl>
        {f.has("all_headers") && msg.headers.length > 0 && (
          <details className="all-headers">
            <summary>All header fields ({msg.headers.length})</summary>
            <table>
              <tbody>
                {msg.headers.map(([k, v], i) => (
                  <tr key={i}>
                    <th>{k}</th>
                    <td>{v}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </details>
        )}
      </header>

      {msg.remote_blocked > 0 && !allowRemote && !msg.remote_allowed && (
        <div className="banner" data-testid="remote-banner">
          {msg.remote_blocked} remote picture{msg.remote_blocked === 1 ? "" : "s"} blocked to protect your privacy.
          <button className="link" onClick={() => setAllowRemote(true)}>
            Load them
          </button>
          {msg.from[0] && (
            <AsyncButton
              className="link"
              onClick={async () => {
                if (!s.settings) return;
                await s.attempt(() =>
                  ask({ cmd: "save_settings", args: { ...s.settings!, remote_content_senders: [...s.settings!.remote_content_senders, msg.from[0].address] } }, "done"),
                );
                await s.reloadMeta();
                setReload((r) => r + 1);
              }}
            >
              Always for {msg.from[0].address}
            </AsyncButton>
          )}
        </div>
      )}

      <div className="reader-body">
        {!msg.available ? (
          <p className="muted">The body of this message has not been downloaded yet. Check mail to get it.</p>
        ) : doc !== null ? (
          <iframe title="Message body" className={`mail-frame ${msg.restyled ? "restyled" : ""}`} sandbox="allow-popups allow-popups-to-escape-sandbox" srcDoc={doc} />
        ) : (
          <pre className={`mail-text ${fixedWidth ? "fixed" : ""}`}>{msg.text}</pre>
        )}
      </div>

      {listed.length > 0 && (
        <footer className="reader-attachments" aria-label="Attachments">
          <div className="att-head">
            <span>
              {plural(listed.length, "attachment")}, {formatSize(listed.reduce((n, a) => n + a.size, 0))}
            </span>
            {listed.length > 1 ? (
              <AsyncButton onClick={() => saveAll(s, listed.map((a) => a.id))} title="Save every file in a folder, under its own name">
                Save all…
              </AsyncButton>
            ) : (
              <AsyncButton onClick={() => saveAs(s, listed[0].id)}>Save as…</AsyncButton>
            )}
          </div>
          <div className="att-list">
            {listed.map((a, i) => (
              <div key={a.id} className="att">
                <button className="att-open" onClick={() => open({ kind: "viewer", items: listed.map((x) => ({ ...x, message_id: msg.id })), index: i })} title={a.copies > 1 ? `The same file is in ${a.copies} messages` : `View ${a.filename || "the file"}`}>
                  {a.thumbnail ? <img src={thumbUrl(a.thumbnail)} alt="" /> : <Icon name="clip" size={20} />}
                  <span className="att-text">
                    <span className="name">{a.filename || "(no name)"}</span>
                    <span className="meta">
                      {formatSize(a.size)}
                      {a.copies > 1 && ` ×${a.copies}`}
                    </span>
                  </span>
                </button>
                {listed.length > 1 && (
                  <AsyncButton className="att-save" onClick={() => saveAs(s, a.id)} title="Save as…" label={`Save ${a.filename || "the file"} as…`}>
                    <Icon name="save" />
                  </AsyncButton>
                )}
              </div>
            ))}
          </div>
        </footer>
      )}
    </section>
  );
}
