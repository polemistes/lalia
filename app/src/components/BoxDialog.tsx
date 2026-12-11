// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useState } from "react";

import { ask } from "../api";
import { useStore } from "../store";
import { COLORS, plural } from "../util";
import { AsyncButton, ColorField, Field, Icon, Modal } from "./common";
import { FilterList } from "./FiltersDialog";

/** Moves an entry of a list one place up or down. */
function OrderButtons({ ids, id, save }: { ids: string[]; id: string; save: (ids: string[]) => Promise<unknown> }) {
  const at = ids.indexOf(id);
  const move = (by: number) => {
    const next = ids.filter((x) => x !== id);
    next.splice(at + by, 0, id);
    return save(next);
  };
  return (
    <div className="row">
      <span className="grow">
        Place in the list: {at + 1} of {ids.length}
      </span>
      <AsyncButton label="Move up" title="Move up" disabled={at <= 0} onClick={() => move(-1)}>
        <Icon name="up" size={13} />
      </AsyncButton>
      <AsyncButton label="Move down" title="Move down" disabled={at >= ids.length - 1} onClick={() => move(1)}>
        <Icon name="down" size={13} />
      </AsyncButton>
    </div>
  );
}

/** A box: name, colour, how it treats new mail (workflow 3), and the filters that fill it. */
export function BoxDialog({ id }: { id?: string }) {
  const s = useStore();
  const box = s.boxes.find((b) => b.id === id);
  const junk = box?.builtin === "junk";
  const [name, setName] = useState(box?.name ?? "");
  const [color, setColor] = useState(box?.color ?? COLORS[s.boxes.length % COLORS.length]);
  const [stay, setStay] = useState(box?.stay_until_read ?? false);
  const [notify, setNotify] = useState(box?.notify ?? true);
  const rules = s.rules.filter((r) => r.box_id === box?.id);

  const save = async () => {
    const b = await s.attempt(() => ask({ cmd: "save_box", args: { id: box?.id, name: name.trim(), color, stay_until_read: stay, notify: notify && !junk } }, "mail_box"));
    if (b) {
      s.notify(`Saved ${b.name}`);
      s.close();
      s.refresh();
    }
  };
  const remove = async () => {
    if (!box) return;
    if (!window.confirm(`Delete the box ${box.name}?\n\nIts ${plural(box.total, "message")} go back to the Inbox. Filters that only put mail in this box are deleted too.`)) return;
    await s.attempt(() => ask({ cmd: "delete_box", args: { id: box.id } }, "done"));
    s.close();
    s.refresh();
  };

  return (
    <Modal
      title={box ? `Box: ${box.name}` : "New box"}
      onClose={s.close}
      testId="box-dialog"
      footer={
        <>
          {box && !junk && (
            <AsyncButton className="danger" onClick={remove}>
              Delete box
            </AsyncButton>
          )}
          <span className="grow" />
          <button onClick={s.close}>Cancel</button>
          <AsyncButton className="primary" disabled={!name.trim()} onClick={save}>
            Save
          </AsyncButton>
        </>
      }
    >
      <Field label="Name">
        <input value={name} onChange={(e) => setName(e.target.value)} aria-label="Box name" />
      </Field>
      <ColorField value={color} onChange={setColor} />
      <label className="check">
        <input type="checkbox" checked={stay} onChange={(e) => setStay(e.target.checked)} /> Stay in the Inbox until read
      </label>
      <label className="check">
        <input type="checkbox" checked={notify && !junk} disabled={junk} onChange={(e) => setNotify(e.target.checked)} /> Notify about new mail
      </label>
      {junk && <p className="hint">Junk holds mail from the junk folders of your accounts. New mail in it is never announced.</p>}
      {box && !junk && <OrderButtons ids={s.boxes.filter((b) => !b.builtin).map((b) => b.id)} id={box.id} save={async (ids) => (await s.attempt(() => ask({ cmd: "order_boxes", args: { ids } }, "done")), s.reloadMeta())} />}
      {box && (
        <fieldset>
          <legend>Filters that put mail here</legend>
          {rules.length === 0 && <p className="muted">None yet.</p>}
          <FilterList rules={rules} />
          <div className="row">
            <button onClick={() => s.openOver({ kind: "filter", boxId: box.id })}>New filter…</button>
            <button className="link" onClick={() => s.openOver({ kind: "filters" })}>
              All filters…
            </button>
          </div>
        </fieldset>
      )}
    </Modal>
  );
}

/** A tag: name and colour. Its keyword on servers never changes. */
export function TagDialog({ id }: { id?: string }) {
  const s = useStore();
  const tag = s.tags.find((t) => t.id === id);
  const [name, setName] = useState(tag?.name ?? "");
  const [color, setColor] = useState(tag?.color ?? COLORS[s.tags.length % COLORS.length]);

  const save = async () => {
    const t = await s.attempt(() => ask({ cmd: "save_tag", args: { id: tag?.id, name: name.trim(), color } }, "tag"));
    if (t) {
      s.notify(`Saved ${t.name}`);
      s.close();
      s.refresh();
    }
  };
  const remove = async () => {
    if (!tag) return;
    const dry = await s.attempt(() => ask({ cmd: "delete_tag", args: { id: tag.id, dry_run: true } }, "tag_deletion"));
    if (!dry) return;
    const what = [`It is taken off ${plural(dry.messages, "message")}.`];
    if (dry.server_copies) what.push(`${plural(dry.server_copies, "copy", "copies")} on servers lose it too.`);
    if (dry.filters) what.push(`${plural(dry.filters, "filter")} that only set this tag ${dry.filters === 1 ? "is" : "are"} deleted.`);
    if (!window.confirm(`Delete the tag ${tag.name}?\n\n${what.join(" ")} No mail is deleted.`)) return;
    await s.attempt(() => ask({ cmd: "delete_tag", args: { id: tag.id, dry_run: false } }, "tag_deletion"));
    s.close();
    s.refresh();
  };

  return (
    <Modal
      title={tag ? `Tag: ${tag.name}` : "New tag"}
      onClose={s.close}
      testId="tag-dialog"
      footer={
        <>
          {tag && (
            <AsyncButton className="danger" onClick={remove}>
              Delete tag
            </AsyncButton>
          )}
          <span className="grow" />
          <button onClick={s.close}>Cancel</button>
          <AsyncButton className="primary" disabled={!name.trim()} onClick={save}>
            Save
          </AsyncButton>
        </>
      }
    >
      <Field label="Name">
        <input value={name} onChange={(e) => setName(e.target.value)} aria-label="Tag name" />
      </Field>
      <ColorField value={color} onChange={setColor} />
      {tag && <OrderButtons ids={s.tags.map((t) => t.id)} id={tag.id} save={async (ids) => (await s.attempt(() => ask({ cmd: "order_tags", args: { ids } }, "done")), s.reloadMeta())} />}
      <p className="hint">
        {tag ? (
          <>
            On servers this tag is the keyword <code>{tag.keyword}</code>, which other mail programs see too. Renaming the tag does not change it.
          </>
        ) : (
          "Tags are written to the server with the mail, so they follow it to your other devices and other mail programs."
        )}
      </p>
    </Modal>
  );
}
