// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useCallback, useEffect, useState } from "react";

import { ask } from "../api";
import type { Contact } from "../generated/Contact";
import type { ContactGroup } from "../generated/ContactGroup";
import type { ContactSuggestion } from "../generated/ContactSuggestion";
import { recipientsOf } from "../people";
import { useStore } from "../store";
import { plural, shortDate } from "../util";
import { AsyncButton, Field, Modal, PathField } from "./common";

interface Edit {
  id?: string;
  display_name: string;
  notes: string;
  addresses: { address: string; label: string }[];
  groups: string[];
  extra: Contact["extra"];
}

const empty: Edit = { display_name: "", notes: "", addresses: [{ address: "", label: "" }], groups: [], extra: [] };

function ContactEditor({ edit, groups, onSaved, onDeleted }: { edit: Edit; groups: ContactGroup[]; onSaved: (c: Contact) => void; onDeleted: () => void }) {
  const s = useStore();
  const [e, setE] = useState<Edit>(edit);
  useEffect(() => setE(edit), [edit]);
  const [newGroup, setNewGroup] = useState("");
  return (
    <div className="contact-edit grow" data-testid="contact-editor">
      <Field label="Name">
        <input value={e.display_name} onChange={(x) => setE({ ...e, display_name: x.target.value })} aria-label="Contact name" />
      </Field>
      <fieldset>
        <legend>Addresses (the first is preferred)</legend>
        {e.addresses.map((a, i) => (
          <div key={i} className="row">
            <input className="grow" value={a.address} aria-label="Address" spellCheck={false} onChange={(x) => setE({ ...e, addresses: e.addresses.map((y, k) => (k === i ? { ...y, address: x.target.value } : y)) })} />
            <input value={a.label} placeholder="work, home…" aria-label="Label" onChange={(x) => setE({ ...e, addresses: e.addresses.map((y, k) => (k === i ? { ...y, label: x.target.value } : y)) })} />
            <button className="link" onClick={() => setE({ ...e, addresses: e.addresses.filter((_, k) => k !== i) })} aria-label="Remove address">
              ×
            </button>
          </div>
        ))}
        <button className="link" onClick={() => setE({ ...e, addresses: [...e.addresses, { address: "", label: "" }] })}>
          + Address
        </button>
      </fieldset>
      <fieldset>
        <legend>Groups</legend>
        <div className="row wrap">
          {groups.map((g) => (
            <label key={g.id} className="check">
              <input type="checkbox" checked={e.groups.includes(g.id)} onChange={(x) => setE({ ...e, groups: x.target.checked ? [...e.groups, g.id] : e.groups.filter((y) => y !== g.id) })} />
              {g.name}
            </label>
          ))}
          <input value={newGroup} onChange={(x) => setNewGroup(x.target.value)} placeholder="New group" aria-label="New group" />
        </div>
      </fieldset>
      {e.extra.length > 0 && (
        <details>
          <summary>Other vCard fields ({e.extra.length})</summary>
          <ul className="muted">
            {e.extra.map((p, i) => (
              <li key={i}>
                {p.name}: {p.value}
              </li>
            ))}
          </ul>
        </details>
      )}
      <Field label="Notes">
        <textarea value={e.notes} onChange={(x) => setE({ ...e, notes: x.target.value })} rows={3} aria-label="Notes" />
      </Field>
      <div className="row">
        {e.id && (
          <AsyncButton
            className="danger"
            onClick={async () => {
              if (!window.confirm(`Delete ${e.display_name || "this contact"}?`)) return;
              await s.attempt(() => ask({ cmd: "delete_contact", args: { id: e.id! } }, "done"));
              onDeleted();
            }}
          >
            Delete
          </AsyncButton>
        )}
        {e.id && e.addresses[0]?.address && (
          <button className="link" onClick={() => void s.attempt(async () => s.writeTo(await recipientsOf([e.id!])))}>
            Write
          </button>
        )}
        {e.id && e.addresses[0]?.address && (
          <button
            className="link"
            onClick={() => {
              s.close();
              s.setOnly({ people: [{ key: e.id!, label: e.display_name || e.addresses[0].address }] });
            }}
          >
            Show messages
          </button>
        )}
        <span className="grow" />
        <AsyncButton
          className="primary"
          onClick={async () => {
            const c = await s.attempt(() =>
              ask(
                {
                  cmd: "save_contact",
                  args: { ...e, addresses: e.addresses.filter((a) => a.address.trim()), groups: newGroup.trim() ? [...e.groups, newGroup.trim()] : e.groups },
                },
                "contact",
              ),
            );
            if (c) {
              setNewGroup("");
              onSaved(c);
            }
          }}
        >
          Save contact
        </AsyncButton>
      </div>
    </div>
  );
}

