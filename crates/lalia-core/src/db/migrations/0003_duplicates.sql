-- SPDX-License-Identifier: GPL-3.0-or-later
-- Copyright (C) 2026 Robert Emil Berge

-- How many byte-identical copies of a message one folder of an import
-- source held. More than one copy anywhere is an identical duplicate.
ALTER TABLE message_imports ADD COLUMN copies INTEGER NOT NULL DEFAULT 1;

-- The Date header as written, when it is missing ('') or cannot be read.
-- Such messages are dated by their arrival; content duplicates are then
-- recognized by this text instead of the date.
ALTER TABLE messages ADD COLUMN bad_date TEXT;
