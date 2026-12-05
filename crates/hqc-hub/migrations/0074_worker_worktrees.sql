-- SPEC 0.323: the worktrees a worker with `capabilities.worktree_origins` reported in its last
-- `hello` (`[{path, origin}]`), plus those made since, by which the hub resolves the
-- environment of every workspace it adds on that worker as the worker does.
ALTER TABLE workers ADD COLUMN worktrees jsonb NOT NULL DEFAULT '[]';
