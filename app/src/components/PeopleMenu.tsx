// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

import { useEffect, useRef, useState } from "react";

import { ask } from "../api";
import type { Contact } from "../generated/Contact";
import type { ContactGroup } from "../generated/ContactGroup";
import type { PeopleRecipients } from "../generated/PeopleRecipients";
import type { Recipient } from "../generated/Recipient";
import { dragPeople, plainly, recipientsOf } from "../people";
import { useStore, type PeopleRequest } from "../store";
import { plural } from "../util";
import { AsyncButton, Field, Modal } from "./common";
import { Item, menuAt, Popup } from "./Popup";

interface Known {
  given: PeopleRecipients;
  contact: Contact | null;
  group: ContactGroup | null;
}

/** What the menu needs to know about the people it is for. */
async function look(r: PeopleRequest): Promise<Known> {
  const keys = r.recipient ? [r.recipient.address] : r.people;
  // A person in a mail keeps the name they have there.
  const given = await (r.recipient?.name ? recipientsOf([], [r.recipient]) : recipientsOf(keys));
  if (keys.length !== 1) return { given, contact: null, group: null };
  if (keys[0].includes("@")) return { given, contact: (await ask({ cmd: "contact_for_address", args: { address: keys[0] } }, "maybe_contact")).contact, group: null };
  const group = (await ask({ cmd: "list_contact_groups" }, "contact_groups")).find((g) => g.id === keys[0]) ?? null;
  return { given, group, contact: group ? null : await ask({ cmd: "get_contact", args: { id: keys[0] } }, "contact") };
}

/**
 * What can be done with people: the same menu in the address book, on the
 * addresses in the reader and in the message list.
 */
export function PeopleMenu({ request }: { request: PeopleRequest }) {
  const s = useStore();
  const { attempt, setPeopleMenu } = s;
  const [known, setKnown] = useState<Known | null>(null);
  useEffect(() => {
    let live = true;
    setKnown(null);
    void attempt(() => look(request)).then((k) => {
      if (!live) return;
      if (k) setKnown(k);
      else setPeopleMenu(null);
    });
    return () => {
      live = false;
    };
  }, [request, attempt, setPeopleMenu]);
  if (!known) return null;

  const { given, contact, group } = known;
  const { recipient, messages, collected } = request;
  const people = recipient ? [recipient.address] : request.people;
  const several = given.recipients.length > 1;
  const nobody = given.recipients.length === 0;
  const used = given.recipients[0]?.address;
  const others = contact?.addresses.filter((a) => a.address !== used?.toLowerCase()) ?? [];
  const about = group ? group.name : people.length > 1 ? `${people.length} selected` : used ? given.text : request.label;
  const writeAbout = async (everyone: boolean) => {
    const list = await attempt(() => ask({ cmd: "people_in_mail", args: { message_ids: messages!, everyone } }, "recipients"));
    if (list) await s.writeTo(list);
  };
  return (
    <Popup at={request.at} label={`For ${about}`} onClose={() => setPeopleMenu(null)}>
      <div className="popup-head" title={about}>
        {about}
      </div>
      <Item disabled={nobody} onClick={() => void s.writeTo(given)}>
        Write
      </Item>
      <Item disabled={nobody} onClick={() => void s.writeTo(given, "cc")}>
        Write with {several ? "these" : "this"} in Cc
      </Item>
      <Item disabled={nobody} onClick={() => void s.writeTo(given, "bcc")}>
        Write with {several ? "these" : "this"} in Bcc
      </Item>
      {others.map((a) => (
        <Item key={a.address} onClick={() => void s.writeTo([{ name: contact!.display_name, address: a.address }])}>
          Write to {a.address}
          {a.label && <small> ({a.label})</small>}
        </Item>
      ))}
      {messages?.length === 1 && <Item onClick={() => void writeAbout(true)}>Write to everyone in this mail</Item>}
      {messages && messages.length > 1 && <Item onClick={() => void writeAbout(false)}>Write to the senders of {messages.length} messages</Item>}
      <hr />
      <Item disabled={nobody} onClick={() => void s.copyPeople(given)}>
        Copy
      </Item>
      <Item disabled={nobody} onClick={() => void s.copyPeople(given, true)}>
        Copy only the {several ? "addresses" : "address"}
      </Item>
      <hr />
      <Item onClick={() => s.setOnly({ people: people.map((key) => ({ key, label: people.length === 1 ? (contact?.display_name || group?.name || recipient?.name || request.label) : (given.recipients.find((r) => r.address === key)?.name || key) })) })}>Show messages</Item>
      <Item
        onClick={() =>
          void attempt(async () => {
            const { text } = await ask({ cmd: "people_query", args: { people } }, "query_text");
            s.open({ kind: "filter", query: text });
          })
        }
      >
        Make a filter…
      </Item>
      <Item onClick={() => s.open({ kind: "add_to_group", people: recipient ? [] : people, recipients: recipient ? [recipient] : undefined, label: about })}>Add to group…</Item>
      <hr />
      {contact && <Item onClick={() => s.open({ kind: "contacts", id: contact.id })}>Edit…</Item>}
      {!contact && !group && people.length === 1 && <Item onClick={() => s.open({ kind: "contacts", add: given.recipients[0] })}>Add to Personal…</Item>}
      {collected && (
        <Item
          onClick={() =>
            void attempt(async () => {
              await ask({ cmd: collected.hidden ? "unhide_address" : "hide_address", args: { address: people[0] } }, "done");
              s.peopleChanged();
            })
          }
        >
          {collected.hidden ? "Show in the address book" : "Hide from the address book"}
        </Item>
      )}
      {group && (
        <>
          {request.showMembers && <Item onClick={request.showMembers}>Show members</Item>}
          <Item onClick={() => s.open({ kind: "rename_group", id: group.id, name: group.name })}>Rename…</Item>
          <Item
            danger
            onClick={() => {
              if (!window.confirm(`Delete the group ${group.name}?\n\nThe people in it stay in the address book.`)) return;
              void attempt(async () => {
                await ask({ cmd: "delete_contact_group", args: { id: group.id } }, "done");
                s.setOnly({ people: s.only.people.filter((p) => p.key !== group.id) });
                s.peopleChanged();
              });
            }}
          >
            Delete the group
          </Item>
        </>
      )}
    </Popup>
  );
}

