// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// The built files go to dist/, which Tauri embeds and the dev bridge serves.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  base: "./",
  build: {
    outDir: "dist",
    target: "es2022",
    chunkSizeWarningLimit: 2000,
  },
  server: {
    port: 5173,
    strictPort: true,
    host: "127.0.0.1",
  },
});
