-- SPEC 0.282: the worker reported the workspace's folder gone from its disk (`workspace_missing`
-- in answer to `workspace.rules`). Set and cleared by the worker's answers; while set, the hub
-- sends the folder no `workspace.rules` but the one after each `hello`, and starts no session in it.
ALTER TABLE workspaces
    ADD COLUMN missing boolean NOT NULL DEFAULT false;
