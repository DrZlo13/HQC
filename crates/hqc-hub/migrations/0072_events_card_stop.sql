-- SPEC 0.314: the hub's notes that the user stopped a live card. Every input handed to a worker
-- looks for those of its session that go in front of it (`db::take_card_stop_notes`), which
-- repeats this predicate word for word.
CREATE INDEX events_card_stop ON events (session_id)
    WHERE type = 'user.message' AND payload ? 'card_stopped';
