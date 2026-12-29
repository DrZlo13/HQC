-- SPEC 0.397 (usage of the owner's sessions, SPEC §6 "Usage", `GET /api/usage`).

-- The `usage` events of a period, a small share of all, which the report reads without the
-- rest. The predicate is the one the queries in `src/usage.rs` repeat word for word.
CREATE INDEX events_usage ON events (ts) WHERE type = 'usage';

-- How long a session's agent worked in each hour (UTC): kept by `insert_event_in` in
-- `src/db.rs` as events come, since a window over all events is too slow to run per report.
-- The rule of what counts is that function's doc comment.
CREATE TABLE session_work (
    session_id uuid NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    hour       timestamptz NOT NULL,
    ms         bigint NOT NULL,
    PRIMARY KEY (session_id, hour)
);

-- Whether an event is one a turn is made of, which the working time is measured between.
CREATE FUNCTION event_of_a_turn(type text, payload jsonb) RETURNS boolean
LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN type IN ('user.message', 'peer.message')
            THEN payload ->> 'quiet' IS DISTINCT FROM 'true'
                 AND payload -> 'reaction' ->> 'quiet' IS DISTINCT FROM 'true'
        WHEN type = 'system' THEN COALESCE(payload ->> 'code' = 'task_notification', false)
        ELSE type IN ('agent.message', 'agent.thinking', 'tool.call', 'tool.result', 'usage',
                      'status', 'approval.request', 'approval.response', 'approval.cancel',
                      'clarify.request', 'clarify.response', 'clarify.cancel')
    END
$$;

-- The events stored before the table.
INSERT INTO session_work (session_id, hour, ms)
SELECT e.session_id,
       date_trunc('hour', e.ts, 'UTC'),
       SUM((EXTRACT(EPOCH FROM e.ts - e.prev_ts) * 1000)::bigint)
FROM (
    SELECT session_id, ts, type, origin_id,
           lag(ts) OVER previous AS prev_ts,
           lag(type) OVER previous AS prev_type,
           lag(payload ->> 'state') OVER previous AS prev_state,
           lag(origin_id) OVER previous AS prev_origin_id
    FROM events
    WHERE event_of_a_turn(type, payload)
    WINDOW previous AS (PARTITION BY session_id ORDER BY seq)
) AS e
JOIN sessions s ON s.id = e.session_id AND s.runtime <> 'none'
WHERE e.origin_id IS NULL
  AND e.prev_origin_id IS NULL
  AND e.prev_ts < e.ts
  AND e.prev_type NOT IN ('approval.request', 'clarify.request')
  AND CASE WHEN e.prev_type = 'usage' OR (e.prev_type = 'status' AND e.prev_state = 'idle')
           THEN e.type = 'system' AND e.ts - e.prev_ts <= interval '2 hours'
           ELSE e.ts - e.prev_ts <= interval '15 minutes'
      END
GROUP BY 1, 2;
