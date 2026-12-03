# hqc and ActivitySmith: what it has that we do not

ActivitySmith (https://activitysmith.com) is a paid service with an app for the iPhone and the
iPad. Agents through its MCP server, and scripts, CI and servers through its API, CLI and SDKs,
send push notifications, keep a Live Activity on the Lock Screen, ask for a step to be approved
from the phone, put a number on the app icon and values into Lock Screen widgets. Price: $9 a
month ($108 a year), a team — $7 a member, lifetime — $199 for five devices; the first 7 days are
free, then delivery stops (`pricing`). There is no Android: only a waitlist (the footer of
https://activitysmith.com/pricing, "Android Waitlist"). This note lists every feature of
ActivitySmith a user sees and, for each one, whether hqc has it. The notification model is taken
apart in detail: where a push comes from, what is in it and what can be done with it.

The two products are built differently. ActivitySmith runs no agents: it is a channel to the phone
for any agent and any program. It knows nothing about an agent's turn itself, so a push goes only
when an agent called a tool, a Claude Code hook fired or a script made a request. hqc runs the
agents itself and sees their events: the hub sends the push on a request, a question and the end
of a turn with no help from the agent. What hqc lacks entirely is a channel "a script → a card
that updates in place, with buttons back". It is being designed as "live cards" (a separate PR is
in preparation); a native Live Activity is not planned there.

## What was compared

- ActivitySmith — its docs as of 2026-12-02: https://activitysmith.com/docs/llms-full.txt (403 454
  bytes, every page of the docs in a row). Read in full: Quickstart, API Keys, Live Activity
  Stream, Inbound Webhooks, Widgets, App Icon Badge, MCP Server, Rate Limits, Team Members,
  Metadata, Channels, Tags, Live Activity Colors, SDK Overview, CLI. Of the API reference:
  Introduction and the schemas of Send Push Notification and Live Activity Stream. The SDK sections
  in seven languages were opened by their headings only (Node.js has the same sections as the CLI).
  Not opened: the old start, update and end endpoints of a Live Activity, the endpoints of metrics,
  the badge, the account and devices. Also read: https://activitysmith.com/ai-agents,
  https://activitysmith.com/ai-agents/claude-code,
  https://activitysmith.com/integrations/mcp-server, https://activitysmith.com/pricing and
  https://activitysmith.com/agent-setup.md. The service was not tried: everything about it is from
  the docs.
