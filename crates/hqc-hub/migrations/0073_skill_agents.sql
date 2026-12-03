-- SPEC 0.315: the agents an owner keeps on the hub. An agent is a row of `skills` of kind
-- 'agent': its archive has one entry, `AGENT.md`, and sessions get it in
-- `session.start.agents`. A skill and an agent may share a name.
ALTER TABLE skills
    ADD COLUMN kind text NOT NULL DEFAULT 'skill' CHECK (kind IN ('skill', 'agent'));
ALTER TABLE skills DROP CONSTRAINT skills_owner_id_name_key;
ALTER TABLE skills ADD CONSTRAINT skills_owner_id_kind_name_key UNIQUE (owner_id, kind, name);
