// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useState } from "react";

import { ask } from "../api";
import type { ImportKind } from "../generated/ImportKind";
import type { ImportReport } from "../generated/ImportReport";
import { useStore } from "../store";
import { formatSize, plural } from "../util";
import { AsyncButton, Field, Modal, PathField } from "./common";

const KINDS: [ImportKind | "", string][] = [
  ["", "Find out from the path"],
  ["mbox", "One mbox file"],
  ["mbox_tree", "Thunderbird folder tree (mbox with .sbd folders)"],
  ["maildir", "Maildir (Evolution, Dovecot, …)"],
];

function Report({ r }: { r: ImportReport }) {
  const errors = Object.entries(r.errors);
  return (
    <div className="outcome" data-testid="import-report">
      <p>
        <strong>{r.dry_run ? "Check" : "Imported"}:</strong> {plural(r.messages, "message")} in {plural(r.folders, "folder")} ({formatSize(r.bytes)}).
      </p>
      <ul>
        {r.dry_run ? null : <li>{plural(r.imported, "new message")}</li>}
        {r.already_present > 0 && <li>{plural(r.already_present, "message")} already here</li>}
        {r.skipped_trashed + r.skipped_expunged > 0 && <li>{plural(r.skipped_trashed + r.skipped_expunged, "deleted message")} left out</li>}
        {r.skipped_partial > 0 && <li>{plural(r.skipped_partial, "partly downloaded message")} left out</li>}
        {errors.map(([k, n]) => (
          <li key={k} className="error">
            {plural(n, "error")}: {k}
          </li>
        ))}
      </ul>
    </div>
  );
}

/** Import from mbox, Thunderbird or Maildir: check first, then import (workflow 6). */
export function ImportWizard() {
  const s = useStore();
  const [path, setPath] = useState("");
  const [kind, setKind] = useState<ImportKind | "">("");
  const [check, setCheck] = useState<ImportReport | null>(null);
  const [done, setDone] = useState<ImportReport | null>(null);
  const reset = () => {
    setCheck(null);
    setDone(null);
  };

  const run = async (dry_run: boolean) => {
    const r = await s.attempt(() => ask({ cmd: "import", args: { path, kind: kind || undefined, dry_run } }, "import"));
    if (!r) return;
    if (dry_run) setCheck(r);
    else {
      setDone(r);
      s.refresh();
    }
  };

  return (
    <Modal
      title="Import mail"
      onClose={s.close}
      testId="import-wizard"
      footer={
        <>
          <span className="grow" />
          <button onClick={s.close}>{done ? "Close" : "Cancel"}</button>
          {!done && (
            <AsyncButton disabled={!path} onClick={() => run(true)}>
              1. Check
            </AsyncButton>
          )}
          {!done && (
            <AsyncButton className="primary" disabled={!check} onClick={() => run(false)}>
              2. Import
            </AsyncButton>
          )}
        </>
      }
    >
      <p className="muted">The files are only read; Lalia never changes them. Mail that is already here is not added again.</p>
      <PathField
        label="Mail to import"
        value={path}
        onChange={(v) => {
          setPath(v);
          reset();
        }}
        mode="open-dir"
        placeholder="~/.thunderbird/…/Mail/Local Folders, or an mbox file"
      />
      <Field label="Kind">
        <select
          value={kind}
          onChange={(e) => {
            setKind(e.target.value as ImportKind | "");
            reset();
          }}
          aria-label="Import kind"
        >
          {KINDS.map(([k, label]) => (
            <option key={k} value={k}>
              {label}
            </option>
          ))}
        </select>
      </Field>
      {check && !done && <Report r={check} />}
      {done && <Report r={done} />}
    </Modal>
  );
}
