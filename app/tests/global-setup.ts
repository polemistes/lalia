// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { existsSync } from "node:fs";
import { join } from "node:path";

import { baseData, lalia, root } from "./fixtures";

// Build the base data once, before the workers start.
export default function globalSetup() {
  if (!existsSync(lalia)) throw new Error(`build the CLI first: cargo build --release -p lalia-cli (${lalia})`);
  if (!existsSync(join(root, "app/dist/index.html"))) throw new Error("build the UI first: pnpm build");
  baseData(400);
  baseData(400, true);
}
