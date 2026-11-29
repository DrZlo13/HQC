-- SPEC 0.278 (sections of a project's session list, SPEC §6): the user's sections, in their
-- order, on the record of the list's order: [{"id": uuid, "name": text, "session_ids": [uuid]}].
-- A session is in one section at most. Ids are not foreign keys, as `session_ids`: deleted
-- sessions are left out when the record is read and written, archived ones stay in their
-- section for when they are restored.
ALTER TABLE session_orders ADD COLUMN sections jsonb NOT NULL DEFAULT '[]'::jsonb;
