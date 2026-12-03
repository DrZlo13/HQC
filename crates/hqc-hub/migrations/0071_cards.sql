-- SPEC 0.313 (live cards, SPEC §3 Card): a card a script of the agent keeps up to date. The row is
-- made by the `card` event of the worker, in the transaction that stores the event; `state` is
-- `live`, then one of `done`, `stopped`, `failed`, `lost`; `ended_by` says who wrote the end
-- (`worker` or `hub`). The values of a live card are kept in memory only, the end keeps them in
-- its `card.ended` event. `artifact_id` is the wrapped page, an artifact of the session that the
-- `card` event keeps from the artifact cleanup (no foreign key, as events keep artifacts).
-- `chain` is the chain of the agent's turn that made the card (null for a human's own turn): the
-- wake of a failed card carries it, lowered to the session's mode then (T39, T40).
CREATE TABLE cards (
    id          uuid PRIMARY KEY,
    session_id  uuid        NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    title       text        NOT NULL,
    artifact_id uuid        NOT NULL,
    state       text        NOT NULL DEFAULT 'live',
    started_at  timestamptz NOT NULL DEFAULT now(),
    ended_at    timestamptz,
    ended_by    text,
    chain       jsonb
);

CREATE INDEX cards_session ON cards (session_id);
CREATE INDEX cards_live ON cards (session_id) WHERE state = 'live';
