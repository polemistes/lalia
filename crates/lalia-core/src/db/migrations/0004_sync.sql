-- SPDX-License-Identifier: GPL-3.0-or-later
-- Copyright (C) 2026 Robert Emil Berge

-- SHA-256 (hex) of a server certificate the user has chosen to trust, for
-- servers with a self-signed certificate. NULL: normal certificate checks.
ALTER TABLE accounts ADD COLUMN tls_pin TEXT;

-- Why a message is in the trash. NULL: the user put it there. 'server': it
-- disappeared from every server folder (deleted by another client) and
-- Lalia had only a cached copy. 'account': its account was removed.
-- A message trashed for 'server' comes back if it shows up on a server
-- again (it was moved, not deleted).
ALTER TABLE messages ADD COLUMN trashed_reason TEXT;

-- A folder that cannot be selected (\Noselect, \NonExistent): a parent in
-- the hierarchy only.
ALTER TABLE folders ADD COLUMN selectable INTEGER NOT NULL DEFAULT 1;

CREATE INDEX pending_ops_account ON pending_ops(account_id, state);

-- The flags and keywords of a server copy as last seen, so that a sync
-- applies only what changed on the server and leaves local changes that
-- are still queued alone.
ALTER TABLE locations ADD COLUMN flags TEXT;
