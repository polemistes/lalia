-- SPDX-License-Identifier: GPL-3.0-or-later
-- Copyright (C) 2026 Robert Emil Berge

-- Only pictures count as part of the text (PLAN.md, M10). Other files that
-- the sender marked "inline", as Apple Mail does with PDFs, are attachments
-- like any other, and mail with them has attachments.
UPDATE messages SET has_attachments = 1
    WHERE has_attachments = 0
      AND id IN (SELECT message_id FROM attachments WHERE is_inline = 1 AND mime_type NOT LIKE 'image/%');
UPDATE attachments SET is_inline = 0 WHERE is_inline = 1 AND mime_type NOT LIKE 'image/%';
