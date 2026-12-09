-- SPEC 0.344: the sessions a person muted, since when. Per user and apart from the session row,
-- as the favorites: a write to `sessions` moves its `updated_at`.
CREATE TABLE session_mutes (
    user_id    uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    session_id uuid NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, session_id)
);
