// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useState } from "react";

import { ask } from "../api";
import type { Account } from "../generated/Account";
import type { DeviceSyncStatus } from "../generated/DeviceSyncStatus";
import type { Security } from "../generated/Security";
import { useStore } from "../store";
import { plural } from "../util";
import { AsyncButton, Field, Modal } from "./common";

interface Form {
  id?: string;
  name: string;
  email: string;
  username: string;
  password: string;
  imapHost: string;
  imapPort: string;
  imapSec: Security;
  smtpHost: string;
  smtpPort: string;
  smtpSec: Security;
  pin: string;
  /** Check for new mail without being asked, every `interval` minutes. */
  auto: boolean;
  interval: string;
  /** Show a notification when new mail arrives. */
  notify: boolean;
}

const blank: Form = {
  name: "",
  email: "",
  username: "",
  password: "",
  imapHost: "",
  imapPort: "993",
  imapSec: "tls",
  smtpHost: "",
  smtpPort: "465",
  smtpSec: "tls",
  pin: "",
  auto: true,
  interval: "10",
  notify: true,
};

function fromAccount(a: Account): Form {
  return {
    id: a.id,
    name: a.name,
    email: a.email,
    username: a.username,
    password: "",
    imapHost: a.imap?.host ?? "",
    imapPort: String(a.imap?.port ?? 993),
    imapSec: a.imap?.security ?? "tls",
    smtpHost: a.smtp?.host ?? "",
    smtpPort: String(a.smtp?.port ?? 465),
    smtpSec: a.smtp?.security ?? "tls",
    pin: a.tls_pin ?? "",
    auto: a.check_automatically,
    interval: String(a.check_interval_minutes),
    notify: a.notify_new_mail,
  };
}

const PORTS: Record<"imap" | "smtp", Record<Security, string>> = {
  imap: { tls: "993", starttls: "143", none: "143" },
  smtp: { tls: "465", starttls: "587", none: "25" },
};

/** Sync of boxes, filters, tags, views and contacts between devices, through one account's server. */
function DeviceSync({ account }: { account: Account }) {
  const s = useStore();
  const [st, setSt] = useState<DeviceSyncStatus | null>(null);
  useEffect(() => {
    void s.attempt(() => ask({ cmd: "device_sync_status" }, "device_sync_status")).then((v) => v && setSt(v));
  }, [account.id]);
  if (!st || !account.imap) return null;
  const here = st.account === account.id;
  const other = st.account && !here ? s.accounts.find((a) => a.id === st.account) : undefined;
  const set = async (on: boolean) => {
    // The box follows the click at once; the core's answer replaces it.
    setSt({ ...st, account: on ? account.id : null });
    const v = await s.attempt(() => ask({ cmd: "set_device_sync", args: { account: on ? account.id : undefined } }, "device_sync_status"));
    if (!v) {
      const back = await s.attempt(() => ask({ cmd: "device_sync_status" }, "device_sync_status"));
      if (back) setSt(back);
      return;
    }
    setSt(v);
    if (on) {
      const r = await s.attempt(() => ask({ cmd: "device_sync" }, "device_sync"));
      const now = await s.attempt(() => ask({ cmd: "device_sync_status" }, "device_sync_status"));
      if (now) setSt(now);
      if (r) s.refresh();
    }
  };
  return (
    <fieldset data-testid="device-sync">
      <legend>Sync between devices</legend>
      <label className="check">
        <input type="checkbox" checked={here} onChange={(e) => void set(e.target.checked)} aria-label="Sync between devices through this account" />
        Keep boxes, filters, tags, views and contacts the same on all my devices, through this account
      </label>
      <p className="muted">
        {here
          ? st.last_error
            ? `The last sync failed: ${st.last_error}`
            : st.last_sync
              ? `Last synced ${new Date(st.last_sync * 1000).toLocaleString()}. It runs every time this account's mail is checked.`
              : "Not synced yet. It runs every time this account's mail is checked."
          : other
            ? `On through ${other.name}. Turning it on here moves it to this account.`
            : "Lalia keeps them in a folder named Lalia-Settings on the server. Mail and passwords are not part of it."}
      </p>
    </fieldset>
  );
}

