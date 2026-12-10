-- SPEC 0.348: when each user last opened a session's chat or sent it a message, which the
-- project bar's Recent follows. Per user and apart from the session row: a write to `sessions`
-- moves its `updated_at`. The read cursor moves while a chat is open, so its time stands in for
-- the last visit of what existed before this table.
CREATE TABLE session_visits (
    user_id    uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    session_id uuid NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    at         timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, session_id)
);
INSERT INTO session_visits (user_id, session_id, at)
SELECT user_id, session_id, updated_at FROM read_cursors;
