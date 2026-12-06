-- SPEC 0.329: the user's Claude Code agents get the task tools (TaskCreate, TaskUpdate, TaskList, TaskGet; §3 User, §14).
ALTER TABLE users
    ADD COLUMN task_tools boolean NOT NULL DEFAULT false;