/** Mail accounts: add, change, test, remove. Passwords go to the system keyring. */
export function AccountsDialog() {
  const s = useStore();
  const [form, setForm] = useState<Form | null>(s.accounts.length ? null : { ...blank });
  const [status, setStatus] = useState<string | null>(null);
  const set = (patch: Partial<Form>) => setForm((f) => (f ? { ...f, ...patch } : f));
  const saved = form?.id ? s.accounts.find((a) => a.id === form.id) : undefined;

  const save = async (): Promise<Account | undefined> => {
    if (!form) return;
    const a = await s.attempt(() =>
      ask(
        {
          cmd: "save_account",
          args: {
            id: form.id,
            name: form.name || form.email,
            email: form.email,
            username: form.username || form.email,
            auth_method: "password",
            imap: form.imapHost ? { host: form.imapHost, port: Number(form.imapPort), security: form.imapSec } : undefined,
            smtp: form.smtpHost ? { host: form.smtpHost, port: Number(form.smtpPort), security: form.smtpSec } : undefined,
            tls_pin: form.pin || undefined,
            password: form.password ? form.password : undefined,
            check_automatically: form.auto,
            check_interval_minutes: Number(form.interval),
            notify_new_mail: form.notify,
          },
        },
        "account",
      ),
    );
    if (a) {
      setForm(fromAccount(a));
      await s.reloadMeta();
    }
    return a;
  };

  const server = (kind: "imap" | "smtp") => {
    if (!form) return null;
    const host = kind === "imap" ? form.imapHost : form.smtpHost;
    const port = kind === "imap" ? form.imapPort : form.smtpPort;
    const sec = kind === "imap" ? form.imapSec : form.smtpSec;
    const label = kind === "imap" ? "Incoming (IMAP)" : "Outgoing (SMTP)";
    return (
      <fieldset>
        <legend>{label}</legend>
        <div className="cols">
          <Field label="Server">
            <input value={host} onChange={(e) => set(kind === "imap" ? { imapHost: e.target.value } : { smtpHost: e.target.value })} aria-label={`${kind} server`} spellCheck={false} />
          </Field>
          <Field label="Security">
            <select
              value={sec}
              aria-label={`${kind} security`}
              onChange={(e) => {
                const v = e.target.value as Security;
                set(kind === "imap" ? { imapSec: v, imapPort: PORTS.imap[v] } : { smtpSec: v, smtpPort: PORTS.smtp[v] });
              }}
            >
              <option value="tls">TLS</option>
              <option value="starttls">STARTTLS</option>
              <option value="none">None (this machine only)</option>
            </select>
          </Field>
          <Field label="Port">
            <input value={port} inputMode="numeric" onChange={(e) => set(kind === "imap" ? { imapPort: e.target.value } : { smtpPort: e.target.value })} aria-label={`${kind} port`} />
          </Field>
        </div>
      </fieldset>
    );
  };

  return (
    <Modal title="Accounts" onClose={s.close} wide testId="accounts-dialog">
      <div className="split">
        <ul className="pick-list">
          {s.accounts.map((a) => (
            <li key={a.id}>
              <button className={form?.id === a.id ? "active" : ""} onClick={() => (setForm(fromAccount(a)), setStatus(null))}>
                {a.name}
                <small>{a.email}</small>
              </button>
            </li>
          ))}
          <li>
            <button className={form && !form.id ? "active" : ""} onClick={() => (setForm({ ...blank }), setStatus(null))}>
              + Add an account
            </button>
          </li>
        </ul>
        {form ? (
          <div className="grow">
            <p className="muted">Gmail and Microsoft accounts need a sign-in method that comes in a later version. Other providers work with a password or app password.</p>
            <div className="cols">
              <Field label="Email address">
                <input value={form.email} onChange={(e) => set({ email: e.target.value })} aria-label="Email address" spellCheck={false} />
              </Field>
              <Field label="Name shown">
                <input value={form.name} onChange={(e) => set({ name: e.target.value })} aria-label="Account name" placeholder={form.email} />
              </Field>
            </div>
            <div className="cols">
              <Field label="User name">
                <input value={form.username} onChange={(e) => set({ username: e.target.value })} aria-label="User name" placeholder={form.email} spellCheck={false} />
              </Field>
              <Field label="Password" hint={form.id && s.accounts.find((a) => a.id === form.id)?.has_password ? "Stored in the system keyring. Leave empty to keep it." : "Stored in the system keyring, never in Lalia's files."}>
                <input type="password" value={form.password} onChange={(e) => set({ password: e.target.value })} aria-label="Password" autoComplete="new-password" />
              </Field>
            </div>
            {server("imap")}
            {server("smtp")}
            <Field label="Trusted certificate (SHA-256), for a server with a self-signed certificate" hint="Leave empty for normal servers.">
              <input value={form.pin} onChange={(e) => set({ pin: e.target.value })} aria-label="Certificate fingerprint" spellCheck={false} />
            </Field>
            <fieldset data-testid="checking-mail">
              <legend>Checking mail</legend>
              <div className="row wrap">
                <label className="check">
                  <input type="checkbox" checked={form.auto} onChange={(e) => set({ auto: e.target.checked })} />
                  Check for new mail automatically, every
                </label>
                <input
                  type="number"
                  className="minutes"
                  min={1}
                  max={1440}
                  value={form.interval}
                  disabled={!form.auto}
                  onChange={(e) => set({ interval: e.target.value })}
                  aria-label="Minutes between checks"
                />
                <span>minutes</span>
              </div>
              <label className="check">
                <input type="checkbox" checked={form.notify} onChange={(e) => set({ notify: e.target.checked })} />
                Show a notification when new mail arrives
              </label>
              <p className="hint">
                Mail is checked while Lalia is open, and when it starts. A box can turn the notification off for the mail that goes into it.
                {saved?.last_check ? ` Last checked ${new Date(saved.last_check * 1000).toLocaleString()}.` : ""}
              </p>
            </fieldset>
            {form.id && s.accounts.find((a) => a.id === form.id) && <DeviceSync account={s.accounts.find((a) => a.id === form.id)!} />}
            {!!saved?.folders_without_tags.length && (
              <p className="outcome" data-testid="folders-without-tags">
                The server does not let tags be written in {saved.folders_without_tags.join(", ")}. The tags of the mail there stay on this device.
              </p>
            )}
            {status && (
              <p className="outcome" data-testid="account-status">
                {status}
              </p>
            )}
            <div className="row">
              {form.id && (
                <AsyncButton
                  className="danger"
                  onClick={async () => {
                    const dry = await s.attempt(() => ask({ cmd: "delete_account", args: { id: form.id!, dry_run: true } }, "account_removal"));
                    if (!dry) return;
                    const ok = window.confirm(
                      `Remove this account from Lalia? The server is not touched.\n\n${plural(dry.to_trash, "message")} known only from its server go to the trash; ${plural(dry.kept, "message")} kept on this device stay.`,
                    );
                    if (!ok) return;
                    await s.attempt(() => ask({ cmd: "delete_account", args: { id: form.id!, dry_run: false } }, "account_removal"));
                    setForm(null);
                    s.refresh();
                  }}
                >
                  Remove account
                </AsyncButton>
              )}
              <span className="grow" />
              <AsyncButton
                disabled={!form.email}
                onClick={async () => {
                  const a = await save();
                  if (!a) return;
                  setStatus("Connecting…");
                  try {
                    const r = await ask({ cmd: "test_account", args: { id: a.id } }, "count");
                    setStatus(`Connected: ${plural(r.count, "folder")} on the server.`);
                  } catch (e) {
                    setStatus(`Could not connect: ${e instanceof Error ? e.message : String(e)}`);
                  }
                }}
              >
                Save and test
              </AsyncButton>
              <AsyncButton
                className="primary"
                disabled={!form.email}
                onClick={async () => {
                  if (await save()) setStatus("Saved.");
                }}
              >
                Save
              </AsyncButton>
            </div>
          </div>
        ) : (
          <p className="muted grow">Choose an account, or add one.</p>
        )}
      </div>
    </Modal>
  );
}
