// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

/** A place in the window. */
export interface At {
  x: number;
  y: number;
}

/**
 * Where the menu of an element belongs: at the pointer, or under the
 * element when it was opened with the keyboard.
 */
export function menuAt(e: React.MouseEvent): At {
  const r = e.currentTarget.getBoundingClientRect();
  const pointed = e.button === 2 && e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom;
  return pointed ? { x: e.clientX, y: e.clientY } : { x: r.left + 4, y: r.bottom + 2 };
}

/**
 * A menu at a place in the window, over everything else. The items are
 * buttons with `role="menuitem"`; choosing one closes it, and so does
 * Escape, a click elsewhere, or leaving the window.
 */
export function Popup({ at, label, onClose, children }: { at: At; label: string; onClose: () => void; children: ReactNode }) {
  const root = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<{ left: number; top: number } | null>(null);
  const close = useRef(onClose);
  close.current = onClose;

  useLayoutEffect(() => {
    const el = root.current!;
    const { offsetWidth: w, offsetHeight: h } = el;
    const left = Math.max(8, Math.min(at.x, document.documentElement.clientWidth - w - 8));
    // Below the place, above it when there is no room, or as far down as fits.
    const below = at.y + h <= window.innerHeight - 8;
    const top = below ? at.y : at.y - h >= 8 ? at.y - h : Math.max(8, window.innerHeight - h - 8);
    setPlace({ left, top });
  }, [at.x, at.y]);
  useEffect(() => {
    const back = document.activeElement as HTMLElement | null;
    const el = root.current!;
    el.focus({ preventScroll: true });
    const away = (e: Event) => {
      if (!el.contains(e.target as Node)) close.current();
    };
    const gone = () => close.current();
    document.addEventListener("pointerdown", away, true);
    // A click in a message goes to its frame, which only takes the focus.
    window.addEventListener("blur", gone);
    window.addEventListener("resize", gone);
    return () => {
      document.removeEventListener("pointerdown", away, true);
      window.removeEventListener("blur", gone);
      window.removeEventListener("resize", gone);
      if (el.contains(document.activeElement) || document.activeElement === document.body) back?.focus?.({ preventScroll: true });
    };
  }, []);

  return createPortal(
    <div
      className="popup"
      role="menu"
      aria-label={label}
      tabIndex={-1}
      ref={root}
      // Unseen until it has its place, but there to be focused.
      style={place ?? { left: 0, top: 0, opacity: 0 }}
      onClick={(e) => (e.target as HTMLElement).closest("[role=menuitem]") && onClose()}
      onContextMenu={(e) => e.preventDefault()}
      onKeyDown={(e) => {
        const list = [...root.current!.querySelectorAll<HTMLElement>("[role=menuitem]:not(:disabled)")];
        const on = list.indexOf(document.activeElement as HTMLElement);
        if (e.key === "Escape" || e.key === "Tab") onClose();
        else if (e.key === "ArrowDown") list[(on + 1) % list.length]?.focus();
        else if (e.key === "ArrowUp") list[(Math.max(on, 0) - 1 + list.length) % list.length]?.focus();
        else if (e.key === "Home") list[0]?.focus();
        else if (e.key === "End") list[list.length - 1]?.focus();
        else {
          // Not for what is behind the menu.
          e.stopPropagation();
          return;
        }
        e.preventDefault();
        e.stopPropagation();
      }}
    >
      {children}
    </div>,
    document.body,
  );
}

/** One line of a popup menu. */
export function Item({ children, onClick, danger, disabled }: { children: ReactNode; onClick: () => void; danger?: boolean; disabled?: boolean }) {
  return (
    <button role="menuitem" className={danger ? "danger" : undefined} disabled={disabled} onClick={onClick}>
      {children}
    </button>
  );
}
