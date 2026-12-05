-- SPDX-License-Identifier: GPL-3.0-or-later
-- Copyright (C) 2026 Robert Emil Berge
--
-- Initial schema. See PLAN.md section 4 for the model.
-- Times are Unix seconds (UTC). UUIDs are stored as lowercase text.

-- Mail accounts. Secrets are never stored here: they live in the OS keyring,
-- looked up by account id.
CREATE TABLE accounts (
    id              TEXT PRIMARY KEY,           -- UUID
    name            TEXT NOT NULL,
    email           TEXT NOT NULL,
    imap_host       TEXT,
    imap_port       INTEGER,
    imap_security   TEXT NOT NULL DEFAULT 'tls' CHECK (imap_security IN ('tls', 'starttls', 'none')),
    smtp_host       TEXT,
    smtp_port       INTEGER,
    smtp_security   TEXT NOT NULL DEFAULT 'tls' CHECK (smtp_security IN ('tls', 'starttls', 'none')),
    username        TEXT,
    auth_method     TEXT NOT NULL DEFAULT 'password' CHECK (auth_method IN ('password', 'oauth2')),
    auth_provider   TEXT,                       -- provider preset name, for oauth2
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);

-- Folders on an IMAP server.
CREATE TABLE folders (
    id              INTEGER PRIMARY KEY,
    account_id      TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    path            TEXT NOT NULL,              -- full server path, decoded
    delimiter       TEXT,
    role            TEXT,                       -- inbox, sent, drafts, trash, junk, archive, all
    uidvalidity     INTEGER,
    uidnext         INTEGER,
    highestmodseq   INTEGER,
    subscribed      INTEGER NOT NULL DEFAULT 1,
    last_sync       INTEGER,
    UNIQUE (account_id, path)
);

-- One row per distinct message. A message known only from server headers has
-- no hash until its raw bytes are downloaded.
CREATE TABLE messages (
    id              INTEGER PRIMARY KEY,
    hash            TEXT UNIQUE,                -- SHA-256 hex of the raw bytes
    message_id      TEXT,                       -- Message-ID without angle brackets
    in_reply_to     TEXT,
    thread_id       INTEGER,                    -- smallest message id in the thread
    date            INTEGER,                    -- Date header, or arrival time if missing
    subject         TEXT NOT NULL DEFAULT '',
    base_subject    TEXT NOT NULL DEFAULT '',   -- subject without Re:/Fwd: prefixes
    from_name       TEXT NOT NULL DEFAULT '',
    from_addr       TEXT NOT NULL DEFAULT '',   -- lowercased
    list_id         TEXT,
    size            INTEGER NOT NULL DEFAULT 0,
    body_hash       TEXT,                       -- hash of normalized body text, for duplicate detection
    has_attachments INTEGER NOT NULL DEFAULT 0,
    is_read         INTEGER NOT NULL DEFAULT 0,
    is_flagged      INTEGER NOT NULL DEFAULT 0,
    is_answered     INTEGER NOT NULL DEFAULT 0,
    is_draft        INTEGER NOT NULL DEFAULT 0,
    stored          INTEGER NOT NULL DEFAULT 0, -- raw bytes are in the file store
    kept            INTEGER NOT NULL DEFAULT 0, -- the stored copy is a kept copy, not cache
    trashed_at      INTEGER,                    -- set when purged to Lalia's trash
    added_at        INTEGER NOT NULL
);
CREATE INDEX messages_message_id ON messages(message_id);
CREATE INDEX messages_thread ON messages(thread_id);
CREATE INDEX messages_date ON messages(date);
CREATE INDEX messages_from ON messages(from_addr);
CREATE INDEX messages_body_hash ON messages(body_hash);
CREATE INDEX messages_trashed ON messages(trashed_at);

-- References header, in order, for threading.
CREATE TABLE message_references (
    message_id      INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    position        INTEGER NOT NULL,
    reference       TEXT NOT NULL,
    PRIMARY KEY (message_id, position)
);
CREATE INDEX message_references_ref ON message_references(reference);

-- Every address in the From, To, Cc, Bcc, Reply-To and Sender headers.
CREATE TABLE message_addresses (
    message_id      INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    kind            TEXT NOT NULL CHECK (kind IN ('from', 'to', 'cc', 'bcc', 'reply-to', 'sender')),
    position        INTEGER NOT NULL,
    name            TEXT NOT NULL DEFAULT '',
    address         TEXT NOT NULL,              -- lowercased
    PRIMARY KEY (message_id, kind, position)
);
CREATE INDEX message_addresses_address ON message_addresses(address);

-- IMAP keywords and imported tags (Thunderbird X-Mozilla-Keys, Maildir flags).
CREATE TABLE message_keywords (
    message_id      INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    keyword         TEXT NOT NULL,
    PRIMARY KEY (message_id, keyword)
);

-- Where a message exists on a server.
CREATE TABLE locations (
    message_id      INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    folder_id       INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    uid             INTEGER NOT NULL,
    modseq          INTEGER,
    PRIMARY KEY (folder_id, uid)
);
CREATE INDEX locations_message ON locations(message_id);

-- Where an imported message came from. Import never modifies the source.
CREATE TABLE import_sources (
    id              INTEGER PRIMARY KEY,
    kind            TEXT NOT NULL CHECK (kind IN ('mbox', 'maildir')),
    path            TEXT NOT NULL UNIQUE,
    last_import     INTEGER
);
CREATE TABLE message_imports (
    message_id      INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    source_id       INTEGER NOT NULL REFERENCES import_sources(id) ON DELETE CASCADE,
    folder          TEXT NOT NULL DEFAULT '',   -- folder within the source
    PRIMARY KEY (message_id, source_id, folder)
);

