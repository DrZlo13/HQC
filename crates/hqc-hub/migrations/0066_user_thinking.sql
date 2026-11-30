-- How the feed draws the agent's thinking (SPEC §3 User): `separate` or `folded`, the same on
-- every device of the user.
ALTER TABLE users
    ADD COLUMN thinking text NOT NULL DEFAULT 'separate'
        CHECK (thinking IN ('separate', 'folded'));
