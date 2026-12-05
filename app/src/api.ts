// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// The UI's only way into the core: one dispatch call. In the app it goes
// over Tauri IPC; in a browser it goes to the dev bridge (`lalia dev
// bridge`), which put its token into the page.

import type { ApiError } from "./generated/ApiError";
import type { Command } from "./generated/Command";
import type { Reply } from "./generated/Reply";
import type { Response } from "./generated/Response";

export const inTauri = "__TAURI_INTERNALS__" in window;

function bridgeToken(): string {
  return document.querySelector<HTMLMetaElement>('meta[name="lalia-bridge-token"]')?.content ?? "";
}

export class CoreError extends Error {
  kind: ApiError["kind"];
  constructor(e: ApiError) {
    super(e.message);
    this.kind = e.kind;
  }
}

async function transport(json: string): Promise<string> {
  if (inTauri) {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<string>("dispatch", { json });
  }
  const r = await fetch("api", {
    method: "POST",
    headers: { "content-type": "application/json", "x-lalia-token": bridgeToken() },
    body: json,
  });
  if (!r.ok) throw new CoreError({ kind: "internal", message: `bridge: ${r.status} ${await r.text()}` });
  return r.text();
}

/** Send a command; returns the response or throws a CoreError. */
export async function call(cmd: Command): Promise<Response> {
  const reply = JSON.parse(await transport(JSON.stringify(cmd))) as Reply;
  if ("err" in reply) throw new CoreError(reply.err);
  return reply.ok;
}

/** The data of a response; `true` for responses that carry none (such as `done`). */
type Data<T extends Response["type"]> = Extract<Response, { type: T }> extends { data: infer D } ? D : true;

/** Send a command and check the kind of response. */
export async function ask<T extends Response["type"]>(cmd: Command, type: T): Promise<Data<T>> {
  const r = await call(cmd);
  if (r.type !== type) throw new CoreError({ kind: "internal", message: `expected ${type}, got ${r.type}` });
  return ("data" in r ? r.data : true) as Data<T>;
}

/** A URL for an attachment's content or a thumbnail. */
export function assetUrl(path: string): string {
  if (inTauri) {
    // The custom protocol registered by the shell.
    const win = navigator.userAgent.includes("Windows") || navigator.userAgent.includes("Android");
    return win ? `http://lalia.localhost/${path}` : `lalia://localhost/${path}`;
  }
  return new URL(`asset/${path}?t=${bridgeToken()}`, document.baseURI).toString();
}

export const attachmentUrl = (id: number) => assetUrl(`attachment/${id}`);
export const thumbUrl = (name: string) => assetUrl(`thumb/${name}`);
