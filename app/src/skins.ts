// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// The skins: which there are, putting one on, and mail in their style. What
// they look like is in skins.css.

import { useSyncExternalStore } from "react";

import { ask } from "./api";
import chakraItalic from "./fonts/chakra-petch/italic.woff2";
import chakra from "./fonts/chakra-petch/regular.woff2";
import chakraBoldItalic from "./fonts/chakra-petch/semibold-italic.woff2";
import chakraBold from "./fonts/chakra-petch/semibold.woff2";
import juraBold from "./fonts/jura/bold.woff2";
import jura from "./fonts/jura/semibold.woff2";
import mono from "./fonts/share-tech-mono/regular.ttf";
import type { Settings } from "./generated/Settings";
import type { Skin } from "./generated/Skin";

/** A font a mail in the skin's style is given. */
interface Face {
  family: string;
  url: string;
  weight?: string;
  italic?: boolean;
  size?: string;
  /** Only for mail with such letters. */
  letters?: RegExp;
}

interface Info {
  name: string;
  /** Has scanlines and glow, for those who want them. */
  effects: boolean;
  /** Plain text is in fixed width as it is. */
  fixedWidth: boolean;
  faces: Face[];
}

const GREEK_CYRILLIC = /[\u0370-\u052f\u1f00-\u1fff]/;

export const SKINS: Record<Skin, Info> = {
  standard: { name: "Standard", effects: false, fixedWidth: true, faces: [] },
  amber: {
    name: "Amber",
    effects: true,
    fixedWidth: false,
    faces: [
      { family: "Chakra Petch", url: chakra, weight: "400" },
      { family: "Chakra Petch", url: chakraItalic, weight: "400", italic: true },
      { family: "Chakra Petch", url: chakraBold, weight: "600 900" },
      { family: "Chakra Petch", url: chakraBoldItalic, weight: "600 900", italic: true },
      { family: "Jura", url: jura, weight: "400", size: "108%", letters: GREEK_CYRILLIC },
      { family: "Jura", url: juraBold, weight: "600 900", size: "108%", letters: GREEK_CYRILLIC },
      { family: "Share Tech Mono", url: mono, letters: /<(pre|code|tt|kbd|samp)\b/ },
    ],
  },
};

type Worn = Pick<Settings, "skin" | "screen_effects">;

let worn: Skin = "standard";
/** Counts what changes the look, for what is drawn from its values. */
let looks = 0;
const watchers = new Set<() => void>();
const changed = () => {
  looks++;
  for (const w of watchers) w();
};
window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", changed);

/** Put a skin on this window. */
export function wear({ skin, screen_effects }: Worn) {
  const known = skin in SKINS ? skin : "standard";
  const root = document.documentElement;
  root.dataset.skin = known;
  if (screen_effects && SKINS[known].effects) root.dataset.effects = "";
  else delete root.dataset.effects;
  worn = known;
  changed();
}

/** Put on the skin of the settings, and remember it for the next start. */
export function wearSaved(s: Worn) {
  wear(s);
  try {
    localStorage.setItem("skin", JSON.stringify({ skin: s.skin, screen_effects: s.screen_effects }));
  } catch {
    // Then the next start shows Standard until the settings have loaded.
  }
}

/** For windows without the main window's state: the skin as it is saved. */
export async function wearFromSettings(): Promise<void> {
  wearSaved(await ask({ cmd: "get_settings" }, "settings"));
}

/** The skin this window wears, and a number that is new with every change of the look. */
export function useSkin(): { skin: Skin; info: Info; look: number } {
  const look = useSyncExternalStore(
    (w) => {
      watchers.add(w);
      return () => watchers.delete(w);
    },
    () => looks,
  );
  return { skin: worn, info: SKINS[worn], look };
}

const loaded = new Map<string, Promise<string>>();

/** A font as a data URL: the frame around a mail may not load anything. */
function data(url: string): Promise<string> {
  let p = loaded.get(url);
  if (!p) {
    p = fetch(url)
      .then((r) => (r.ok ? r.blob() : Promise.reject(new Error(`${url}: ${r.status}`))))
      .then(
        (b) =>
          new Promise<string>((done, fail) => {
            const r = new FileReader();
            r.onload = () => done(r.result as string);
            r.onerror = () => fail(r.error);
            r.readAsDataURL(b);
          }),
      );
    p.catch(() => loaded.delete(url));
    loaded.set(url, p);
  }
  return p;
}

/** The style sheet for a mail in the skin's style, from the values it has now. */
export async function mailStyle(html: string): Promise<string> {
  const faces = await Promise.all(
    SKINS[worn].faces
      .filter((f) => !f.letters || f.letters.test(html))
      .map(
        async (f) =>
          `@font-face{font-family:"${f.family}";src:url(${await data(f.url)});font-weight:${f.weight ?? "400"};font-style:${f.italic ? "italic" : "normal"}${f.size ? `;size-adjust:${f.size}` : ""}}`,
      ),
  ).catch(() => []); // Then in the fonts the system has.
  const now = getComputedStyle(document.documentElement);
  const v = (name: string) => now.getPropertyValue(name).trim();
  return `${faces.join("")}
html{font-size:15px;color-scheme:${now.colorScheme}}
body{font:1rem/1.5 ${v("--font")};margin:12px;color:${v("--text")};background:${v("--panel")};overflow-wrap:anywhere}
a{color:${v("--accent")}}
*{border-color:${v("--line")}!important}
img{max-width:100%;height:auto}
table{max-width:100%;font:inherit}
table[border]:not([border="0"]){border:1px solid;border-collapse:collapse}
table[border]:not([border="0"])>*>tr>*{border:1px solid}
blockquote{margin:0 0 0 2px;padding-left:10px;border-left:2px solid}
hr{border:0;border-top:1px solid}
h1{font-size:1.5rem}h2{font-size:1.3rem}h3{font-size:1.15rem}h4,h5,h6{font-size:1rem}
pre,code,tt,kbd,samp{font-family:${v("--font-mono")}}
pre{white-space:pre-wrap}`;
}
