# hqc

Self-hosted control of coding agents from a browser or a phone: Claude Code first, plus Codex
and agents that speak ACP (such as Google's Antigravity CLI). The agents run on your own
machines, in the folders of your projects, with the tools, the hardware and the signed-in
accounts those machines have. hqc starts them there, keeps every session on a server of yours
and shows all of them in one web app, so a question about a task given at the desk can be
answered from the phone, in the same session.

It is for a person with several projects on several machines. A session started in a terminal or
an editor window stays in that window, and when the agent stops there on a question, nobody sees
it. In hqc the question is a push notification, the requests of all projects are one list, and
agents can talk to each other, across machines too. hqc is not an IDE: it has no file editor,
the code stays in the editor you already use.

![A project's session: the agent's chart in the chat, the project's other sessions on the left, a live card of another project above them](docs/images/chat.png)

## How it works

- **hub** (`crates/hqc-hub`): the server with Postgres, behind Cloudflare Access or a reverse
  proxy with an OIDC sign-in; it stores sessions and relays events. One hub serves one person,
  who also owns its workers.
- **worker** (`crates/hqc-worker`): runs on your machines (macOS, Linux, Windows), starts the
  agents and streams their sessions to the hub.
- **client** (`client/`): the web app (PWA) for projects, session chats, permission prompts and
  push notifications. [`macos/`](macos/README.md) is the same client as a Mac app, and there is
  an [Android app](https://github.com/Erop1928/hqc-android) in a repository of its own.

**The worker connects to the hub, never the other way round**, so a laptop behind NAT needs no
open port. What it may do is in a file on that machine, `~/.hqc/worker.toml`: the folders
sessions may work in, the commands that are always denied, whether Auto and Allow all are
accepted at all. The hub can neither set nor widen these limits.

**A session does not depend on the page that shows it.** Its events are in Postgres, so closing
the browser stops nothing, and another device opens the same feed. When a machine is offline, a
message to it waits on the hub; when it was the machine that lost the connection, the events it
could not send wait on its disk and come in later.

**Sessions started in VS Code or a terminal are here too.** The worker reads Claude Code's own
transcripts of the project's folders, so a session begun in the editor shows up in the project
with its feed. While it is open in the editor it can only be read here; once it is closed there,
you take it over and go on from the phone.

What a session can be:

- **Claude Code**, the default: its models or a model provider (any Anthropic-compatible
  endpoint, a local model included), its usage limits in the chat, sign-in from the client.
- **Codex** (`codex app-server`) on a worker where it is installed and signed in.
- **An ACP agent** named in the worker's `worker.toml`.

Each runs in Ask, Auto or Allow all, on top of the worker's allow and deny rules; what Auto and
Allow all leave to the agent depends on the agent (its classifier, its sandbox or its own modes).

## Answering from a phone

![Three phone screens: the projects with those that wait for an answer first, an edit to allow with its diff, an agent's questions](docs/images/phone.png)

A permission request shows what is asked in full: the command as it will run, or the edit as a
diff. The answer is for this call, for the session, for a folder or for good, and "Reply with
text instead" tells the agent what to do in place of it. An agent's own questions come with its
options and a field for an answer it did not think of. Both arrive as push notifications (on an
iPhone or iPad only after the web app is added to the home screen, an iOS rule for web push).

The requests of a session can also go to another session, its approver: that agent reads what is
asked, allows or denies it, and hands over to you what it does not want to decide.

## Reactions on the text

Select a piece of any text in the feed and pick an emoji. The agent gets the quoted piece and
what the emoji means: 👍 done, 👎 done badly, ✋ stop doing this, ❓ explain, 👌 noted. The list
and the meanings are changed in Settings.

![A sentence of the agent's answer is selected, and the panel of emoji is above it](docs/images/reaction-pick.png)

Here ❓ went to half a sentence about a pump, and the agent explained that half:

![The sentence with the reaction on it, and the agent's explanation of it below](docs/images/reaction-answer.png)

A 👌 starts no turn: the agent reads it with the next message. Agents have a list of their own and
react to your messages, for example with 👀 "Seen, working on it".

## Watching the work

A subagent has a card in the feed and, while it runs, a row above the message field that says
what it does now; under the row opens everything it has done so far.

![Three subagents work on one page at once: their cards in the feed and their rows above the message field](docs/images/subagents.png)

When the thing to watch changes by itself (a device on the bench, a build, a long download), the
agent makes a live card: a small page and a script the worker runs to keep it up to date, with no
model calls. The card is above the message field and on the home screen while the script runs, and
stays in the feed with its last values afterwards.

![A live card with the readings of a weather station, updated by a script](docs/images/live-card.png)

Files an agent attaches (images, diffs, HTML pages, Markdown) open in the chat as well.

## Agents that work together

Every session gets hqc's own MCP server, and with it the other sessions. An agent can message
another one, ask it and wait for the reply, or start a new session in any project and on any
machine, in a git worktree of its own if needed. Below, the agent that writes the firmware of a
sensor node on one machine asks the one that writes the controller on another which MQTT topic
and units it expects:

![One agent's question to another and the reply, in the feed of the one that asked](docs/images/agents-ask.png)

A room puts several agents and you in one chat, each with a role, a model and a runtime of its
own. In a conversation they speak in turn. In a council they all answer your message at once,
each without seeing the others' answers to it:

![A council of three agents on where to keep sensor history](docs/images/room.png)

What the tools do:

| Tool | What it is for |
| --- | --- |
| `hqc_list_sessions`, `hqc_send`, `hqc_ask`, `hqc_spawn`, `hqc_room` | Other sessions: find, message, ask, start, gather in a room |
| `hqc_search_history`, `hqc_read` | Find something in past sessions and read them |
| `hqc_schedule`, `hqc_trigger` | A message at a time or by cron; a session that a webhook or a cron wakes with a task |
| `hqc_attach`, `hqc_card`, `hqc_publish` | A file in the chat; a live card; a page at a public link, after you allow it |
| `hqc_secret`, `hqc_ssh_keygen`, `hqc_share_secret` | A password or a key from you, a new SSH key, a secret for you: the values never enter the conversation |
| `hqc_rename`, `hqc_move`, `hqc_react`, `hqc_decide` | The session's title, its folder, a reaction, a decision for a session it approves for |
| `hqc_api` | The hub's REST API with your rights; off unless the hub has `HQC_AGENT_API=1` |

Live cards work in Claude Code sessions only.

## Finding it again

Search goes over the messages, the answers, the commands and their output in all sessions, with
word forms in English and Russian, so "deploy" finds "deployed". A result opens the session at
that place.

![Search over all projects: the results by session](docs/images/search.png)

## Shared by all projects

Skills and subagent definitions are uploaded to the hub once, remote MCP servers are added there
too, and each goes to the projects you choose, whatever machine they are on. With a speech
recognizer set up on the hub, the message field takes dictation.

The usage page shows what each project took by day: money at API prices, tokens and the agents'
working time.

## Running a hub

The hub is one Docker image with the client inside, `ghcr.io/drzlo13/hqc-hub` (linux/amd64), and
Postgres 17 beside it. The compose file with both is in
[`docs/RUNBOOK.md` §1.8](docs/RUNBOOK.md#18-hub-in-docker). Before the first start:

- **Do not publish the hub's port.** The hub is meant to be reachable only through the proxy
  that signs people in: Cloudflare Tunnel and Access (§1.6) or a reverse proxy with OIDC, such as
  Traefik with oauth2-proxy and Keycloak (§1.9). `/worker/*` goes past the sign-in, since workers
  have tokens of their own.
- **Two volumes**: the database and the attached files (`/var/lib/hqc/artifacts`). Back them up
  together. Migrations run at start and cannot be rolled back, so dump the database before an
  upgrade.
- **A second domain for attached pages** (`HQC_ARTIFACT_PUBLIC_BASE`). HTML from an agent is
  shown only from there, so without it there are no live cards, and an HTML file can only be
  downloaded.
- **VAPID keys** (§1.5), or there are no push notifications.

Then a worker on each machine, under the user whose Claude Code is signed in there:

```sh
cargo build --release -p hqc-worker         # target/release/hqc-worker
hqc-worker enroll https://hqc.example.com   # prints a code to confirm in the client
$EDITOR ~/.hqc/worker.toml                  # hub_url and allowed_roots
hqc-worker run
```

The whole `worker.toml` is described in §2.2 of the runbook, a launchd service in §2.4, Windows in
§2.8, ACP agents and Codex in §2.6.1–2.6.2.

## Working on hqc

`tools/dev.sh up` builds the hub and a worker, starts them on one Mac without Docker or
Cloudflare, and serves the client at `http://127.0.0.1:8080`; it needs Rust, Node.js and a local
Postgres. The rules of the repository, the layout of the code and the checks to run before a
commit are in [`CLAUDE.md`](CLAUDE.md).

## Where the rest is written down

| File | What it holds |
| --- | --- |
| [`docs/RUNBOOK.md`](docs/RUNBOOK.md) | Setting up the hub, the workers and the sign-in; every variable and config field; upgrades. |
| [`docs/SPEC.md`](docs/SPEC.md) | Protocol and design: the data model, the events, the client, the MCP tools, permissions, security. The code follows it. |
| [`docs/SPEC-CHANGELOG.md`](docs/SPEC-CHANGELOG.md) | How the specification changed; the latest entries are at the end of the specification itself. |
| [`docs/BACKLOG.md`](docs/BACKLOG.md) | Ideas and requests not planned yet. |
| [`docs/notes/`](docs/notes) | The protocols of Claude Code and Codex as found in practice, and comparisons with the VS Code extension, the Claude app, T3 Code, Orca and ActivitySmith. |
| [`client/README.md`](client/README.md) | The web client: its stack, structure and tests. |
| [`macos/README.md`](macos/README.md) | The Mac app: building and signing it. |

MIT licensed, see [`LICENSE`](LICENSE).
