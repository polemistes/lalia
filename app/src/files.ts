// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// Asking for files and folders, and saving attachments. The dialogs are the
// system's own, opened by the app's shell. In a browser (the dev bridge)
// there are none: a path is typed in instead.

import { ask, inTauri } from "./api";
import type { useStore } from "./store";
import { plural } from "./util";
import { isMobile } from "./windows";

type Store = ReturnType<typeof useStore>;

/** The system has a file dialog that gives paths. */
export const hasFileDialog = inTauri && !isMobile;

type What = "files" | "file" | "folder" | "save";

/** What the folder used last is remembered for. */
type Purpose = "save" | "attach" | "other";
const key = (p: Purpose) => `lalia.folder.${p}`;

const folderOf = (path: string) => path.replace(/[/\\][^/\\]*$/, "") || path;

/** Ask for files or a folder. Null when the user cancelled. */
export async function pick(what: What, title: string, purpose: Purpose, name?: string): Promise<string[] | null> {
  const folder = localStorage.getItem(key(purpose));
  let got: string[] | null;
  if (hasFileDialog) {
    const { invoke } = await import("@tauri-apps/api/core");
    got = await invoke<string[] | null>("pick", { what, title, folder, name });
  } else {
    const typed = window.prompt(title, [folder, name].filter(Boolean).join("/"));
    got = typed ? [typed] : null;
  }
  if (got?.length) localStorage.setItem(key(purpose), what === "folder" ? got[0] : folderOf(got[0]));
  return got?.length ? got : null;
}

/** Android's own dialog, where the user makes the file. */
async function saveOnAndroid(id: number): Promise<boolean> {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<boolean>("save_attachment_as", { id });
}

/** Save one attachment: the dialog has its name filled in. */
export async function saveAs(s: Store, id: number): Promise<void> {
  await s.attempt(async () => {
    const { name } = await ask({ cmd: "attachment_file_name", args: { id } }, "file_name");
    if (inTauri && isMobile) {
      if (await saveOnAndroid(id)) s.notify(`Saved ${name}`);
      return;
    }
    const to = await pick("save", `Save ${name}`, "save", name);
    if (!to) return;
    // The dialog has asked before it gives the name of a file that exists.
    const r = await ask({ cmd: "save_attachment", args: { id, path: to[0], replace: hasFileDialog } }, "saved_attachment");
    s.notify(`Saved ${r.path}`);
  });
}

/** Save all of these into one folder, each under its own name. */
export async function saveAll(s: Store, ids: number[]): Promise<void> {
  await s.attempt(async () => {
    if (inTauri && isMobile) {
      // Android has no way to ask for a folder here: one after the other.
      let n = 0;
      for (const id of ids) {
        if (!(await saveOnAndroid(id))) break;
        n++;
      }
      if (n) s.notify(`Saved ${plural(n, "attachment")}`);
      return;
    }
    const folder = await pick("folder", `Save ${plural(ids.length, "attachment")} in this folder`, "save");
    if (!folder) return;
    const r = await ask({ cmd: "save_attachments", args: { ids, folder: folder[0] } }, "saved_attachments");
    if (r.saved.length) s.notify(`Saved ${plural(r.saved.length, "attachment")} in ${r.folder}`);
    if (r.failed.length) s.notify(`Could not save ${plural(r.failed.length, "attachment")}: ${r.failed[0].error}`, { error: true });
  });
}
