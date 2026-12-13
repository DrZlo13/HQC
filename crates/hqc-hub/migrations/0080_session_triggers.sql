-- SPEC 0.354: session triggers (SPEC §3 SessionTrigger, §16). A session of the owner is armed:
-- a `POST /worker/hook/<token>` (only the token's sha256 is kept) or the optional `cron` (5
-- fields in `timezone`, the next time in `next_run`) wakes it, and the hub clears its
-- conversation and gives its agent `prompt` with `memory`, which a run replaces with
-- `hqc_trigger_memory`. `run_started_at`: a run under way, until the session is quiet with its
-- memory saved or given up on; `memory_saved` and `reminded` are that run's. `pending`: a wake
-- (`hook` or `cron`, the first of several) not run yet: it runs once the session is quiet and no
-- run is under way. `chain`: the chain of the call that armed it or last changed its prompt,
-- moved on like a send (SPEC §7.1), which every input of its runs carries, as a schedule's runs
-- do. `dropped_at`: when the feed last said that a wake was dropped over the owner's runs per
-- hour, so it says so once an hour. One trigger per session; deleting the session deletes it, as
-- archiving does.
CREATE TABLE triggers (
    id             uuid PRIMARY KEY,
    session_id     uuid NOT NULL UNIQUE REFERENCES sessions (id) ON DELETE CASCADE,
    owner_id       uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    token_hash     text NOT NULL UNIQUE,
    prompt         text NOT NULL,
    memory         text NOT NULL DEFAULT '',
    cron           text,
    timezone       text NOT NULL,
    next_run       timestamptz,
    run_started_at timestamptz,
    memory_saved   boolean NOT NULL DEFAULT false,
    reminded       boolean NOT NULL DEFAULT false,
    pending        text CHECK (pending IN ('hook', 'cron')),
    chain          jsonb NOT NULL,
    dropped_at     timestamptz,
    created_by     uuid REFERENCES sessions (id) ON DELETE SET NULL,
    created_at     timestamptz NOT NULL DEFAULT now(),
    updated_at     timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX triggers_due ON triggers (next_run) WHERE next_run IS NOT NULL;

-- The hub's address as the worker reaches it (`hello.hub_url`, SPEC §5.1): the start of the hook
-- URL of a trigger of its sessions. NULL for a worker that does not send it.
ALTER TABLE workers ADD COLUMN hub_url text;

-- The inputs a session took lately, which hold a trigger's run until their turns end (SPEC §16,
-- §17.3): a step looks for them by session and delivery time between turns.
CREATE INDEX events_delivered ON events (session_id, delivered_at) WHERE delivery = 'delivered';
