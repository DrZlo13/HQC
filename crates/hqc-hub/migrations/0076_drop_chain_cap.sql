-- SPEC 0.335: a turn one session starts in another runs in the target's own mode; the chain
-- carries no permission cap any more (T39, T40 cut). Old chains in `events`, `cards` and
-- `scheduled_messages` keep their `permission_cap` and `capped_by` keys, which nothing reads.

DROP TABLE input_caps;

ALTER TABLE sessions DROP COLUMN permission_capped_by;