-- Attachments, one row per attachment part.
CREATE TABLE attachments (
    id              INTEGER PRIMARY KEY,
    message_id      INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    part            TEXT NOT NULL,              -- MIME part path, such as 1.2
    filename        TEXT NOT NULL DEFAULT '',
    mime_type       TEXT NOT NULL DEFAULT 'application/octet-stream',
    size            INTEGER NOT NULL DEFAULT 0, -- decoded size
    content_hash    TEXT,                       -- SHA-256 hex of the decoded content
    is_inline       INTEGER NOT NULL DEFAULT 0,
    thumbnail       TEXT,                       -- file name in the thumbnail store, if made
    UNIQUE (message_id, part)
);
CREATE INDEX attachments_hash ON attachments(content_hash);
CREATE INDEX attachments_type ON attachments(mime_type);

-- Categories (labels) and their rules.
CREATE TABLE categories (
    id              TEXT PRIMARY KEY,           -- UUID
    name            TEXT NOT NULL,
    color           TEXT,
    inbox_policy    TEXT NOT NULL DEFAULT 'until_read' CHECK (inbox_policy IN ('until_read', 'always', 'never')),
    position        INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
CREATE TABLE rules (
    id              TEXT PRIMARY KEY,           -- UUID
    category_id     TEXT NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    query           TEXT NOT NULL,
    enabled         INTEGER NOT NULL DEFAULT 1,
    position        INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
CREATE INDEX rules_category ON rules(category_id);

-- Category membership. source is 'rule' or 'manual'.
CREATE TABLE message_categories (
    message_id      INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    category_id     TEXT NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    source          TEXT NOT NULL CHECK (source IN ('rule', 'manual')),
    rule_id         TEXT REFERENCES rules(id) ON DELETE SET NULL,
    PRIMARY KEY (message_id, category_id)
);
CREATE INDEX message_categories_category ON message_categories(category_id);

-- A manual removal from a category overrides its rules.
CREATE TABLE category_exclusions (
    message_id      INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    category_id     TEXT NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    PRIMARY KEY (message_id, category_id)
);

-- Views: query + grouping + sort + layout. layout is JSON.
CREATE TABLE views (
    id              TEXT PRIMARY KEY,           -- UUID
    name            TEXT NOT NULL,
    target          TEXT NOT NULL DEFAULT 'messages' CHECK (target IN ('messages', 'attachments')),
    query           TEXT NOT NULL DEFAULT '',
    grouping        TEXT,
    sort            TEXT,
    layout          TEXT NOT NULL DEFAULT '{}',
    builtin         TEXT,                       -- 'inbox', 'attachments', ... for built-in views
    position        INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);

-- Address book.
CREATE TABLE contacts (
    id              TEXT PRIMARY KEY,           -- UUID
    display_name    TEXT NOT NULL DEFAULT '',
    notes           TEXT NOT NULL DEFAULT '',
    vcard_extra     TEXT NOT NULL DEFAULT '{}', -- other vCard properties, JSON
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
CREATE TABLE contact_addresses (
    contact_id      TEXT NOT NULL REFERENCES contacts(id) ON DELETE CASCADE,
    address         TEXT NOT NULL,              -- lowercased
    label           TEXT NOT NULL DEFAULT '',
    position        INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (contact_id, address)
);
CREATE INDEX contact_addresses_address ON contact_addresses(address);
CREATE TABLE contact_groups (
    id              TEXT PRIMARY KEY,           -- UUID
    name            TEXT NOT NULL UNIQUE,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
CREATE TABLE contact_group_members (
    group_id        TEXT NOT NULL REFERENCES contact_groups(id) ON DELETE CASCADE,
    contact_id      TEXT NOT NULL REFERENCES contacts(id) ON DELETE CASCADE,
    PRIMARY KEY (group_id, contact_id)
);
-- Addresses seen in mail, offered as contact suggestions.
CREATE TABLE harvested_addresses (
    address         TEXT PRIMARY KEY,           -- lowercased
    name            TEXT NOT NULL DEFAULT '',
    seen_from       INTEGER NOT NULL DEFAULT 0, -- times seen as sender
    seen_to         INTEGER NOT NULL DEFAULT 0, -- times seen as recipient
    last_seen       INTEGER,
    dismissed       INTEGER NOT NULL DEFAULT 0
);

-- Server changes queued while offline. Survive restarts.
CREATE TABLE pending_ops (
    id              INTEGER PRIMARY KEY,
    account_id      TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind            TEXT NOT NULL,              -- flag, move, delete, upload
    payload         TEXT NOT NULL,              -- JSON
    state           TEXT NOT NULL DEFAULT 'queued' CHECK (state IN ('queued', 'running', 'failed', 'done')),
    attempts        INTEGER NOT NULL DEFAULT 0,
    last_error      TEXT,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
CREATE INDEX pending_ops_state ON pending_ops(state);

-- Bulk actions, kept so they can be undone from the trash.
CREATE TABLE bulk_actions (
    id              INTEGER PRIMARY KEY,
    action          TEXT NOT NULL,
    query           TEXT NOT NULL,
    message_count   INTEGER NOT NULL,
    total_size      INTEGER NOT NULL,
    created_at      INTEGER NOT NULL,
    undone_at       INTEGER
);
CREATE TABLE bulk_action_messages (
    action_id       INTEGER NOT NULL REFERENCES bulk_actions(id) ON DELETE CASCADE,
    message_id      INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    PRIMARY KEY (action_id, message_id)
);

CREATE TABLE settings (
    key             TEXT PRIMARY KEY,
    value           TEXT NOT NULL               -- JSON
);

-- Full-text index. rowid is messages.id.
CREATE VIRTUAL TABLE messages_fts USING fts5(
    subject, addresses, body, attachments,
    tokenize = 'unicode61 remove_diacritics 2'
);
