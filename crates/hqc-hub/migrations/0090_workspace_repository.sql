-- SPEC §3 Workspace: the web page of the repository the workspace's folder is a clone of, as its
-- worker reported it in the `ack` to `workspace.rules`. Replaced by every such `ack`, to none
-- when the worker reports none.
ALTER TABLE workspaces
    ADD COLUMN repository text;
