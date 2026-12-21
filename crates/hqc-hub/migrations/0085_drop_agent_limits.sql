-- SPEC 0.373: the limits that stop an agent while its owner is away are cut (spawns per chain
-- and per hour, peer hops and messages per chain, `hqc_ask` depth, open asks, peer messages and
-- reactions per minute, schedule and trigger runs per hour, a room's posts). What only they
-- read goes: the chain of a spawned session and its two indexes, the index that counted a
-- chain's peer messages, and the time the feed last said a trigger's wake was dropped.
DROP INDEX IF EXISTS sessions_spawn_chain;
DROP INDEX IF EXISTS sessions_spawned_recently;
ALTER TABLE sessions DROP COLUMN spawn_chain_id;

DROP INDEX IF EXISTS events_peer_chain;

ALTER TABLE triggers DROP COLUMN dropped_at;
