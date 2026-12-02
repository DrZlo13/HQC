-- SPEC 0.306 (the user's own reactions to pieces of an agent's text, SPEC §3 User): a JSON list of
-- `{emoji, meaning, quiet}` in the panel's order; NULL until the user changes the list, which
-- the hub reads as its defaults.
ALTER TABLE users
    ADD COLUMN reactions jsonb;
