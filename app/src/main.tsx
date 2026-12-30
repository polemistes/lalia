// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App } from "./App";
import { ComposeWindow } from "./components/Compose";
import { wearFromSettings } from "./skins";
import { StoreProvider } from "./store";
import "./skins.css";
import "./styles.css";
import { composeRequest, onSkin, refuseStrayFiles } from "./windows";

refuseStrayFiles();
const writing = composeRequest();
if (writing) {
  // The main window's state does the same there.
  const wear = () => void wearFromSettings().catch(() => undefined);
  wear();
  onSkin(wear);
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    {writing ? (
      <ComposeWindow request={writing} />
    ) : (
      <StoreProvider>
        <App />
      </StoreProvider>
    )}
  </StrictMode>,
);
