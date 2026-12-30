#!/usr/bin/env node
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge
//
// Check the skins (app/src/skins.css):
//   - styles.css has no colours of its own: they all come from the skin;
//   - every value styles.css uses is in Standard, and every skin has them all;
//   - text can be read on what is behind it, in every skin (contrast as in
//     WCAG 2: 4.5 to 1 for text, 3 to 1 for signs), but for what is listed
//     under KNOWN.
//
//   node scripts/check-skins.mjs [-v]

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const verbose = process.argv.includes("-v");
const read = (name) => readFileSync(fileURLToPath(new URL(`../app/src/${name}`, import.meta.url)), "utf8").replace(/\/\*[\s\S]*?\*\//g, (c) => c.replace(/[^\n]/g, " "));
const problems = [];

const styles = read("styles.css");
styles.split("\n").forEach((line, i) => {
  if (/#[0-9a-f]{3,8}\b|\b(rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\(|:[^;]*\b(white|black|red|green|blue|orange|yellow|gr[ae]y)\b/i.test(line)) problems.push(`styles.css:${i + 1}: a colour outside the skins: ${line.trim()}`);
});

/** The sets of values: name -> { variable: value }. */
const sets = {};
const css = read("skins.css");
for (const [, before, selector, body] of css.matchAll(/((?:@media[^{]*\{\s*)?)([^{}@]+)\{([^{}]*)\}/g)) {
  const skin = /data-skin="?([\w-]+)/.exec(selector)?.[1];
  const name = skin ?? (before.includes("dark") ? "standard, dark" : "standard");
  sets[name] ??= {};
  for (const [, k, v] of body.matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) sets[name][k] = v.trim();
}
const standard = sets.standard;
sets["standard, dark"] = { ...standard, ...sets["standard, dark"] };

/** Set by the page itself, not by a skin. */
const OWN = new Set(["--c", "--shift", "--sidebar-w", "--list-size"]);
for (const [, v] of styles.matchAll(/var\((--[\w-]+)/g)) if (!OWN.has(v) && !(v in standard)) problems.push(`styles.css uses ${v}, which Standard does not have`);
for (const [name, set] of Object.entries(sets)) for (const v of Object.keys(standard)) if (!(v in set)) problems.push(`${name} has no ${v}`);

function colour(set, name) {
  let v = set[name];
  for (let i = 0; i < 5 && v?.startsWith("var("); i++) v = set[v.slice(4, -1)];
  const m = /^#([0-9a-f]{6})$/i.exec(v ?? "");
  return m ? [0, 2, 4].map((i) => parseInt(m[1].slice(i, i + 2), 16) / 255) : null;
}
const light = (c) => {
  const [r, g, b] = c.map((x) => (x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const contrast = (a, b) => {
  const [x, y] = [light(a), light(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
};

/** What is written on what, and the least contrast. */
const PAIRS = [
  ["--text", ["--bg", "--panel", "--accent-soft", "--select", "--unread"], 4.5],
  ["--muted", ["--bg", "--panel", "--accent-soft", "--select", "--unread"], 4.5],
  ["--accent", ["--bg", "--panel"], 4.5],
  ["--danger", ["--bg", "--panel"], 4.5],
  ["--file", ["--bg"], 4.5],
  ["--on-accent", ["--accent"], 4.5],
  ["--on-danger", ["--danger"], 4.5],
  ["--on-warn", ["--warn"], 4.5],
  ["--on-notice", ["--notice"], 4.5],
  ["--head-text", ["--head-bg"], 4.5],
  ["--head-link", ["--head-bg"], 4.5],
  ["--dot", ["--panel", "--unread", "--select"], 3],
  ["--flag", ["--panel", "--unread", "--select"], 3],
  ["--server", ["--bg", "--panel"], 3],
  ["--device", ["--bg", "--panel"], 3],
];
/**
 * Where Standard, which is older than this check, falls short: kept as it
 * is, but not to get worse. No other skin has exceptions.
 */
const KNOWN = {
  "standard: --muted on --accent-soft": 4.09,
  "standard: --muted on --select": 3.8,
  "standard: --muted on --unread": 3.98,
  "standard: --flag on --panel": 2.93,
  "standard: --flag on --unread": 2.41,
  "standard: --flag on --select": 2.3,
  "standard, dark: --muted on --select": 4.46,
  "standard, dark: --file on --bg": 3.01,
  "standard, dark: --on-accent on --accent": 2.61,
  "standard, dark: --on-danger on --danger": 2.89,
};
for (const [name, set] of Object.entries(sets))
  for (const [on, behind, usual] of PAIRS)
    for (const under of behind) {
      // Titles without a colour behind them are on the window's.
      const b = colour(set, set[under] === "transparent" ? "--bg" : under);
      const a = colour(set, on);
      if (!a || !b) {
        problems.push(`${name}: ${a ? under : on} is not a colour that can be checked`);
        continue;
      }
      const c = Number(contrast(a, b).toFixed(2));
      const least = KNOWN[`${name}: ${on} on ${under}`] ?? usual;
      if (verbose) console.log(`${name}: ${on} on ${under}: ${c}`);
      if (c < least) problems.push(`${name}: ${on} on ${under} has a contrast of ${c}, less than ${least}`);
    }

for (const p of problems) console.error(p);
if (problems.length) process.exit(1);
console.log(`skins ok: ${Object.keys(sets).join("; ")}`);
