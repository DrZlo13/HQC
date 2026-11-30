# hqc

Self-hosted control of coding agents from a browser or a phone: Claude Code first, plus Codex
and agents that speak ACP (such as Google's Antigravity CLI). One place for all your projects on
all your machines, and agents can talk to each other, across machines too.

- **hub** (`crates/hqc-hub`): the server with Postgres, behind Cloudflare Access; it stores sessions and relays events.
- **worker** (`crates/hqc-worker`): runs on your machines, starts the agents and streams their sessions to the hub.
- **client** (`client/`): the web app (PWA) for projects, session chats, permission prompts and push notifications.

What a session can be:

- **Claude Code**, the default: its models or a model provider, its usage limits in the chat,
  sign-in from the client, and takeover of sessions started in VS Code or a terminal.
- **Codex** (`codex app-server`) on a worker where it is installed and signed in.
- **An ACP agent** named in the worker's `worker.toml`.

Each runs in Ask, Auto or Allow all, on top of the worker's allow and deny rules; what Auto and
Allow all leave to the agent depends on the agent (its classifier, its sandbox or its own modes).
Agents reach each other and hqc through hqc's MCP tools: messages, rooms of several agents,
schedules, attachments.

Setup: [`docs/RUNBOOK.md`](docs/RUNBOOK.md) (ACP agents and Codex in §2.6.1–2.6.2). Protocol and design:
[`docs/SPEC.md`](docs/SPEC.md).

MIT licensed, see [`LICENSE`](LICENSE).
