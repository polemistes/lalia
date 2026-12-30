// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";

import { hasFileDialog, pick } from "../files";
import type { LocationState } from "../generated/LocationState";
import { COLORS } from "../util";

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
  chevron: "M9 5l7 7-7 7",
  up: "M5 15l7-7 7 7",
  down: "M5 9l7 7 7-7",
  tag: "M3 12V4h8l10 10-7 7zM7.5 7.5v.01",
  person: "M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM4 21c0-4 3.5-6.5 8-6.5s8 2.5 8 6.5",
  "person-add": "M10 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM2 21c0-4 3.500-6.500 8-6.500 2 0 3.800.5 5.200 1.400M19 15v6M16 18h6",
  hide: "M4 4l16 16M9.500 5.600A10 10 0 0 1 12 5.300c5 0 8.500 4 10 6.700a17 17 0 0 1-3 3.700M6 7.500A16 16 0 0 0 2 12c1.500 2.700 5 6.700 10 6.700 1.600 0 3-.4 4.300-1",
  show: "M2 12c1.500-2.700 5-6.700 10-6.700s8.500 4 10 6.700c-1.500 2.700-5 6.700-10 6.700S3.500 14.700 2 12zM12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6z",
  save: "M12 4v11M7 11l5 5 5-5M4 20h16",
  mail: "M3 6h18v12H3zM3 7l9 7 9-7",
  group: "M9 11.500a3.500 3.500 0 1 0 0-7 3.500 3.500 0 0 0 0 7zM2.500 20c0-3.500 2.800-5.500 6.500-5.500s6.500 2 6.500 5.500M16 4.800a3.500 3.500 0 0 1 0 6.400M18 14.800c2.200.700 3.500 2.500 3.500 5.200",
  clock: "M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zM12 7v5l3.500 2",
  filter: "M3 5h18l-7 8v6l-4 2v-8z",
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
    const p = await pick(mode === "save" ? "save" : mode === "open-dir" ? "folder" : "file", label, "other", (mode === "save" && value.split(/[/\\]/).pop()) || undefined);
    if (p) onChange(p[0]);
  };
  return (
    <label className="field">
      <span>{label}</span>
      <span className="row">
        <input value={value} onChange={(e) => onChange(e.target.value)} placeholder={placeholder} spellCheck={false} />
        {hasFileDialog && (
          <button type="button" onClick={() => void browse()}>
            Browse…
          </button>
        )}
      </span>
    </label>
  );
}

