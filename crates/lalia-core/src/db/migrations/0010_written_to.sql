-- SPDX-License-Identifier: GPL-3.0-or-later
-- Copyright (C) 2026 Robert Emil Berge

-- The date of the newest mail the user sent to an address, for the order in
-- which people are offered as recipients (PLAN.md, M11). Harvesting keeps it.
ALTER TABLE harvested_addresses ADD COLUMN last_to INTEGER;
UPDATE harvested_addresses SET last_to =
    (SELECT max(m.date) FROM message_addresses a JOIN messages m ON m.id = a.message_id
      WHERE a.address = harvested_addresses.address AND m.trashed_at IS NULL AND a.kind IN ('to', 'cc', 'bcc')
        AND m.from_addr IN (SELECT ulower(email) FROM accounts WHERE email != ''
                            UNION SELECT o.value FROM settings s, json_each(s.value) o WHERE s.key = 'own_addresses'))
    WHERE seen_to > 0;
