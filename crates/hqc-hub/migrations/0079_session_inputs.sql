-- SPEC 0.348: when each user last sent a session a message through the input route, which the
-- project bar's Recent and the session list follow. Per user and apart from the session row: a
-- write to `sessions` moves its `updated_at`. Each row starts at the user's last message the input
-- route stored (`payload.human`, written since SPEC 0.219), not a fork's copy of one (`origin_id`);
-- a session written to only before that starts without one.
CREATE TABLE session_inputs (
    user_id    uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    session_id uuid NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    at         timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, session_id)
);
INSERT INTO session_inputs (user_id, session_id, at)
SELECT u.id, e.session_id, max(e.ts)
FROM events e
JOIN users u ON u.id::text = e.author ->> 'id'
WHERE e.type = 'user.message'
  AND e.origin_id IS NULL
  AND e.author ->> 'kind' = 'user'
  AND e.payload ->> 'human' = 'true'
GROUP BY u.id, e.session_id;
