-- SPEC 0.389 (the map of the owner's messages, SPEC §6 `own_messages`): the hub reads all the
-- `user.message` events of a session at once, a few percent of a long one.
CREATE INDEX events_user_messages ON events (session_id, seq) WHERE type = 'user.message';
