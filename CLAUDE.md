# hqc

Hub / worker / client system for driving coding agents on many machines from one chat UI.
Runtimes: Claude Code (native, stream-json and the control protocol), generic ACP agents
(Google's Antigravity CLI `agy acp` first; each agent is an `[acp_agents.<name>]` table of
`worker.toml`) and OpenAI Codex (native, over `codex app-server`). Agents get hqc's own MCP
server (`hqc_*` tools), the hub's remote MCP servers, skills and agents, and the machine's local MCP servers.

## Source of truth
- `docs/SPEC.md` is the specification. Code follows it; when code needs the spec to change,
  change the spec in the same PR, bump its version line and add an entry to §23 (older entries
  are in `docs/SPEC-CHANGELOG.md`). Never let behaviour drift from the spec silently.
- Iterations (SPEC §19): 1–10 are done, each with its task list in `docs/ITERATION-<n>.md`
  (1 hub/worker/chat, 2 projects and workspaces, 3 hqc MCP, 4 clone/worktree/ephemeral
  workspaces, 5 model providers, 6 secrets in a session, 7 remote MCP from the hub, 8 skills
  from the hub, 9 local MCP servers, 10 ACP agents and Codex). 11 (sharing) was dropped: a hub
  has one owner. Next: 12 native app and several agents in one session.
- `docs/BACKLOG.md` holds requests not planned into an iteration yet. Each task names the spec
  sections it implements and its acceptance criteria.
- `docs/RUNBOOK.md` is how to deploy and run it (hub, worker, client, agent setups);
  `docs/notes/` holds research on the runtimes' protocols.
- Marks in the spec: **[decision]** = decided, ask before changing; **[verify]** = verify
  on a real build first, then replace the mark with what you found (version, fixture).

## Layout
- `crates/hqc-proto` — event and frame schema (SPEC §3–§5), hqc MCP tool definitions and
  instructions (§7). Dependency-light; shared by hub and worker; the client mirrors it in
  `client/src/proto.ts`. Change it first, then the users. Its TS declarations are generated
  into `client/src/wire.gen.ts` (`npm run gen:wire` in `client`; a test fails when stale), and
  `client/src/wire-check.ts` makes `npm run typecheck` fail when `proto.ts` drifts from them.
- `crates/hqc-claude-jsonl` — tolerant parser for Claude Code transcripts and stream-json
  (SPEC §8.1, §9). Fixtures in `fixtures/`, one set per CLI version.
- `crates/hqc-hub` — axum + Postgres hub (SPEC §2, §5, §6, §10–§17); migrations in
  `crates/hqc-hub/migrations`.
- `crates/hqc-worker` — worker daemon (SPEC §8, §9, §14): adapters in `src/adapter/`
  (`claude_code`, `acp`, `codex`), the hqc MCP server (`src/mcp`), mirror, workspaces, permissions.
- `client/` — TypeScript PWA (SPEC §6); vitest tests.
- `macos/` — native macOS app (Swift, WKWebView) wrapping the web client.

## Rules
- Rust stable, `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace` must pass before a commit (client changes: its tests too). CI runs
  the same.
- The worker does not trust the hub for `allowed_roots`, environments, bindings, local MCP
  servers and ACP agents; the user's identity and answers
  to permission requests come from the hub and are trusted (SPEC §2.1, §14). A compromised hub
  can therefore run code on every connected worker within its owner's policy. Keep that
  invariant in every worker change. Never edit a `worker.toml` on a machine for a task.
- Events are append-only; `seq` is assigned by the hub only (SPEC §5.2).
- Anything that spawns a real agent costs the owner's subscription: keep such tests behind
  `HQC_LIVE_CLAUDE=1` and use `--model claude-haiku-5-5` with `--max-turns` no
  more than 2 (runs that call an MCP tool need two turns: the first goes to ToolSearch). Prefer
  fixtures and the fake runtimes of the adapter tests.
- Never commit `api-request-blob` records, `.credentials.json`, worker tokens or `.env`.
- Postgres for tests: `HQC_TEST_DATABASE_URL` (e.g. `postgresql://localhost/hqc_test`).
- Language: everything is in English (spec, docs, UI, code, comments, commit messages).
- No maintainers' machine names, hosts, paths or personal setups in the repo.
