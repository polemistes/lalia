// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { existsSync } from "node:fs";

import { defineConfig } from "@playwright/test";

// Use the system Chromium when there is one (no browser download), or the
// one named in PW_CHROMIUM; otherwise Playwright's own.
const chromium = process.env.PW_CHROMIUM ?? ["/usr/bin/chromium", "/usr/bin/chromium-browser"].find((p) => existsSync(p));

export default defineConfig({
  testDir: "tests",
  globalSetup: "./tests/global-setup.ts",
  timeout: 60_000,
  expect: { timeout: 10_000 },
  fullyParallel: true,
  workers: process.env.CI ? 2 : 4,
  reporter: process.env.CI ? [["list"], ["html", { open: "never" }]] : "list",
  use: {
    viewport: { width: 1400, height: 900 },
    launchOptions: chromium ? { executablePath: chromium } : {},
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
  },
});
