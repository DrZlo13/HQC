-- SPEC 0.391: the feed may hide the agent's thinking (SPEC §3 User `thinking`: `hidden`).
ALTER TABLE users DROP CONSTRAINT users_thinking_check;
ALTER TABLE users ADD CONSTRAINT users_thinking_check
    CHECK (thinking IN ('separate', 'folded', 'hidden'));
