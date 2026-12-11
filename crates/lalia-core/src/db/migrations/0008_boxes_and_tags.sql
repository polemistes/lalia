-- SPDX-License-Identifier: GPL-3.0-or-later
-- Copyright (C) 2026 Robert Emil Berge

-- Boxes, filters and tags instead of categories (PLAN.md, M8). Nothing of
-- the categories is kept: nobody had used the program when this was made.
DROP TABLE category_exclusions;
DROP TABLE message_categories;
DROP TABLE rules;
DROP TABLE categories;
DELETE FROM device_sync_items WHERE kind IN ('category', 'rule');
DELETE FROM bulk_actions WHERE action LIKE '%assign_category%';
-- Views that use categories would no longer parse. Built-in ones are made
-- again when the program starts.
DELETE FROM views WHERE query LIKE '%category:%' OR query LIKE '%has:category%' OR grouping = 'category';

-- Boxes: a message is in at most one. builtin is 'junk' for the Junk box,
-- which is made by the program and cannot be deleted.
CREATE TABLE boxes (
    id              TEXT PRIMARY KEY,           -- UUID
    name            TEXT NOT NULL,
    color           TEXT,
    position        INTEGER NOT NULL DEFAULT 0,
    stay_until_read INTEGER NOT NULL DEFAULT 0, -- unread mail stays in the Inbox too
    notify          INTEGER NOT NULL DEFAULT 1, -- announce new mail that goes into the box
    builtin         TEXT UNIQUE,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);

-- Tags. The keyword is the IMAP keyword that stands for the tag on servers;
-- it never changes. IMAP keywords ignore case.
CREATE TABLE tags (
    id              TEXT PRIMARY KEY,           -- UUID
    name            TEXT NOT NULL,
    color           TEXT,
    position        INTEGER NOT NULL DEFAULT 0,
    keyword         TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
CREATE UNIQUE INDEX tags_keyword ON tags(keyword COLLATE NOCASE);

-- Rules (called filters in the program): one ordered list. A rule puts mail
-- in a box, adds tags, or both. builtin is 'junk' for the rule of the Junk
-- box, always first.
CREATE TABLE rules (
    id              TEXT PRIMARY KEY,           -- UUID
    query           TEXT NOT NULL,
    box_id          TEXT REFERENCES boxes(id) ON DELETE SET NULL,
    enabled         INTEGER NOT NULL DEFAULT 1,
    position        INTEGER NOT NULL DEFAULT 0,
    builtin         TEXT UNIQUE,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
CREATE INDEX rules_box ON rules(box_id);
CREATE TABLE rule_tags (
    rule_id         TEXT NOT NULL REFERENCES rules(id) ON DELETE CASCADE,
    tag_id          TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    PRIMARY KEY (rule_id, tag_id)
);
CREATE INDEX rule_tags_tag ON rule_tags(tag_id);

-- The box a message is in. source: 'filter' (rule_id says which, while the
-- rule exists), 'reply' (it follows the message it replies to) or 'hand'.
CREATE TABLE box_messages (
    message_id      INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    box_id          TEXT NOT NULL REFERENCES boxes(id) ON DELETE CASCADE,
    source          TEXT NOT NULL CHECK (source IN ('filter', 'reply', 'hand')),
    rule_id         TEXT REFERENCES rules(id) ON DELETE SET NULL
);
CREATE INDEX box_messages_box ON box_messages(box_id, message_id);
CREATE INDEX box_messages_rule ON box_messages(rule_id) WHERE rule_id IS NOT NULL;

-- Messages the user placed by hand, in a box or back in the Inbox. Filters
-- leave them where they are.
CREATE TABLE placed_by_hand (
    message_id      INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
);

CREATE TABLE message_tags (
    message_id      INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    tag_id          TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    PRIMARY KEY (message_id, tag_id)
) WITHOUT ROWID;
CREATE INDEX message_tags_tag ON message_tags(tag_id, message_id);

-- Tags the user took off a message, here or in another program. Filters do
-- not put them back.
CREATE TABLE tag_removals (
    message_id      INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    tag_id          TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    PRIMARY KEY (message_id, tag_id)
) WITHOUT ROWID;
CREATE INDEX tag_removals_tag ON tag_removals(tag_id);

-- The keywords in use, for finding those that are not tags.
CREATE INDEX message_keywords_keyword ON message_keywords(keyword COLLATE NOCASE);

-- The accounts a message has been found on. A row stays when the message
-- leaves the server, and goes with the account.
CREATE TABLE message_accounts (
    message_id      INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    account_id      TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    PRIMARY KEY (message_id, account_id)
) WITHOUT ROWID;
CREATE INDEX message_accounts_account ON message_accounts(account_id);
INSERT INTO message_accounts (message_id, account_id)
    SELECT DISTINCT l.message_id, f.account_id FROM locations l JOIN folders f ON f.id = l.folder_id;
CREATE TRIGGER message_accounts_add AFTER INSERT ON locations BEGIN
    INSERT OR IGNORE INTO message_accounts (message_id, account_id)
        SELECT NEW.message_id, account_id FROM folders WHERE id = NEW.folder_id;
END;

-- 0: the server does not let programs add keywords in this folder, so its
-- mail has its tags on this device only.
ALTER TABLE folders ADD COLUMN takes_keywords INTEGER NOT NULL DEFAULT 1;
CREATE INDEX folders_role ON folders(role) WHERE role IS NOT NULL;

-- What the folder was for in the program the mail was imported from, by its
-- name: inbox, sent, drafts, trash, junk or archive.
ALTER TABLE message_imports ADD COLUMN role TEXT;
UPDATE message_imports SET role = folder_role(folder);
CREATE INDEX message_imports_role ON message_imports(role, message_id) WHERE role IS NOT NULL;

-- What a bulk action changed about each message, where undoing it needs
-- more than the action itself (JSON).
ALTER TABLE bulk_action_messages ADD COLUMN before TEXT;

-- How many messages an address is in, as sender or recipient.
ALTER TABLE harvested_addresses ADD COLUMN seen INTEGER NOT NULL DEFAULT 0;
UPDATE harvested_addresses SET seen =
    (SELECT count(DISTINCT a.message_id) FROM message_addresses a JOIN messages m ON m.id = a.message_id
      WHERE a.address = harvested_addresses.address AND m.trashed_at IS NULL AND a.kind IN ('from', 'to', 'cc', 'bcc'));

-- With the size, so that sorting mail by its largest attachment reads the
-- index only.
DROP INDEX attachments_message;
CREATE INDEX attachments_message ON attachments(message_id, size);
