# Wire examples

Contract examples for SPEC §4, §5 and §6, read by `hqc-proto` tests via `include_str!`
and by the TypeScript client tests (`client/tests/proto.test.ts`) as the same contract.
Rust tests require that each file deserializes and serializes back to exactly the same JSON;
`every_wire_example_is_read` fails on a file no Rust test reads, and the client's
`API_EXAMPLES` in `proto.test.ts` must name every `api.*` file (its parser, or `sent` for a
body the client only sends). The client's types are also checked against the Rust types
themselves, not only these examples: `client/src/wire-check.ts`.

- `event.<type>.json` — a stored event (SPEC §3 Event, §4), as the hub hands it out.
  `event.unknown.json` — an event of a type this build does not know: kept as is,
  not rendered (SPEC §4).
- `hub.<type>[.<case>].json` — a frame hub -> worker (SPEC §5.3), envelope `{id, type, payload}`.
- `worker.<type>[.<case>].json` — a frame worker -> hub (SPEC §5.4).
- `client.<type>[.<case>].json` — a frame on `/api/ws` (SPEC §6, `hqc_proto::client_frame`):
  flat `{type, ...}`, no `id`, no `payload`. Client -> hub: `subscribe`, `unsubscribe`,
  `subscribe_summary`, `ping`; hub -> client: `event` (`client.event.delta.json` — an
  `agent.delta` without `seq`), `subscribed`, `delivery`, `summary`, `session.summary`,
  `requests` (the user's open requests, T37), `pong`, `error`.
- `api.<name>[.request].json` — REST bodies (SPEC §5.1, §6, `hqc_proto::api`): `api.session.json`
  (the session object; its summary is `client.session.summary.json`; `api.session.vscode.json` —
  one held open in VS Code, `held_by`, T20), `api.events.json`,
  `api.input.request.json` / `api.input.json`, `api.error.json`, `api.vapid.json`,
  `api.push.subscribe.json` (`PushSubscription.toJSON()`), `api.push.json` (Web Push body,
  read by `client/public/sw.js`), `api.enroll*.json` (worker enrollment),
  `api.session.request.json` (creating a session in a workspace), `api.project*.json` and
  `api.projects.json` (projects, with `color` and `icon` since T49), `api.me.json` and
  `api.me.patch.request.json` (`GET`/`PATCH /api/me`, the app `theme`, `look`, `project_sort`, `new_session_project_id`, `quick_messages`, `reactions`, `agent_reactions`, `agent_reactions_enabled` and `task_tools`, the hub's `limit_notice_percent`), `api.workspace*.json` and `api.workspaces.json`
  (workspaces; `api.workspace.conflict.json` — the `409 workspace_conflict` body),
  `api.dirs.json` (`GET /api/workers/{id}/dirs`), `api.requests.json` (`GET /api/requests`,
  T37: a request two sessions wait on and a worker's own request), `api.artifact.json` (`POST /api/artifacts`,
  `GET /api/artifacts/{id}`) and `api.artifact.url.json` (`GET /api/artifacts/{id}/url`).

Optional fields are omitted when absent; readers must accept `null` for them as well.

Replies reuse the request `id`: `hub.hello.ack.json` and `hub.error.json` answer
`worker.hello.json` (`w-1`), `hub.ack.json` answers `worker.event.json` (`w-2`),
`worker.ack.json` answers `hub.session.input.json` (`f-3`); `worker.ack.joined.json` is the same
answer for an input the runtime took into the turn already running (`joined`, SPEC §17.2);
`worker.ack.quiet.json` is the answer for one written into the agent's history without a turn at the
owner's Stop, which `hub.session.stop.quiet.json` asks for (`quiet`, SPEC 0.231).
`worker.ack.repository.json` answers a `workspace.rules` of a folder that is a clone
(`repository`).
`hub.ack.unknown-session.json`
is the ack for an event dropped because the hub does not know its session (no `seq`).
`hub.clarify.response.cancel.json` — empty `answers`: the hub cancelled the clarify request.
`worker.result.fs.stat.json` answers `hub.fs.stat.json` (`h-7`),
`worker.result.fs.list_dirs.json` answers `hub.fs.list_dirs.json` (`h-8`); in hub requests
`request_id` equals the frame `id`. `hub.fs.list_dirs.roots.json` (`path: null`) asks for
`allowed_roots`. `worker.worker.approval.request.json` (`w-9`) is a confirmation the worker
asks its owner for outside a session (SPEC §10.2); the owner's answer comes later as
`hub.worker.approval.response.json` (a new frame `h-12` with the same `request_id`).

T21: `hub.mirror.set.sessions.json` — `mirror.set` with the hub's sessions of the workspace and
the time of their last event (`since_ts`): the worker's first pass over these transcripts skips
older records. `hub.session.cleanup.json` / `hub.session.cleanup.scratch.json` — the session was
archived or deleted: remove its inbox folders, or the scratch folder of a session without
workspace. `worker.hello.machine.json` and `api.enroll.request.machine.json` carry the machine
fingerprint `machine_id`; in `api.enroll.info.replace.json` a worker of the same machine has
`same_machine`; `api.workspace.patch.mirror.request.json` switches the mirror of a workspace.

T24: `hub.title.request.json` — the hub asks the session's worker for a title by the first prompt
and the first final answer (each cut to 2000 characters); `worker.result.title.json` is the
answer, one line of at most 60 characters. A failure is a plain `error` with the same `id`.

T48: `hub.session.start.json` carries the workspace's hqc rules (`allow_rules`);
`hub.workspace.rules.json` is the whole list after a change or `hello`;
`hub.permissions.inspect.json` (`h-16`) asks for a folder's rules and a check, answered by
`worker.result.permissions.inspect.json` (a settings file that is not JSON has `error`);
`event.approval.request.json` has `rule_suggestions`. REST: `api.workspace.rules.json` (`GET` /
`POST /api/workspaces/{id}/rules`), `api.workspace.rules.request.json`,
`api.workspace.permissions.json` (`GET /api/workspaces/{id}/permissions`); the workspace object
has `hqc_rules`.

T45: `hub.workspace.create.json` asks the worker to clone into a new folder (`request_id` is the
workspace's id; repeated after `hello` while it is `creating`), `worker.workspace.created.json`
and `worker.workspace.created.error.json` are the two outcomes; `hub.workspace.inspect.json` /
`worker.result.workspace.inspect.json` and `hub.workspace.delete.json` /
`worker.result.workspace.delete.json` come before and with the deletion of a folder hqc created.
REST: `api.workspace.clone.request.json` (`POST /api/workspaces` with `kind: clone`),
`api.workspace.clone.json` (a clone that failed: `state` and `error`),
`api.workspace.inspect.json` (`GET /api/workspaces/{id}/inspect`); the workspace object has
`state`.

SPEC 0.68: `worker.session.state.json` carries `subagents`, the subagents the agent runs now;
`api.session.json` and `client.session.summary.json` show it (absent is 0).
`hub.session.input.scheduled.json` — a run of a schedule (`schedule_id`, §16): the worker never
writes it into a running turn (§17.2).

SPEC 0.74: `api.session.json`, `client.session.summary.json`, `api.project.json` and the second
project of `api.projects.json` carry `favorite_at`, the time the requesting user starred them
(absent: not a favorite). A session's model: `hub.session.model.json` switches the model,
`hub.session.model.default.json` (`model: null`) goes back to the runtime's default;
`api.session.json` shows `model` in `agent`, and `api.session.request.json` creates a session
with one.

SPEC 0.344: `api.session.json` and `client.session.summary.json` carry `muted_at`, the time the
requesting user muted the session (absent: not muted).

SPEC 0.348: the same two carry `input_at`, the time the requesting user last sent the session a
message through the input route, else the time the session was made (absent: none).

SPEC 0.125: `worker.session.state.json` carries `foreground_calls`, the calls the agent runs in
the foreground now; `api.session.json` and `client.session.summary.json` show them (absent:
none). `hub.session.background.json` moves one of them to the background.

SPEC 0.160: `api.session.json` and `client.session.summary.json` carry `paused_at`, set while the
turn still runs: the session is paused and its agent stops when the turn ends (absent: not
paused).

SPEC 0.161: the subagents of `event.subagents.live.json` are `stoppable`, and
`hub.session.stop_task.json` stops the first of them alone. SPEC 0.169: so is its Monitor row;
its wakeup and cron rows are not.

SPEC 0.172: `api.room.request.json` — `POST /api/projects/{id}/rooms`, a room in `council` mode
with three agents (the second on a model provider, the last one on the runtime's default model);
`api.session.room.json` — the room's session object (`room_mode`, no worker, `runtime: none`);
`api.session.room.member.json` — one of its agents (`room_id`, `spawned_by` the room, its model
and system prompt).

SPEC 0.179: `worker.session.state.json` carries `activity`, what the agent waits on now (here an
API request retried); `api.session.json` and `client.session.summary.json` show it (absent:
none). `event.subagents.live.retry.json` — a subagent whose API request failed with no response
and is retried (`retry`). `event.system.context_compacted.json` — a compaction with its
`trigger`, `pre_tokens` and `post_tokens`. `event.system.model_not_switched.json` — the runtime
refused a model switch and kept `model`, which the hub makes the session's.
`event.retraction.json` — events the runtime took back (a refused model's answer), which clients
do not show. `worker.worker.limits.json` carries the `status`, `rate_limit_type` and `resets_at`
of the limit nearest.

SPEC 0.180: `event.approval.request.human_only.json` — a request only a person may answer
(`human_only`, options `once` / `deny`), with the runtime's `reason` and `display_name`;
`event.clarify.request.elicitation.json` — an MCP server's form (`server`, `message`, a choice,
free text, Yes/No), `event.clarify.request.elicitation_url.json` — its link (`url`, no
questions); `event.clarify.response.decline.json` and `hub.clarify.response.decline.json` — the
person declined it (`action: decline`).

SPEC 0.203: `worker.session.subagent_leftovers.json` — a subagent reported 30 minutes ago and a
background command it started still runs; the hub tells the session's agent.

SPEC 0.244: `worker.session.long_runs.json` — a background command and a background subagent of
the session's agent have run for 55 minutes; the hub tells the agent.

Archived projects (§3 Project): `api.projects.archived.json` — `GET /api/projects?archived=1`, the
projects with `archived_at`, which `api.projects.json` (the project bar) leaves out.

SPEC 0.199: `event.clarify.request.preview.json` — a question whose options carry
`option_previews` (each option's mockup as plain text, `""` for an option without one).

SPEC 0.209: `api.artifact.site.json` — an artifact of kind `site` (the archive `hqc_publish`
uploads) that is published: `public_url` (absent while it is not). `event.attachment.site.json`
— the publication in the feed; `event.approval.request.publish.json` — the owner's card that
comes before it (`tool: hqc_publish`).

SPEC 0.219: `hub.session.withdraw.json` and `hub.session.input_now.json` take back an input the
worker holds and send it into the running turn at once; `worker.result.withdrawn.json` and
`worker.result.input_now.json` answer them (`withdrawn`, `sent_now`; `error` `not_now` when the
runtime cannot take the input now). `client.delivery.withdrawn.json` — the `delivery` of a message
the owner took back, which no client shows. `hub.session.input.human.json` — an input the owner
typed (`human`: the worker writes Claude Code's `origin: human` for such an input only; it is
absent for a message of another session, a room's input, a run of a schedule, a note of the hub's
own and an input with messages of other sessions in front of it).

SPEC 0.298: `event.user.message.human.json` — a message the owner typed (`human`);
`event.user.message.joined.json` has `joined_after`; `event.peer.message.joined.json` — a `send`
the runtime took into its running turn; `event.system.worker_log.json` — a worker's log line
with its `level`.

SPEC 0.302: `event.peer.message.reply_to_ask.json` — the `hqc_send` that answered an ask whose
question joined the target's running turn, as stored in the asker (`reply_to_ask`, no `delivery`).

SPEC 0.313: the live card. `event.card.json` and `event.card.ended*.json` (`done`; `failed` with
a `code` and the error tail; `failed` with a `signal`) are stored; `event.card.state.json` (a
partial update, a `null` deletes its key) and `event.card.state.full.json` (every value, with the
error tail) are transport only, no `seq`. `hub.card.press.json` and `hub.card.stop.json` go to the
worker, answered with `ack`. `client.cards.json` lists the live cards, `client.card.state.json` is
one card's values changing; `api.card.press.request.json` is `POST /api/cards/{id}/press`.

SPEC 0.345: `worker.worker.limits.codex.json` — the usage limits of the worker's Codex account
(`runtime: codex`, a window Codex did not report is absent); without `runtime` they are Claude
Code's.

SPEC 0.362: the first two subagents of `event.subagents.live.json` carry `long_run_notes` (`true`: the
worker tells the agent when the task runs long; `false`: the owner turned that off for it), the other
rows do not. `hub.session.long_run_notes.json` turns them off (`on: false`) for the first one; the worker
answers with `ack` and the task's row in the next `subagents.live` says `false`.

SPEC 0.415: `event.subagents.live.workflow.json` — a Workflow's row with its `workflow`, an agent in
each state of a run that goes on; `event.system.workflow_notification.json` — the end of a stopped
one with its last state.

SPEC 0.416: `hub.session.mcp_reconnect.json` reconnects an MCP server of the session's agent, and
`worker.result.mcp_reconnect.json` answers it once the server is connected (`error`
`mcp_reconnect_failed` with the runtime's text, `not_running` when no agent runs);
`event.system.mcp_server_status.json` is the line that comes with it, `api.mcp_reconnect.request.json`
the body of `POST /api/sessions/{id}/mcp/reconnect`.
