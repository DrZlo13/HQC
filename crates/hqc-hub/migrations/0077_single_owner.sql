-- SPEC 0.336: a hub has one owner, who owns its workers (§2.1). Restricted sessions were never
-- set, and a worker's `allow_foreign_sessions` and `share_local_models` were shown only.
ALTER TABLE sessions DROP COLUMN restricted;
ALTER TABLE workers
    DROP COLUMN allow_foreign_sessions,
    DROP COLUMN share_local_models;
