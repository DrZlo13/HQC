# Keeping the client's protocol types in step with hqc-proto

Decision of SPEC 0.298 (§6). The Rust protocol (`crates/hqc-proto`: events, worker/hub frames,
`/api/ws` frames, REST bodies) is the source of truth; the client keeps its own hand-written
types and runtime parsers in `client/src/proto.ts` (and a few REST types in `api.ts`). The
parsers stay: the hub is only semi-trusted from the client's side, and they also normalise
(tolerant enums read an unknown value as `unknown`, `null` reads as absent, defaults such as
`artifact_ids: []`).

## What checked compatibility before

- `crates/hqc-proto/examples/wire/*.json`, shared fixtures. Rust: every event type, every
  hub/worker frame type and every `/api/ws` frame type has at least one example, enforced
  by lists checked against the enums (`known_types_match_spec`, `check_examples`,
  `client_examples_roundtrip_exactly`), and each example must round-trip exactly. All 73
  `api.*` files were round-tripped too, but only by hand-written calls: nothing stopped a new
  file from being added untested, and `event.side.answer.error.json` was read by no Rust test.
- Client (`client/tests/proto.test.ts`): every `event.*`, `hub.*`, `worker.*` and `client.*`
  file goes through the matching parser (directory glob). For `api.*`, only the files named in
  tests were parsed: 29 of 73 were not (mostly request bodies and the worker's enrollment, plus
  `api.secret.json`, `api.workspace.keys.json`, `api.workspace.permissions.json`,
  `api.workspace.rules.json`, `api.session.vscode.json`).
- Type lists: since Rust requires an example per event/frame type and the client parses every
  example by its type, the client already had to know every Rust event and frame type.

The gap: examples leave optional fields out, so a field renamed or removed in Rust (or a typo in
the client) still parses, as `undefined`, and a new field or enum value in Rust goes unnoticed.

## Options

- **(a) Generate TS from Rust** (`ts-rs` or `specta`) and hold the client's types to it.
  `ts-rs` 12 reads the serde attributes used in hqc-proto: `tag`, `content`, `rename`,
  `rename_all`, `untagged`, `flatten`, `default` + `skip_serializing_if` (an optional field),
  `transparent`; `other` gives an `"unknown"` member. Two gaps: `#[serde(with = "maybe_null")]`
  needs `#[ts(optional, as = "Option<HeldBy>")]`, and it cannot flatten an `Option<T>` (the
  `system` payload's `fork` and `compaction`), so those two fields are `#[ts(skip)]` and
  `wire-check.ts` adds them back as `Partial<…>`. Derived only under `cfg(test)` with `ts-rs` a
  dev-dependency: the hub and worker never build it.
- **(b) JSON Schema** (`schemars`) + a client test validating the examples and the parsers'
  outputs. As many derives as (a), plus a schema validator in the client; it checks values at
  test time, but still only the fields the examples carry, and the parsers' outputs differ from
  the wire by design (normalised), so they would not validate against the schema as is.
- **(c) Coverage tests only**: every type has an example, both sides parse every example, the
  type lists match. Cheap, mostly there already (see above), but blind to fields absent from
  the examples.

## Chosen: (a) for the field and value sets, plus the missing parts of (c)

- `crates/hqc-proto/src/ts.rs` (test only) writes the declarations of all 222 serde types of the
  crate into `client/src/wire.gen.ts`, one sorted file without doc comments (a doc edit does
  not make it stale). `generated_ts_is_current` fails in `cargo test --workspace` when the
  committed file differs: regenerate with `npm run gen:wire` in `client`.
  `every_serde_type_is_listed` scans the sources: a new serde type without the `TS` derive, or
  not in the list, fails.
- `client/src/wire-check.ts` (types only, checked by `npm run typecheck`) pairs the client's
  types with the generated ones: event payloads by type, the envelope, the session, project,
  workspace, schedule, search, enrollment, artifact and other REST types, `/api/ws` frames,
  some request bodies of `api.ts`, and 27 enums. For each pair the field names must match both
  ways, except fields listed as not read (`Ignored`) or derived by the parser (`ClientOnly`);
  enum values must match, `unknown` aside. A field added in Rust fails until the client reads
  it or lists it; a field renamed or removed fails at the client's reader.
- Not checked: the value types of fields (the client normalises them on purpose), and
  client-internal types with no Rust counterpart (camel-case `api.ts` options).
- (c) additions: `every_wire_example_is_read` (each example file is read by a Rust test) and
  `API_EXAMPLES` in `proto.test.ts` (each `api.*` file has a client parser, or is named as
  `sent`, checked `inline` in `api.ts`, or the `worker`'s).

Churn: one `cfg_attr` line per serde type in hqc-proto (and two `ts(...)` field attributes), no
change to `proto.ts`.

## Drift it found

Payload fields SPEC §4 documents and the client reads, which the hub or worker wrote as raw JSON
and `EventKind` did not have: `user.message` `human`, `joined_after`; `peer.message` `joined`,
`quiet`, `joined_after`; `system` `level` (the worker's log lines). They are now typed fields,
with wire examples (`event.user.message.human.json`, `event.peer.message.joined.json`,
`event.system.worker_log.json`, `joined_after` in `event.user.message.joined.json`); the worker's
log line sets `level` through the type instead of patching the JSON.

Still in §4 but not in `EventKind`, and not read by the client (left as they are):
`user.message` `resume`, `restart`; `peer.message` `room`, `aside`, `notice_seq`.
