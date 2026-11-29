-- SPEC 0.281: settings of a session's agent other than its model the user chose, category ->
-- value (an ACP agent's thinking level, `thought_level`). Empty: the agent's defaults.
ALTER TABLE sessions
    ADD COLUMN agent_config jsonb NOT NULL DEFAULT '{}';
