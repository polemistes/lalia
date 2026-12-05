-- SPDX-License-Identifier: GPL-3.0-or-later
-- Copyright (C) 2026 Robert Emil Berge

-- Found with `lalia dev bench` on 200,000 messages.
--
-- Nearly all mail is outside the trash, so an index on every row's
-- trashed_at made SQLite pick it for "not in the trash" and then sort all
-- the mail by date for every page. Indexing only trashed mail keeps the
-- trash view fast and leaves the date index for ordinary lists.
DROP INDEX messages_trashed;
CREATE INDEX messages_trashed ON messages(trashed_at) WHERE trashed_at IS NOT NULL;

-- Conversations list threads newest first. Finding each thread's latest
-- date while sorting meant sorting all the mail for every page; with the
-- dates kept here, a page walks the threads in order and stops when full.
-- The latest date counts mail outside the trash, or all of a thread's mail
-- when all of it is in the trash. Triggers keep the table right.
UPDATE messages SET thread_id = id WHERE thread_id IS NULL;
CREATE TABLE thread_dates (
    thread_id INTEGER PRIMARY KEY,
    latest    INTEGER NOT NULL
);
INSERT INTO thread_dates (thread_id, latest)
    SELECT thread_id, coalesce(max(CASE WHEN trashed_at IS NULL THEN date END), max(date))
    FROM messages WHERE thread_id IS NOT NULL GROUP BY thread_id;
CREATE INDEX thread_dates_latest ON thread_dates(latest, thread_id);

CREATE TRIGGER thread_dates_insert AFTER INSERT ON messages WHEN NEW.thread_id IS NOT NULL BEGIN
    DELETE FROM thread_dates WHERE thread_id = NEW.thread_id;
    INSERT INTO thread_dates (thread_id, latest)
        SELECT NEW.thread_id, coalesce(max(CASE WHEN trashed_at IS NULL THEN date END), max(date))
        FROM messages WHERE thread_id = NEW.thread_id HAVING count(*) > 0;
END;
CREATE TRIGGER thread_dates_update AFTER UPDATE OF thread_id, date, trashed_at ON messages BEGIN
    DELETE FROM thread_dates WHERE thread_id IN (OLD.thread_id, NEW.thread_id);
    INSERT INTO thread_dates (thread_id, latest)
        SELECT thread_id, coalesce(max(CASE WHEN trashed_at IS NULL THEN date END), max(date))
        FROM messages WHERE thread_id IN (OLD.thread_id, NEW.thread_id) GROUP BY thread_id;
END;
CREATE TRIGGER thread_dates_delete AFTER DELETE ON messages WHEN OLD.thread_id IS NOT NULL BEGIN
    DELETE FROM thread_dates WHERE thread_id = OLD.thread_id;
    INSERT INTO thread_dates (thread_id, latest)
        SELECT OLD.thread_id, coalesce(max(CASE WHEN trashed_at IS NULL THEN date END), max(date))
        FROM messages WHERE thread_id = OLD.thread_id HAVING count(*) > 0;
END;
