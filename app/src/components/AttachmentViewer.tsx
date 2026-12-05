// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useRef, useState } from "react";

import { ask, attachmentUrl } from "../api";
import { useStore, type ViewerItem } from "../store";
import { formatSize } from "../util";
import { AsyncButton, Modal, PathField } from "./common";

function PdfPages({ url }: { url: string }) {
  const box = useRef<HTMLDivElement>(null);
  const [pages, setPages] = useState(0);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    let cancelled = false;
    const el = box.current;
    if (!el) return;
    el.innerHTML = "";
    (async () => {
      const pdfjs = await import("pdfjs-dist");
      const worker = await import("pdfjs-dist/build/pdf.worker.min.mjs?url");
      pdfjs.GlobalWorkerOptions.workerSrc = worker.default;
      const data = new Uint8Array(await (await fetch(url)).arrayBuffer());
      const doc = await pdfjs.getDocument({ data }).promise;
      if (cancelled) return;
      setPages(doc.numPages);
      for (let n = 1; n <= Math.min(doc.numPages, 50) && !cancelled; n++) {
        const page = await doc.getPage(n);
        const vp = page.getViewport({ scale: 1.3 });
        const canvas = document.createElement("canvas");
        canvas.width = vp.width;
        canvas.height = vp.height;
        canvas.className = "pdf-page";
        el.appendChild(canvas);
        await page.render({ canvas, viewport: vp }).promise;
      }
    })().catch((e) => !cancelled && setErr(String(e?.message ?? e)));
    return () => {
      cancelled = true;
    };
  }, [url]);
  return (
    <div className="pdf" data-testid="pdf-view">
      {err && <p className="error">Cannot show this PDF: {err}</p>}
      {pages > 50 && <p className="muted">Showing the first 50 of {pages} pages.</p>}
      <div ref={box} />
    </div>
  );
}

function TextView({ url }: { url: string }) {
  const [text, setText] = useState("");
  useEffect(() => {
    void fetch(url)
      .then((r) => r.text())
      .then((t) => setText(t.length > 500_000 ? `${t.slice(0, 500_000)}\n…` : t));
  }, [url]);
  return <pre className="text-view">{text}</pre>;
}

/** Attachments one by one: pictures, PDFs and text, with saving (workflow 12). */
export function AttachmentViewer({ items, index }: { items: ViewerItem[]; index: number }) {
  const s = useStore();
  const [at, setAt] = useState(index);
  const [savePath, setSavePath] = useState("");
  const a = items[at];
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "ArrowRight") setAt((x) => Math.min(items.length - 1, x + 1));
      if (e.key === "ArrowLeft") setAt((x) => Math.max(0, x - 1));
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [items.length]);
  if (!a) return null;
  const url = attachmentUrl(a.id);
  const kind = a.mime_type.startsWith("image/") ? "image" : a.mime_type === "application/pdf" ? "pdf" : a.mime_type.startsWith("text/") ? "text" : "other";

  return (
    <Modal
      title={a.filename || "Attachment"}
      onClose={s.close}
      wide
      testId="viewer"
      footer={
        <>
          <button disabled={at === 0} onClick={() => setAt(at - 1)} title="Previous (←)">
            ← Previous
          </button>
          <span className="muted">
            {at + 1} of {items.length} · {a.mime_type} · {formatSize(a.size)}
          </span>
          <button disabled={at >= items.length - 1} onClick={() => setAt(at + 1)} title="Next (→)">
            Next →
          </button>
          <button
            onClick={() => {
              s.close();
              s.setCurrent(a.message_id);
            }}
          >
            Open the mail
          </button>
        </>
      }
    >
      <div className="viewer-body" data-kind={kind}>
        {kind === "image" && <img src={url} alt={a.filename} />}
        {kind === "pdf" && <PdfPages key={a.id} url={url} />}
        {kind === "text" && <TextView key={a.id} url={url} />}
        {kind === "other" && <p className="muted">This kind of file cannot be shown here. Save it to open it with another program.</p>}
      </div>
      <div className="save-row">
        <PathField label="Save to (a folder or a new file)" value={savePath} onChange={setSavePath} mode="save" />
        <AsyncButton
          disabled={!savePath}
          onClick={async () => {
            const r = await s.attempt(() => ask({ cmd: "save_attachment", args: { id: a.id, path: savePath } }, "saved_attachment"));
            if (r) s.notify(`Saved ${formatSize(r.size)} to ${r.path}`);
          }}
        >
          Save
        </AsyncButton>
      </div>
    </Modal>
  );
}
