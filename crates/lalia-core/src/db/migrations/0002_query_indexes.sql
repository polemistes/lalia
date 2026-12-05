-- SPDX-License-Identifier: GPL-3.0-or-later
-- Copyright (C) 2026 Robert Emil Berge

-- Indexes for the query engine: attachment and contact-group conditions are
-- looked up per message and per contact.
CREATE INDEX attachments_message ON attachments(message_id);
CREATE INDEX contact_group_members_contact ON contact_group_members(contact_id);