/** Contacts, groups, suggestions from mail, merging and vCard. */
export function AddressBook({ id, add }: { id?: string; add?: { name: string; address: string } }) {
  const s = useStore();
  const [tab, setTab] = useState<"contacts" | "suggestions" | "similar" | "vcard">("contacts");
  const [text, setText] = useState("");
  const [group, setGroup] = useState("");
  const [list, setList] = useState<Contact[]>([]);
  const [total, setTotal] = useState(0);
  const [groups, setGroups] = useState<ContactGroup[]>([]);
  const [edit, setEdit] = useState<Edit | null>(add ? { ...empty, display_name: add.name, addresses: [{ address: add.address, label: "" }] } : null);
  const [suggestions, setSuggestions] = useState<ContactSuggestion[]>([]);
  const [similar, setSimilar] = useState<string[][]>([]);
  const [vpath, setVpath] = useState("");

  const load = useCallback(async () => {
    await s.attempt(async () => {
      const [l, g] = await Promise.all([
        ask({ cmd: "list_contacts", args: { text, group: group || undefined, limit: 500 } }, "contacts"),
        ask({ cmd: "list_contact_groups" }, "contact_groups"),
      ]);
      setList(l.contacts);
      setTotal(l.total);
      setGroups(g);
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [text, group]);
  useEffect(() => {
    void load();
  }, [load]);
  useEffect(() => {
    if (tab === "suggestions") void s.attempt(async () => setSuggestions(await ask({ cmd: "contact_suggestions", args: { limit: 200 } }, "contact_suggestions")));
    if (tab === "similar") void s.attempt(async () => setSimilar((await ask({ cmd: "merge_candidates" }, "contact_sets")).sets));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tab]);

  // Opened to change one contact.
  useEffect(() => {
    if (id) void s.attempt(async () => setEdit({ ...(await ask({ cmd: "get_contact", args: { id } }, "contact")) }));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id]);

  const byId = new Map(list.map((c) => [c.id, c]));

  return (
    <Modal title="Address book" onClose={s.close} wide testId="address-book">
      <div className="tabs" role="tablist">
        {(
          [
            ["contacts", `Contacts (${total})`],
            ["suggestions", "From your mail"],
            ["similar", "Look alike"],
            ["vcard", "vCard"],
          ] as const
        ).map(([k, label]) => (
          <button key={k} role="tab" aria-selected={tab === k} className={tab === k ? "active" : ""} onClick={() => setTab(k)}>
            {label}
          </button>
        ))}
      </div>

      {tab === "contacts" && (
        <div className="split">
          <div className="pick-col">
            <input type="search" value={text} onChange={(e) => setText(e.target.value)} placeholder="Find a contact" aria-label="Find a contact" />
            <select value={group} onChange={(e) => setGroup(e.target.value)} aria-label="Group">
              <option value="">All groups</option>
              {groups.map((g) => (
                <option key={g.id} value={g.name}>
                  {g.name} ({g.members})
                </option>
              ))}
            </select>
            <ul className="pick-list">
              <li>
                <button onClick={() => setEdit({ ...empty })}>+ New contact</button>
              </li>
              {list.map((c) => (
                <li key={c.id}>
                  <button className={edit?.id === c.id ? "active" : ""} onClick={() => setEdit({ ...c })}>
                    {c.display_name || c.addresses[0]?.address}
                    <small>{c.addresses[0]?.address}</small>
                  </button>
                </li>
              ))}
            </ul>
          </div>
          {edit ? (
            <ContactEditor
              edit={edit}
              groups={groups}
              onSaved={(c) => {
                setEdit({ ...c });
                void load();
                s.peopleChanged();
                s.refresh();
              }}
              onDeleted={() => {
                setEdit(null);
                void load();
                s.peopleChanged();
                s.refresh();
              }}
            />
          ) : (
            <p className="muted grow">Choose a contact.</p>
          )}
        </div>
      )}

      {tab === "suggestions" && (
        <div>
          <p className="muted">People you have mail from or have written to, who are not in the address book yet.</p>
          <table className="plain">
            <thead>
              <tr>
                <th>Name</th>
                <th>Address</th>
                <th>From them</th>
                <th>To them</th>
                <th>Last</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {suggestions.map((g) => (
                <tr key={g.address}>
                  <td>{g.name}</td>
                  <td>{g.address}</td>
                  <td className="num">{g.seen_from}</td>
                  <td className="num">{g.seen_to}</td>
                  <td>{g.last_seen ? shortDate(g.last_seen) : ""}</td>
                  <td className="row">
                    <AsyncButton
                      className="link"
                      onClick={async () => {
                        await s.attempt(() => ask({ cmd: "accept_suggestion", args: { address: g.address } }, "contact"));
                        setSuggestions((x) => x.filter((y) => y.address !== g.address));
                        void load();
                      }}
                    >
                      Add
                    </AsyncButton>
                    <AsyncButton
                      className="link"
                      onClick={async () => {
                        await s.attempt(() => ask({ cmd: "hide_address", args: { address: g.address } }, "done"));
                        setSuggestions((x) => x.filter((y) => y.address !== g.address));
                      }}
                    >
                      Hide
                    </AsyncButton>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {suggestions.length === 0 && <p className="muted">No suggestions.</p>}
        </div>
      )}

      {tab === "similar" && (
        <div>
          <p className="muted">Contacts that look like the same person. Merging keeps all addresses and groups.</p>
          {similar.length === 0 && <p className="muted">None found.</p>}
          <ul className="sets">
            {similar.map((set) => (
              <li key={set.join()} className="row">
                <span className="grow">{set.map((id) => byId.get(id)?.display_name || byId.get(id)?.addresses[0]?.address || id).join(" · ")}</span>
                <AsyncButton
                  onClick={async () => {
                    await s.attempt(() => ask({ cmd: "merge_contacts", args: { target: set[0], others: set.slice(1) } }, "contact"));
                    setSimilar((x) => x.filter((y) => y !== set));
                    void load();
                  }}
                >
                  Merge
                </AsyncButton>
              </li>
            ))}
          </ul>
        </div>
      )}

      {tab === "vcard" && (
        <div>
          <PathField label="vCard file" value={vpath} onChange={setVpath} mode="save" />
          <div className="row">
            <AsyncButton
              disabled={!vpath}
              onClick={async () => {
                const r = await s.attempt(() => ask({ cmd: "import_vcards", args: { path: vpath, dry_run: false } }, "vcard_import"));
                if (r) {
                  s.notify(`Imported ${plural(r.created, "new contact")}, updated ${r.updated}`);
                  void load();
                }
              }}
            >
              Import
            </AsyncButton>
            <AsyncButton
              disabled={!vpath}
              onClick={async () => {
                const r = await s.attempt(() => ask({ cmd: "export_vcards", args: { path: vpath, replace: false } }, "done"));
                if (r) s.notify(`Exported the address book to ${vpath}`);
              }}
            >
              Export all
            </AsyncButton>
          </div>
        </div>
      )}
    </Modal>
  );
}