/** The round buttons to choose a colour from. */
export function ColorField({ value, onChange }: { value: string; onChange: (c: string) => void }) {
  return (
    <div className="field">
      <span>Colour</span>
      <span className="row colors">
        {COLORS.map((c) => (
          <button key={c} className={`color ${c === value ? "active" : ""}`} style={{ background: c }} onClick={() => onChange(c)} aria-label={`Colour ${c}`} aria-pressed={c === value} />
        ))}
      </span>
    </div>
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

/**
 * A button that opens a menu under itself. The items are buttons with
 * `role="menuitem"` (or `menuitemcheckbox`). With `keepOpen`, choosing one
 * leaves the menu open, for menus where several can be ticked.
 */
export function Menu({
  label,
  name,
  title,
  className,
  disabled,
  keepOpen,
  children,
}: {
  label: ReactNode;
  /** The accessible name, when the label is not plain text. */
  name?: string;
  title?: string;
  className?: string;
  disabled?: boolean;
  keepOpen?: boolean;
  children: ReactNode;
}) {
  const called = name ?? (typeof label === "string" ? label : undefined);
  const [open, setOpen] = useState(false);
  const [end, setEnd] = useState(false);
  // Where neither edge of the button gives room (a phone): how far to the
  // right of the button's left edge, and how high it may be.
  const [at, setAt] = useState<{ left?: number; height?: number }>({});
  const root = useRef<HTMLDivElement>(null);
  const items = useRef<HTMLDivElement>(null);

  // Under the button, from its left edge; from its right edge when the
  // window has no room for that.
  useLayoutEffect(() => {
    if (!open || !root.current || !items.current) return;
    const r = root.current.getBoundingClientRect();
    const width = items.current.offsetWidth;
    const room = document.documentElement.clientWidth - 8;
    const height = window.innerHeight - r.bottom - 24;
    if (r.left + width <= room) (setEnd(false), setAt({ height }));
    else if (r.right - width >= 8) (setEnd(true), setAt({ height }));
    else (setEnd(false), setAt({ left: Math.max(8, room - width) - r.left, height }));
  }, [open]);
  useEffect(() => {
    if (!open) return;
    const away = (e: PointerEvent) => {
      if (!root.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", away, true);
    return () => document.removeEventListener("pointerdown", away, true);
  }, [open]);

  const entries = () => [...(items.current?.querySelectorAll<HTMLElement>("[role^=menuitem]") ?? [])];
  return (
    <div
      className={`menu ${className ?? ""}`}
      ref={root}
      onKeyDown={(e) => {
        if (!open) return;
        const list = entries();
        const at = list.indexOf(document.activeElement as HTMLElement);
        if (e.key === "Escape") {
          setOpen(false);
          root.current?.querySelector<HTMLElement>("button")?.focus();
        } else if (e.key === "ArrowDown") list[(at + 1) % list.length]?.focus();
        else if (e.key === "ArrowUp") list[(at - 1 + list.length) % list.length]?.focus();
        else return;
        // Not for the list behind the menu.
        e.preventDefault();
        e.stopPropagation();
      }}
    >
      <button aria-haspopup="menu" aria-expanded={open} aria-label={name} title={title} disabled={disabled} onClick={() => setOpen((o) => !o)}>
        {label}
      </button>
      {open && (
        <div className={`menu-items ${end ? "end" : ""}`} style={{ left: at.left, "--shift": `${-(at.left ?? 0)}px` } as React.CSSProperties} role="menu" aria-label={called} ref={items} onClick={() => !keepOpen && setOpen(false)}>
          <div className="menu-scroll" style={{ maxHeight: Math.max(160, at.height ?? 0) }}>
            {children}
          </div>
        </div>
      )}
    </div>
  );
}

/**
 * The line between two panes; dragging it resizes them. `dir` is how the
 * panes lie: "col" for side by side, "row" for one above the other.
 * `onDrag` gets where the line is dragged to (its left or top edge, in
 * the window), and `onStep` moves it one step from the keyboard; both show
 * the size without saving it. `onEnd` saves the last size shown, and
 * `onReset` (double click, Enter) goes back to the usual size.
 */
export function Splitter({
  dir,
  label,
  onDrag,
  onStep,
  onEnd,
  onReset,
}: {
  dir: "col" | "row";
  label: string;
  onDrag: (at: number) => void;
  onStep: (by: number) => void;
  onEnd: () => void;
  onReset: () => void;
}) {
  const [dragging, setDragging] = useState(false);
  // Where on the line it was taken hold of, so that it does not jump.
  const grip = useRef(0);
  const stop = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!dragging) return;
    setDragging(false);
    document.body.classList.remove("resizing", `resizing-${dir}`);
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
    onEnd();
  };
  const [less, more] = dir === "col" ? ["ArrowLeft", "ArrowRight"] : ["ArrowUp", "ArrowDown"];
  return (
    <div
      className={`splitter splitter-${dir} ${dragging ? "dragging" : ""}`}
      role="separator"
      aria-orientation={dir === "col" ? "vertical" : "horizontal"}
      aria-label={label}
      title="Drag to resize; double-click for the usual size"
      tabIndex={0}
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        e.preventDefault();
        e.currentTarget.setPointerCapture(e.pointerId);
        e.currentTarget.focus();
        const r = e.currentTarget.getBoundingClientRect();
        grip.current = dir === "col" ? e.clientX - r.left : e.clientY - r.top;
        // The message frame would swallow the pointer; see styles.css.
        document.body.classList.add("resizing", `resizing-${dir}`);
        setDragging(true);
      }}
      onPointerMove={(e) => dragging && onDrag((dir === "col" ? e.clientX : e.clientY) - grip.current)}
      onPointerUp={stop}
      onPointerCancel={stop}
      onDoubleClick={onReset}
      onKeyDown={(e) => {
        if (e.key === less) onStep(-1);
        else if (e.key === more) onStep(1);
        else if (e.key === "Enter") onReset();
        else return;
        if (e.key !== "Enter") onEnd();
        e.preventDefault();
        e.stopPropagation();
      }}
    />
  );
}
