-- SPEC 0.308 (agents' reactions, `hqc_react`, SPEC §3 User): the emoji the user's agents may react
-- with, a JSON list of `{emoji, meaning}`, NULL until the user changes it (read as the hub's
-- defaults); and whether agents may react at all.
ALTER TABLE users
    ADD COLUMN agent_reactions jsonb,
    ADD COLUMN agent_reactions_enabled boolean NOT NULL DEFAULT true;
