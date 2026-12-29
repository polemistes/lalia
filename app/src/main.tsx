// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App } from "./App";
import { ComposeWindow } from "./components/Compose";
import { StoreProvider } from "./store";
import "./styles.css";
import { composeRequest } from "./windows";

const writing = composeRequest();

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
