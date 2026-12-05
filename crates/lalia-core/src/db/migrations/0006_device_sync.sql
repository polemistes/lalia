-- SPDX-License-Identifier: GPL-3.0-or-later
-- Copyright (C) 2026 Robert Emil Berge

-- Sync of categories, rules, views and contacts between devices
-- (PLAN.md, M6): what this device last agreed with the settings folder on
-- the server. Comparing the tables with these rows shows what was changed
-- or deleted here since then.
CREATE TABLE device_sync_items (
    kind            TEXT NOT NULL,              -- category, rule, view, contact_group, contact
    id              TEXT NOT NULL,              -- the item's UUID; builtin:<name> for built-in views
    stamp           INTEGER NOT NULL,           -- when this version of the item was made
    data            TEXT,                       -- its content as JSON; NULL for a deleted item
    applied         INTEGER NOT NULL DEFAULT 1, -- 0: this program could not use the content
    PRIMARY KEY (kind, id)
);
