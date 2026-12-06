-- SPDX-License-Identifier: GPL-3.0-or-later
-- Copyright (C) 2026 Robert Emil Berge

-- Checking for mail without being asked, per account: whether, how often
-- (minutes), and whether new mail is announced. last_check is when the
-- account was last checked, by hand or automatically (the attempt, also
-- one that failed), so that a server that is down is not asked again
-- before the next turn.
ALTER TABLE accounts ADD COLUMN check_automatically INTEGER NOT NULL DEFAULT 1;
ALTER TABLE accounts ADD COLUMN check_interval_minutes INTEGER NOT NULL DEFAULT 10;
ALTER TABLE accounts ADD COLUMN notify_new_mail INTEGER NOT NULL DEFAULT 1;
ALTER TABLE accounts ADD COLUMN last_check INTEGER;

-- 0: new mail this rule matches is not announced.
ALTER TABLE rules ADD COLUMN notify INTEGER NOT NULL DEFAULT 1;
