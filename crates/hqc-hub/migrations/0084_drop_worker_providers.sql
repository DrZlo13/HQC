-- SPEC 0.370: a worker runs any provider the hub describes; `hello` no longer lists the ones its
-- worker.toml allowed.
ALTER TABLE workers DROP COLUMN providers;