/** An address in a mail: its menu by click, and it can be dragged. */
export function MailAddress({ person, messages }: { person: Recipient; messages: number[] }) {
  const s = useStore();
  // Asked for when the pointer comes to it, since a drag must have it at once.
  const ready = useRef<PeopleRecipients | null>(null);
  const prepare = () => {
    if (ready.current) return;
    recipientsOf([], [person]).then(
      (r) => (ready.current = r),
      () => {},
    );
  };
  const open = (e: React.MouseEvent) => {
    e.preventDefault();
    s.setPeopleMenu({ at: menuAt(e), people: [person.address], recipient: person, label: person.name || person.address, messages });
  };
  return (
    <span
      className="addr"
      role="button"
      tabIndex={0}
      aria-haspopup="menu"
      title={`${person.address}\nClick for what can be done with it`}
      draggable
      onPointerEnter={prepare}
      onPointerDown={prepare}
      onDragStart={(e) => dragPeople(e, ready.current ?? plainly(person))}
      onClick={open}
      onContextMenu={open}
      onKeyDown={(e) => {
        if (e.key !== "Enter" && e.key !== " ") return;
        e.preventDefault();
        e.stopPropagation();
        const r = e.currentTarget.getBoundingClientRect();
        s.setPeopleMenu({ at: { x: r.left, y: r.bottom + 2 }, people: [person.address], recipient: person, label: person.name || person.address, messages });
      }}
    >
      {person.name ? `${person.name} <${person.address}>` : person.address}
    </span>
  );
}

/**
 * Put people in a group: one there is, or a new one. Also used in the
 * window for writing, so it does not need the main window's store.
 */
export function GroupDialog({
  label,
  people,
  recipients,
  attempt,
  onDone,
  onClose,
}: {
  label: string;
  people: string[];
  recipients?: Recipient[];
  attempt: <T>(p: () => Promise<T>) => Promise<T | undefined>;
  onDone: (text: string) => void;
  onClose: () => void;
}) {
  const [groups, setGroups] = useState<ContactGroup[]>([]);
  const [name, setName] = useState("");
  useEffect(() => {
    void attempt(async () => setGroups(await ask({ cmd: "list_contact_groups" }, "contact_groups")));
  }, [attempt]);
  const add = (group: string) =>
    attempt(async () => {
      const r = await ask({ cmd: "add_to_group", args: { group, people, recipients } }, "group_addition");
      onClose();
      onDone(r.added ? `Added ${plural(r.added, "person", "people")} to ${r.group.name}` : `Already in ${r.group.name}`);
    });
  return (
    <Modal title="Add to group" onClose={onClose} testId="group-dialog">
      <p className="muted">{label}</p>
      <form
        className="row"
        onSubmit={(e) => {
          e.preventDefault();
          if (name.trim()) void add(name.trim());
        }}
      >
        <input className="grow" value={name} onChange={(e) => setName(e.target.value)} placeholder="Name of a new group" aria-label="New group" />
        <button className="primary" disabled={!name.trim()}>
          Make the group
        </button>
      </form>
      {groups.length > 0 && (
        <ul className="pick-list" aria-label="Groups">
          {groups.map((g) => (
            <li key={g.id}>
              <AsyncButton onClick={() => add(g.id)}>
                {g.name}
                <small>{plural(g.members, "member")}</small>
              </AsyncButton>
            </li>
          ))}
        </ul>
      )}
      <p className="muted">Addresses that are not in Personal yet are added to it.</p>
    </Modal>
  );
}

export function RenameGroupDialog({ id, name: old }: { id: string; name: string }) {
  const s = useStore();
  const [name, setName] = useState(old);
  const save = async () => {
    const g = await s.attempt(() => ask({ cmd: "save_contact_group", args: { id, name } }, "contact_group"));
    if (!g) return;
    s.setOnly({ people: s.only.people.map((p) => (p.key === id ? { ...p, label: g.name } : p)) });
    s.peopleChanged();
    s.close();
  };
  return (
    <Modal
      title="Rename the group"
      onClose={s.close}
      testId="rename-group"
      footer={
        <>
          <span className="grow" />
          <button onClick={s.close}>Cancel</button>
          <AsyncButton className="primary" disabled={!name.trim()} onClick={save}>
            Rename
          </AsyncButton>
        </>
      }
    >
      <Field label="Name">
        <input value={name} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === "Enter" && name.trim() && void save()} aria-label="Name of the group" />
      </Field>
    </Modal>
  );
}
