-- SPEC 0.300: a session's permission requests can be given to another session, its approver.
-- `sessions.approver_id`: the approver; no foreign key, so a deleted approver stays in the field
-- and every request of the session goes to the owner as unavailable until the owner changes the
-- mode. `pending_requests.approver_id`: who the request was given to when it was opened (NULL:
-- the owner); the owner has it from the hand-over on.
ALTER TABLE sessions ADD COLUMN approver_id uuid;
ALTER TABLE pending_requests ADD COLUMN approver_id uuid;
CREATE INDEX sessions_approver_idx ON sessions (approver_id) WHERE approver_id IS NOT NULL;
