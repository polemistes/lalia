// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

// The skin, before anything is painted: what was worn last. The settings
// follow when they have loaded (src/skins.ts). A file of its own because the
// content security policy allows no scripts in the page.
try {
  const last = JSON.parse(localStorage.getItem("skin") ?? "{}");
  if (typeof last.skin === "string") document.documentElement.dataset.skin = last.skin;
  if (last.screen_effects === true) document.documentElement.dataset.effects = "";
} catch {
  // Nothing worn before: Standard.
}
