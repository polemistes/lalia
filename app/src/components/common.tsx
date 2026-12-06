// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useRef, useState, type ReactNode } from "react";

import { inTauri } from "../api";
import type { LocationState } from "../generated/LocationState";

const paths: Record<string, string> = {
  server: "M7 18a5 5 0 0 1-.5-9.98A6 6 0 0 1 18 7.5a4.5 4.5 0 0 1-.5 10.5H7z",
  device: "M4 5h16v10H4zM2 18h20v1.5H2z",
  flag: "M5 3v18M5 4h11l-2 4 2 4H5",
  clip: "M16 7l-7.5 7.5a2 2 0 0 0 2.8 2.8L19 9.6a4 4 0 0 0-5.7-5.7L5.6 11.6a6 6 0 0 0 8.5 8.5L20 14",
  reply: "M10 9V5l-7 7 7 7v-4c5 0 8.5 1.5 11 5-1-5-4-10-11-11z",
  trash: "M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13",
  search: "M10.5 3a7.5 7.5 0 1 0 4.6 13.4L20 21.3l1.3-1.3-4.9-4.9A7.5 7.5 0 0 0 10.5 3z",
  sync: "M4 12a8 8 0 0 1 14-5.3V4h2v6h-6V8h2.7A6 6 0 0 0 6 12zm16 0a8 8 0 0 1-14 5.3V20H4v-6h6v2H7.3A6 6 0 0 0 18 12z",
  plus: "M11 4h2v16h-2zM4 11h16v2H4z",
  edit: "M4 20h4L19 9l-4-4L4 16zM14 6l4 4",
  menu: "M4 6h16M4 12h16M4 18h16",
};

export function Icon({ name, title, size = 16 }: { name: keyof typeof paths | string; title?: string; size?: number }) {
  const filled = name === "server" || name === "device" || name === "search" || name === "sync" || name === "plus" || name === "reply";
  return (
    <svg className={`icon icon-${name}`} width={size} height={size} viewBox="0 0 24 24" aria-hidden={title ? undefined : true} role={title ? "img" : undefined}>
      {title && <title>{title}</title>}
      <path d={paths[name] ?? ""} fill={filled ? "currentColor" : "none"} stroke={filled ? "none" : "currentColor"} strokeWidth="2" strokeLinejoin="round" strokeLinecap="round" />
    </svg>
  );
}

export const LOCATION_LABEL: Record<LocationState, string> = {
  server: "On the server only",
  device: "On this device only",
  both: "On this device and the server",
  none: "Not stored anywhere (cache)",
};

/** Where a message is: server, this device, or both (workflow 5). */
export function LocationBadge({ state, text }: { state: LocationState; text?: boolean }) {
  const label = LOCATION_LABEL[state];
  return (
    <span className={`loc loc-${state}`} title={label} aria-label={label} data-location={state}>
      {(state === "server" || state === "both") && <Icon name="server" />}
      {(state === "device" || state === "both") && <Icon name="device" />}
      {state === "none" && "–"}
      {text && <span className="loc-text">{state === "both" ? "Both" : state === "server" ? "Server" : state === "device" ? "This device" : "Cache"}</span>}
    </span>
  );
}

export function locationOf(kept: boolean, onServer: boolean): LocationState {
  return kept ? (onServer ? "both" : "device") : onServer ? "server" : "none";
}

export function Modal({ title, onClose, children, footer, wide, testId }: { title: string; onClose: () => void; children: ReactNode; footer?: ReactNode; wide?: boolean; testId?: string }) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const prev = document.activeElement as HTMLElement | null;
    const first = ref.current?.querySelector<HTMLElement>("input, select, textarea, button:not(.modal-close)");
    // A dialog with nothing to fill in takes the focus itself, so that
    // Escape and Tab work in it.
    (first ?? ref.current)?.focus();
    return () => prev?.focus?.();
  }, []);
  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div
        className={`modal ${wide ? "modal-wide" : ""}`}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        data-testid={testId}
        ref={ref}
        tabIndex={-1}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.stopPropagation();
            onClose();
          }
        }}
      >
        <header className="modal-head">
          <h2>{title}</h2>
          <button className="modal-close" onClick={onClose} aria-label="Close dialog">
            ×
          </button>
        </header>
        <div className="modal-body">{children}</div>
        {footer && <footer className="modal-foot">{footer}</footer>}
      </div>
    </div>
  );
}

/** A path typed in, with a file dialog in the app. */
export function PathField({
  label,
  value,
  onChange,
  mode,
  placeholder,
}: {
  label: string;
  value: string;
  onChange: (v: string) => void;
  mode: "open-file" | "open-dir" | "save";
  placeholder?: string;
}) {
  const browse = async () => {
    const dlg = await import("@tauri-apps/plugin-dialog");
    const p = mode === "save" ? await dlg.save({ defaultPath: value || undefined }) : await dlg.open({ directory: mode === "open-dir", multiple: false });
    if (typeof p === "string") onChange(p);
  };
  return (
    <label className="field">
      <span>{label}</span>
      <span className="row">
        <input value={value} onChange={(e) => onChange(e.target.value)} placeholder={placeholder} spellCheck={false} />
        {inTauri && (
          <button type="button" onClick={() => void browse()}>
            Browse…
          </button>
        )}
      </span>
    </label>
  );
}

/** A button that runs an async action and is disabled while it runs. */
export function AsyncButton({ onClick, children, className, disabled, title, label }: { onClick: () => Promise<unknown>; children: ReactNode; className?: string; disabled?: boolean; title?: string; label?: string }) {
  const [busy, setBusy] = useState(false);
  return (
    <button
      className={className}
      title={title}
      aria-label={label}
      disabled={disabled || busy}
      onClick={async () => {
        setBusy(true);
        try {
          await onClick();
        } finally {
          setBusy(false);
        }
      }}
    >
      {busy ? <span className="spinner" aria-hidden /> : null}
      {children}
    </button>
  );
}

export function Field({ label, children, hint }: { label: string; children: ReactNode; hint?: string }) {
  return (
    <label className="field">
      <span>{label}</span>
      {children}
      {hint && <small className="hint">{hint}</small>}
    </label>
  );
}