- References to ActivitySmith are short: `cli` § Approvals is the page
  https://activitysmith.com/docs/sdks/cli, section Approvals. The others the same way:
  - docs pages: `mcp-server`, `live-activity-stream`, `inbound-webhooks`, `widgets`,
    `app-icon-badge-count`, `metadata`, `tags`, `channels`, `team`, `api-keys` —
    https://activitysmith.com/docs/<name>; `sdks/overview` — https://activitysmith.com/docs/sdks/overview;
  - the API reference: `api/push-notification` and `api/live-activity-stream` —
    https://activitysmith.com/docs/api-reference/endpoint/<name>;
  - site pages: `ai-agents`, `claude-code` (https://activitysmith.com/ai-agents/claude-code),
    `pricing`, `agent-setup.md` — https://activitysmith.com/<name>.
- hqc — `origin/master` `bc6521a5` (2026-12-02 12:27 UTC, SPEC 0.305). hqc paths are from the
  root of the repository, `docs/SPEC.md:N` is a line of the SPEC at that commit. Each "no" says
  where it was searched for.
- The hqc app for iOS (Drewnja, DrZlo13/hqc#171) lives outside the repository: what it does with a
  notification is seen only from what the hub sends it and from the SPEC.
- ActivitySmith's rate limits, billing and request encoding are not user features and are not in
  the tables.
- Mark: [mobile] — only for a native phone app.

## In short

| In hqc | ActivitySmith features |
| --- | ---: |
| no | 21 |
| partly | 13 |
| yes | 11 |
| not needed in hqc | 3 |
| total | 48 |

Of the 21 "no", 11 are the Live Activity [mobile]; live cards would close 7 "no" in whole or in
part.

What hqc lacks and what is worth most when agents work on several machines and one watches from
the phone:

1. **Buttons in a push.** A permission request can be answered right from the notification only
   in the hqc apps for iOS and macOS; Web Push has no buttons. ActivitySmith has up to four buttons
   on a push, `webhook` among them — a request to a script's address.
2. **A push that goes away once answered elsewhere.** In hqc only the macOS app takes it down; a
   Web Push notification stays until it is tapped.
3. **A push from a script, CI or a server.** In hqc a push comes only on session events; live
   cards plan a `notify` from the card's script.
4. **Progress on the Lock Screen** — a Live Activity and widgets. A native Live Activity is not
   planned; live cards in the chat are designed instead.
5. **Inbound webhooks** — CI failed, a comment came, and it is a push, with no server of one's own.
6. **Urgency and sound to choose** — a silent push, a push through Focus.
7. **Quiet "while you are at the computer", done another way.** Web Push in hqc keeps quiet while
   any client shows the session, even a background tab on the computer. The phone, also on Web
   Push, then gets no push. ActivitySmith's Claude Code hook keeps quiet only while you type in the
   terminal.

Only in hqc, ActivitySmith does not have it:

- Claude Code's built-in permission requests are answered from the phone. ActivitySmith does not
  take them: "Not the built-in prompts. The hook tells you that one is waiting, and you answer it
  in Claude Code" (`claude-code` § FAQ). In hqc every permission card is answered from the phone
  (`docs/SPEC.md:7486-7490`), in the iOS app — with the buttons of the notification itself
  (`docs/SPEC.md:8760-8763`).
- The whole session goes on from the phone, not only the steps the agent asked about.
  ActivitySmith says so itself comparing with the Claude app: "You answer the steps you told
  Claude to ask about" (`claude-code` § Claude's own notifications).
- A push does not depend on the agent's memory: the hub sends it on a request, a question and the
  end of a turn itself (`crates/hqc-hub/src/push.rs:137-193`). With ActivitySmith the agent may
  skip a rule in `CLAUDE.md` — "A rule is an instruction, so Claude can still skip it" (`claude-code`
  § Make it a rule) — so a hook is set for reliability.
- An Apple notification is encrypted with the device's key: Apple and the relay see "New notice.
  Open hqc to read it." (`crates/hqc-hub/src/apns.rs:180-192`, `docs/SPEC.md:8749-8758`).
  ActivitySmith sees everything in a notification, and the `Stop` hook hands it the text of the
  last reply (`claude-code` § FAQ "What does ActivitySmith see?").
- The approver: another session answers permission requests (`docs/SPEC.md:168`), and a request it
  handed over reaches the owner as a push (`approval.handover`, `docs/SPEC.md:694`).
- In the macOS app, under Focus and while the screen is shared, the notification cards are hidden
  and a permission request waits for the end (`macos/Sources/HQC/Notifier.swift:96-104`).
- One's own hub, no subscription, and Web Push in any browser with `PushManager`
  (`client/src/push.ts:14-16`); ActivitySmith has only the iPhone and the iPad.

## Notifications: where and when a push comes

| Feature | What the user gets | Where in ActivitySmith | hqc |
|---|---|---|---|
| A push asked for in a task | the agent writes what changed itself and sends a push with the tool `send_push_notification` | `claude-code` § Ask for it in one task; `mcp-server` § Tools | **yes, differently**: the hub sends the push on the turn's final reply itself, the text is the start of the reply, 160 characters (`crates/hqc-hub/src/push.rs:177-185`); the agent has no push tool — it is not in `TOOLS` (`crates/hqc-proto/src/mcp.rs:102`) |
| A rule in `~/.claude/CLAUDE.md` | "when done, failed or input is needed — a push"; the agent may skip it | `claude-code` § Make it a rule; `agent-setup.md` § 4 | not needed in hqc: the hub sees the end of a turn, requests and questions itself (`push.rs:1-7`; `docs/SPEC.md:8724-8729`) |
| A `Notification` hook with the `matcher` `idle_prompt\|permission_prompt` | a Claude Code hook of type `mcp_tool` calls `send_push_notification` with `${message}` itself: about a permission request — in a few seconds, about the end of a turn — in a minute | `claude-code` § When Claude is waiting for you | **yes, differently**: no hooks; the push on `approval.request` and `clarify.request` goes at once: "Approval needed: <tool> <description>", "Question: <text>" (`push.rs:145-174`) |
| A `Stop` hook with `${last_assistant_message}` | Claude's last reply as the push text after every reply; a long one cut, the whole — in the app's history | `claude-code` § After every reply | **yes**: the final `agent.message` (`push.rs:177-185`), cut to 160 characters (`push.rs:184`), the whole — in the session's chat |
| Quiet while you are at the terminal | the `idle_prompt` hook fires only if you typed nothing: a minute after the end of a turn, a few seconds after a request | `claude-code` § FAQ "Can it notify me only when I'm away from my computer?" | **partly, differently**: not by typing and with no delay. Web Push does not go while any client subscribed to the session shows it, a background tab included; Apple's — while the session is open in the app on the phone (`push.rs:260-275`; `docs/SPEC.md:8744-8748`) |
| A push from a script, CI, a server | an API key and `POST /api/push-notification`, the CLI `activitysmith push`, SDKs in seven languages | `api/push-notification`; `cli` § Push Notifications; `sdks/overview` | **no**: a push comes only on session events (`push.rs:137-193`); live cards plan a `notify` — a push from the card's script |
| Inbound webhooks | GitHub, GitLab, Linear, Sentry, Vercel, Netlify, Railway or any JSON → a push or a Live Activity by field rules; a secret in a header; a delivery log with the raw body; an agent sets up a webhook itself (`create_webhook`) | `inbound-webhooks`; `mcp-server` § Tools | **no**: `webhook` in `crates/`, `client/src`, `client/public`, `macos/` and `docs/SPEC.md` — 0 |
| Agents outside hqc | one remote MCP server with OAuth for Claude, Claude Code, ChatGPT, Codex, Cursor, Grok, Hermes | `mcp-server` § Setup Instructions, § OAuth | **no**: hqc's MCP is a stdio process of the worker that the session's agent starts (`docs/SPEC.md:5218`, `:5305`) |

## Notifications: what is in a push and what can be done with it

| Feature | What the user gets | Where in ActivitySmith | hqc |
|---|---|---|---|
| Title, subtitle, text | `title`, `subtitle`, `message`; up to 4 KB on screen, up to 16 KB in the history | `api/push-notification` § Body | **partly**: the title is the session's name, the hub writes the text (`push.rs:358-371`); no subtitle |
| An icon of one's own | a logo or an avatar over HTTPS next to the app's small icon | `cli` § Custom Push Notification Icons | **no**: always the hqc icon (`client/public/sw.js:49-50`) |
| Media | an image, a sound or a video; seen on a long press | `cli` § Rich Push Notifications with Media | **no**: the push body has only `session_id`, `type`, `title`, `body`, `tag`, `payload` (`docs/SPEC.md:8778-8783`) |
| Where a tap leads | a page, an iOS shortcut (`shortcuts://run-shortcut?name=…`), an app by link (`claude://code`, `termius://`) | `cli` § Push Notifications with Redirection | **yes, differently**: a tap opens the session; a request of a session waited on through `hqc_ask` — the session where the chain began (`sw.js:41-44`, `:58-72`); no link of one's own |
| Buttons in a push | up to four: `open_url` and `webhook` — a GET or a POST with a body to your address, ActivitySmith's server makes it | `api/push-notification` § actions; `cli` § Actionable Push Notifications | **partly**: only on a permission request — "Allow once" and "Deny" in the iOS app's notification (`docs/SPEC.md:8760-8763`), Allow and Deny on the macOS app's card (`macos/Sources/HQC/Notifier.swift:153-169`); Web Push has no buttons (`sw.js:46-54`) |
| Urgency | `passive` — quiet, no sound; `active`; `time-sensitive` — through Focus and the summary | `cli` § Interruption Levels | **no**: Apple's always has `apns-priority: 10` (`crates/hqc-hub/src/apns.rs:107`); requests and questions stay on the screen in Web Push until tapped (`requireInteraction`, `sw.js:53`) |
| Sound | one of the app's 30 sounds or `none`; by default — the one chosen in the app | `cli` § Push Notification Sounds | **partly**: Apple's has `sound: default` (`apns.rs:293`), the macOS app — the macOS notification sound "Rebound" (`Notifier.swift:72-78`); no choice |
| Replace a sent push | `replace` by `notification_id`: the new text takes the old one's place quietly | `cli` § Replace a Push Notification | **yes, differently**: by itself, by tag — one notification per request, the messages of a session replace each other (`push.rs:364-368`; `docs/SPEC.md:8782`); for Apple the same tag goes into `apns-collapse-id` (`push.rs:426-435`) |
| Take down a push answered elsewhere | `dismiss` by `notification_id`; a cancelled approval takes its push down | `cli` § Dismiss a Push Notification, § Check or cancel a request | **partly**: the macOS app takes down the card of a request the hub no longer holds open (`Notifier.swift:172-181`); Web Push closes only on a tap (`sw.js:58-59`); the iOS app — not checked |
| Metadata | up to 50 fields on a push; seen in its details in the app, not on screen | `metadata` | **no** |
| History and tags | the history of pushes and Live Activities in the app and on the site, a filter by tags | `tags`; `mcp-server` § History | **partly, differently**: no separate notification history; everything a push was about lies in the session's chat with the unread mark (`docs/SPEC.md:535`), open requests — in the "Requests" list (`docs/SPEC.md:7597`), search — across all sessions (SPEC §15, `docs/SPEC.md:8618`) |
| Channels and a team | channels — to whom in the team and on which devices; an API key per channels; an owner and members | `channels`; `team`; `api-keys` § API Key Scopes | **partly, differently**: a permission request goes to the worker's owner, the agent's reply — to the session's owner and those with access who wrote in it (`push.rs:248-258`; `docs/SPEC.md:8724-8729`); no channels |
| The list of devices | `devices list` — which iPhones and iPads get notifications | `cli` § Paired Devices | **no**: Settings has only "Subscribe to notifications" for this device (`client/src/ui/Settings.tsx:390-396`) |

## Live Activity [mobile]

| Feature | What the user gets | Where in ActivitySmith | hqc |
|---|---|---|---|
| A Live Activity on the Lock Screen | the state of the work on the Lock Screen while it goes | `live-activity-stream`; `ai-agents` § Check progress without the terminal | **no**; live cards in the chat are designed instead: one current state, changed in place, the result stays at the end |
| A stream by key | `stream_key`: the first `PUT` starts, the next ones update, `DELETE` ends; the same state — `noop`, another kind — a new Live Activity | `live-activity-stream` § Stream responses | **no**; in live cards the script prints data and the card's page redraws itself |
| Seven kinds | value, stats (up to 8 values), alert, metrics, segmented_progress, progress, timer | `cli` § Live Activities | **no**; in live cards — an HTML page with a recommended set of elements in hqc's styles |
| A timer on the device | a countdown from a duration or to a time, up from 00:00 — with no updates | `cli` § Timer | **no** |
| Icon, badge, colour | an SF Symbol icon, a badge with text, 10 colours | `cli` § Icons and Badges, § Colors | **no** |
| Buttons | `open_url` (a page, a shortcut, an app), `webhook` (a GET or a POST with a body to a script's address), a second button, `dismiss_after_action` — after a tap the Live Activity ends | `cli` § Actions | **no**; in live cards a press goes through the hub and the worker to the script's input, ■ stops the script |
| A sound on a step | at the start — the default sound; on an update or the end — if set, for instance on a failed step | `cli` § Live Activity Sounds | **no** |
| An end with a result | the last values in `DELETE`; taken down by `auto_dismiss_*`, by default iOS removes it after 2 minutes | `live-activity-stream` § End Live Activity | **no**; in live cards the result stays on the card at the end |
| Getting round the 8-hour limit | iOS ends a Live Activity after 8 hours; ActivitySmith replaces it with a new one under the same key before that | `live-activity-stream` § 8-hour limit | **no** |
| Update rate | iOS has an update budget; a response with a `warning` when there are more than 12 updates and on average more often than once in 2 minutes | `live-activity-stream` § Update frequency and iOS limits; `api/live-activity-stream` § Responses | **no**; live cards update at most 5 times a second, intermediate values are merged, the last one always arrives |
| Pausing a stream | `pause_live_activity_stream` takes the Live Activity down, `resume_live_activity_stream` brings the updates back | `mcp-server` § Tools | **no** |
| The agent shows its progress itself | "show the progress on the Lock Screen" — the agent updates a Live Activity at every step | `claude-code` § See how far along it is | **partly, differently**: above the chat's input box the "Main agent:" row with the current action and the rows of subagents and commands (`docs/SPEC.md:8865-8866`) — seen while the chat is open |

## Approvals from the phone

| Feature | What the user gets | Where in ActivitySmith | hqc |
|---|---|---|---|
| Approving a step by a rule | "ask before a deploy" — before each such step the agent calls `request_approval` and waits | `mcp-server` § Remote Approvals; `agent-setup.md` § 4 | **yes, differently**: the steps Claude Code itself asks about (Ask mode, `permissions.ask` rules) — with a permission card with buttons (`docs/SPEC.md:7486-7490`; an ask rule is marked `ask_rule`, `docs/SPEC.md:691`); about a step of its own the agent asks with an `AskUserQuestion` question card (`docs/SPEC.md:695`) |
| The command and the folder on the review screen | `--command` — the command and the current folder | `cli` § Show the exact command | **yes**: the card shows the whole command in a scrolling box (`docs/SPEC.md:7497-7505`) |
| A summary of the changes | `--git-changes` — the number of files and lines, the two most changed files; `--change` — a file by hand | `cli` § Add changes, links, and screenshots | **partly**: Edit, MultiEdit and Write have the edit's diff on the card (`docs/SPEC.md:7490-7493`); no summary over the repository |
| Links and screenshots | up to 5 links; up to 5 images of 2 MB, deleted 7 days after the decision | `cli` § Add changes, links, and screenshots | **partly**: an option of a question has a text preview up to 8 KiB (`option_previews`, `docs/SPEC.md:695`); no separate fields for links and images, the agent puts an image into the chat with `hqc_attach` |
| Options | 2–4 options lettered A–D, a mark on the recommended one, an image on an option | `cli` § Offer options | **yes, differently**: `AskUserQuestion` options with descriptions and previews, several questions on a card, multiple choice, editing an option in place (`docs/SPEC.md:695`); no field for the recommended one |
| A reply in text | instead of a decision — "send it tomorrow at 9"; the agent gets the text | `cli` § Read a reply | **yes**: "Other" on a question (`docs/SPEC.md:695`), a text to the agent instead of a permission on a denial (`docs/SPEC.md:2565-2567`) |
| How long it waits | up to 30 minutes, then a refusal; `--timeout` and `approval wait` — for agents that cut a long command | `cli` § Approvals, § Wait in steps; `ai-agents` § FAQ | **yes, with no limit**: Claude Code's requests do not expire, the card waits for an answer (`docs/SPEC.md:7547`) |
| Cancelling | `approval cancel` takes down the request and its push | `cli` § Check or cancel a request | **partly**: a request Claude Code withdrew is "withdrawn" (`docs/SPEC.md:693`); the Web Push notification stays |
| The list of approvals | open and past ones, with how they were answered (`list_approvals`) | `mcp-server` § Tools | **yes, differently**: open ones — the "Requests" list (`docs/SPEC.md:7597`), answered ones — in the session's feed |
| An urgent approval push | Time Sensitive; a tap opens the review screen | `cli` § Approvals | **partly**: a request stays on the screen until tapped (`sw.js:53`), in the iOS app "Allow once" and "Deny" are right in the notification (`docs/SPEC.md:8760-8763`); no Time Sensitive level |

## The badge and widgets

| Feature | What the user gets | Where in ActivitySmith | hqc |
|---|---|---|---|
| A number on the icon | any number through the API, the CLI or an agent (MRR, a queue); `0` clears it; per channels | `app-icon-badge-count` | **partly**: the macOS app puts the number of sessions with unread into the Dock (`macos/Sources/HQC/MainViewController.swift:195-199`); the web client has no number — `setAppBadge` in `client/src` and `client/public` — 0; a script cannot set the number; the iOS app — not checked |
| Lock Screen widgets [mobile] | a metric by key in the formats number, currency, percent, unit, string; a widget takes the value about once in 15 minutes; up to 100 metrics | `widgets` | **no**: `widget` in `crates/`, `client/src`, `client/public`, `macos/` — 0 |

## Access and setup

| Feature | What the user gets | Where in ActivitySmith | hqc |
|---|---|---|---|
| Sign-in without a key | an agent or the CLI signs in through the browser (OAuth), "Disconnect" on the site cuts it off | `mcp-server` § OAuth; `cli` § Sign in with your browser | not needed in hqc: the worker gives the agent hqc's MCP (`docs/SPEC.md:5218`) |
| A setup prompt | "Set up ActivitySmith… Follow agent-setup.md" — the agent adds the server and checks that the phone is paired itself | `agent-setup.md` | not needed in hqc: the agent already works inside hqc |
| An agent creates a key for CI | `create_api_key` with the Manage API keys right; the key goes straight into a secret store (`keys create --raw \| gh secret set`) | `mcp-server` § Manage API keys; `cli` § Create an API key from the CLI | **no** |

## Not checked

- The hqc app for iOS: whether it takes down the notification of an answered request, whether it
  puts a number on the icon. Its code is not in the repository.
- Whether a Web Push notification that replaced an earlier one by tag arrives quietly: `renotify`
  is not set (`sw.js:46-54`), the rest is up to the browser.
- ActivitySmith was not run: everything about it is from the docs and the site's pages.
