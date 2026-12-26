-- SPEC 0.391 (the files of the owner's sessions, SPEC §15 "Files", `GET /api/files`): the
-- events that carry files, a few of a session's, which the newest files of all the owner's
-- sessions are read from without the rest.
-- The predicate is the one the query in `src/files.rs` repeats word for word.
CREATE INDEX events_files ON events (session_id, seq)
    WHERE type = 'attachment'
       OR (type IN ('user.message', 'peer.message') AND payload -> 'artifact_ids' <> '[]'::jsonb);
