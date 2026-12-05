// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useState } from "react";

import { useStore } from "../store";
import { ALL_COLUMNS, ALL_HEADER_FIELDS, COLUMN_LABEL, HEADER_LABEL, layoutOf, MODE_LABEL, type Column, type Layout, type Mode, type ReaderPos } from "../util";
import { AsyncButton, Field, Modal } from "./common";

/** How the current view is shown: mode, table columns, reader header fields (workflows 14, 15). */
export function LayoutEditor() {
  const s = useStore();
  const view = s.view;
  const [l, setL] = useState<Layout>(layoutOf(view));
  if (!view) return null;

  const moveCol = (c: Column, d: number) => {
    const cols = [...l.columns];
    const i = cols.indexOf(c);
    const j = i + d;
    if (i < 0 || j < 0 || j >= cols.length) return;
    [cols[i], cols[j]] = [cols[j], cols[i]];
    setL({ ...l, columns: cols });
  };

  return (
    <Modal
      title={`Layout of ${view.name}`}
      onClose={s.close}
      testId="layout-editor"
      footer={
        <>
          <button onClick={s.close}>Cancel</button>
          <AsyncButton
            className="primary"
            onClick={async () => {
              await s.saveView({ ...view, layout: { ...view.layout, ...l } });
              s.close();
            }}
          >
            Save layout
          </AsyncButton>
        </>
      }
    >
      <div className="cols">
        <Field label="Display">
          <select value={l.mode} onChange={(e) => setL({ ...l, mode: e.target.value as Mode })} aria-label="Display mode">
            {(Object.keys(MODE_LABEL) as Mode[]).map((m) => (
              <option key={m} value={m}>
                {MODE_LABEL[m]}
              </option>
            ))}
          </select>
        </Field>
        <Field label="Reader">
          <select value={l.reader} onChange={(e) => setL({ ...l, reader: e.target.value as ReaderPos })} aria-label="Reader position">
            <option value="right">On the right</option>
            <option value="bottom">Below the list</option>
            <option value="off">Hidden</option>
          </select>
        </Field>
        <Field label="Density">
          <select value={l.density} onChange={(e) => setL({ ...l, density: e.target.value as Layout["density"] })} aria-label="Density">
            <option value="normal">Normal</option>
            <option value="compact">Compact</option>
          </select>
        </Field>
      </div>
      <div className="cols">
        <fieldset>
          <legend>Table columns</legend>
          {[...l.columns, ...ALL_COLUMNS.filter((c) => !l.columns.includes(c))].map((c) => {
            const on = l.columns.includes(c);
            return (
              <div key={c} className="row">
                <label className="check grow">
                  <input type="checkbox" checked={on} onChange={(e) => setL({ ...l, columns: e.target.checked ? [...l.columns, c] : l.columns.filter((x) => x !== c) })} />
                  {COLUMN_LABEL[c]}
                </label>
                {on && (
                  <>
                    <button className="link" onClick={() => moveCol(c, -1)} aria-label={`Move ${COLUMN_LABEL[c]} left`}>
                      ↑
                    </button>
                    <button className="link" onClick={() => moveCol(c, 1)} aria-label={`Move ${COLUMN_LABEL[c]} right`}>
                      ↓
                    </button>
                  </>
                )}
              </div>
            );
          })}
        </fieldset>
        <fieldset>
          <legend>Header fields in the reader</legend>
          {ALL_HEADER_FIELDS.map((h) => (
            <label key={h} className="check">
              <input type="checkbox" checked={l.header.includes(h)} onChange={(e) => setL({ ...l, header: e.target.checked ? [...l.header, h] : l.header.filter((x) => x !== h) })} />
              {HEADER_LABEL[h]}
            </label>
          ))}
        </fieldset>
      </div>
    </Modal>
  );
}
