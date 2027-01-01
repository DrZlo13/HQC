# hqc — how to set it up yourself (iteration 1)

For whoever installs hqc on their own machines: the hub in a home DMZ behind Cloudflare Tunnel,
a worker on a Mac, the client in a phone browser. Architecture and protocol are in `docs/SPEC.md`
(§2, §5, §6, §20); this file covers operations only. Every command, variable and config field
below comes from the code (`crates/hqc-hub/src/config.rs`, `crates/hqc-worker/src/config.rs`,
`crates/hqc-worker/src/main.rs`); anything not here does not exist in iteration 1.

Diagram:

```
phone / browser ──HTTPS──> Cloudflare (Access) ──Tunnel──> cloudflared ──> hqc-hub :8080 ──> Postgres
                                                                             ^
home-mac: hqc-worker run ──HTTPS/WSS /worker/* (no Access, worker token)─────┘
          └─ claude -p, codex app-server, ACP agents (signed in on this machine)
```

## 0. Build

You need Rust stable (the version is pinned in `rust-toolchain.toml`, `rustup` installs it
itself) and Node.js 20.19+ to build the client (22+ for its tests). You do not need to build the
hub for the DMZ: there is a ready Docker image with the client inside (§1.8).

```sh
git clone <repo> hqc && cd hqc
cargo build --release -p hqc-hub -p hqc-worker   # target/release/hqc-hub, target/release/hqc-worker
target/release/hqc-hub --version                  # hqc-hub 0.1.0
target/release/hqc-worker --version               # hqc-worker 0.1.0
cd client && npm ci && npm run build              # client/dist
```

Build the hub on the OS and architecture it will run on (for a Linux DMZ host, on that host or
in CI; CI builds the Docker image, §1.8), the worker on the Mac. The binaries are self-contained:
the Postgres client is built in, and so is the worker's SQLite outbox.

## 0.1 Local development without Cloudflare

`tools/dev.sh up` builds the hub and the worker in the dev profile, starts the hub in dev mode on
`127.0.0.1:8080` (database `hqc_dev`, user `dev@local`, client from `client/dist`),
on the first run enrolls the worker with a separate `HQC_HOME` in `tmp/dev/home` and starts
it, and once the worker is online adds, over REST, a workspace with the repository path
(`DEV_WORKSPACE`, inside `allowed_roots` = `DEV_ROOTS`) to the personal project of `dev@local` if it
is not there yet; other workspaces are added in the client. `down`, `restart`, `status`,
`logs`, `reset` do what they say. State persists between runs. From another machine, open the hub
through an ssh tunnel: `ssh -N -L 8080:127.0.0.1:8080 <user>@<host>`, then `http://127.0.0.1:8080`.
The hub listens on loopback only, and in dev mode this is mandatory (§6). The worker runs
`claude`, so `up` must be run from a session with an unlocked Keychain (§2.3).

## 1. Hub in the DMZ

### 1.1 Postgres

The hub works with Postgres 17 (verified). Since migration `0016` (T33, search) it needs the
`pg_trgm` extension: it ships with Postgres (contrib, in the Debian/Ubuntu `postgresql`
package, Homebrew and the `postgres` image) and is trusted, so the migration creates it as the
database owner (`hqc` below); no superuser step. The connection
has no TLS (sqlx is built without TLS), so the database must be on the same host as the hub
(or in a trusted network, without `sslmode=require` in the connection string).

```sh
# Linux (Debian/Ubuntu), as an administrator:
sudo -u postgres createuser --pwprompt hqc
sudo -u postgres createdb -O hqc hqc
# macOS + Homebrew:
brew install postgresql@17 && brew services start postgresql@17
createdb hqc
```

**Migrations** are applied automatically on every hub start (embedded in the binary from
`crates/hqc-hub/migrations`, table `_sqlx_migrations`). There is no separate command;
`sqlx-cli` is not needed. Before upgrading the hub, back up: `pg_dump -Fc hqc > hqc-$(date +%F).dump`.

Upgrading to SPEC 0.370 (no provider allowlist on workers): upgrade the workers before the hub,
or together with it. The new hub gives a provider session only to a worker that runs any
provider; an older worker gets `422 provider_not_allowed` ("too old to run a model provider")
for a new provider session, a switch to a provider, a room agent on one, `hqc_spawn` onto it and
a move to it. A provider session it already had was allowed by its `worker.toml` when it was
made, and keeps running there as before.

### 1.2 Hub environment variables

The hub is configured by environment variables only; it takes a single command-line argument,
`--version`. An empty value counts as unset.

| variable | required | what it is |
|---|---|---|
| `HQC_DATABASE_URL` | yes | Postgres connection string, e.g. `postgresql://hqc:<password>@127.0.0.1/hqc` |
| `HQC_HUB_LISTEN` | no, `127.0.0.1:8080` | HTTP address and port. The hub listens only on the interface `cloudflared` connects to (§20); with the tunnel on the same host, loopback. In the Docker image it is `0.0.0.0:8080` inside the container, and the port is not published (§1.8) |
| `HQC_ACCESS_TEAM_DOMAIN` | yes (without `HQC_DEV` or `HQC_OIDC_*`) | Cloudflare Zero Trust team domain, `<team>.cloudflareaccess.com` (`https://` and `/` are allowed; the hub strips them). From it the hub derives the issuer `https://<team>.cloudflareaccess.com` and the JWKS `https://<team>.cloudflareaccess.com/cdn-cgi/access/certs` |
| `HQC_ACCESS_AUD` | yes (without `HQC_DEV` or `HQC_OIDC_*`) | Application Audience (AUD) tag of the hub's Access application; the hub checks `aud` in the `Cf-Access-Jwt-Assertion` JWT |
| `HQC_OIDC_ISSUER` | instead of `HQC_ACCESS_*` | OIDC mode (SPEC §6), for a hub behind a reverse proxy that signs people in with an OIDC provider: the exact `iss` of the provider's ID tokens, e.g. `https://auth.example.com/realms/<realm>` for Keycloak; `https://`, `http://` only to a loopback host. Set together with the three below, or none of them; OIDC mode also requires `HQC_CLIENT_IP_HEADER`; with `HQC_ACCESS_*` or `HQC_DEV=1` the hub does not start. The hub reads the token from `Authorization: Bearer` on `/api/*` and `/api/ws`; the proxy must renew it before it expires (oauth2-proxy `--set-authorization-header` with `--cookie-refresh` shorter than the token lifetime, e.g. `4m` against Keycloak's default 5-minute Access Token Lifespan), otherwise `/api/*` answers `401` a few minutes after sign-in |
| `HQC_OIDC_AUD` | with `HQC_OIDC_ISSUER` | the expected `aud` of the ID token: the client id the proxy signs in with |
| `HQC_OIDC_JWKS_URL` | with `HQC_OIDC_ISSUER` | the provider's JWKS, e.g. `https://auth.example.com/realms/<realm>/protocol/openid-connect/certs` for Keycloak; no discovery. `https://`, `http://` only to a loopback host: over plain http anyone on the way can replace the signing keys |
| `HQC_OIDC_ALLOWED_EMAILS` | with `HQC_OIDC_ISSUER` | comma-separated emails of the people the hub lets in, e.g. `you@example.com`, compared case-insensitively. Any other account of the realm with an ID token for the client gets `401` and no hub user, whichever way the token reaches the hub. Empty, and the hub does not start |
| `HQC_VAPID_PRIVATE` | no | VAPID private key for Web Push: a 32-byte P-256 scalar, base64url without `=` (§1.5). Set together with `HQC_VAPID_PUBLIC` or not at all; otherwise the hub does not start |
| `HQC_VAPID_PUBLIC` | no | VAPID public key: an uncompressed P-256 point (65 bytes), base64url without `=`. Served by `GET /api/push/vapid`. Without the key pair push is off, and the client says "VAPID keys are not configured on the hub" |
| `HQC_VAPID_SUBJECT` | no, `mailto:hqc@localhost` | `sub` in the VAPID signature: `mailto:` or `https:`. Set a real address: push services (Apple especially) may reject signatures with a made-up one |
| `HQC_NATIVE_SIGN_IN` | no | `1`: the sign-in of a native client through the system browser, `/api/native/login` and `/worker/native/token` (§1.10, SPEC §6). Off by default: the exchange hands the app the credential of the front proxy |
| `HQC_SESSION_TITLES` | no, on | `0`: the hub asks no worker to make up a session's title; a session its agent does not rename gets the first line of its first message (§2.2, SPEC §3 Session) |
| `HQC_AGENT_API` | no | `1`: an agent calls the hub's own REST API, the one the web client uses, as its session's owner, with the `hqc_api` tool (SPEC §7, §20). Reads at once; changes of the owner's sessions, projects, folders and schedules by the session's permission mode, in Ask with a card; adding a folder, enrolling a worker and the owner's MCP servers always with a card. Off by default |
| `HQC_APNS_RELAY_URL` | no | a hub that sends Apple push to native clients for this one, e.g. `https://iospush.hqc.one` (§1.10); `https://`, `http://` only to a loopback host. With `HQC_APNS_KEY*` the hub does not start |
| `HQC_APNS_KEY`, `HQC_APNS_KEY_FILE`, `HQC_APNS_KEY_ID`, `HQC_APNS_TEAM_ID`, `HQC_APNS_TOPIC` | no | the hub's own APNs key (§1.10): the `.p8` PEM (`HQC_APNS_KEY`, `\n` for line breaks) or a file with it, its key id, the team id and the app's bundle id; all or none, otherwise the hub does not start |
| `HQC_FCM_CREDENTIALS_FILE`, `HQC_FCM_CREDENTIALS` | no | the JSON key of a Google service account of the Android app's Firebase project (§1.10): a file with it or the JSON itself, not both; the hub sends notices to the Android app over FCM |
| `HQC_APNS_RELAY` | no | `1`: with its own key, the hub also relays other hubs' Apple push at `/worker/push/relay` (§1.10); without the key the hub does not start |
| `HQC_CLIENT_DIR` | no | directory of the built client (`client/dist`). If set, the hub serves the client at `/` on the same domain; without an `index.html` in it the hub does not start. If unset, the hub serves only `/api/*`, `/worker/*` and `/health` |
| `HQC_DEV` | no | `1`: dev mode **without Access**; all `/api/*` requests come from `HQC_DEV_USER`. For local development only: the hub refuses to start if any `HQC_ACCESS_*` is also set or `HQC_HUB_LISTEN` is not loopback (`127.0.0.0/8`, `[::1]`, `localhost`). Do not use in the DMZ |
| `HQC_DEV_USER` | with `HQC_DEV=1` | email of the dev-mode user; without `HQC_DEV=1` it is ignored with a warning |
| `HQC_ARTIFACT_DIR` | no, `artifacts` (in the Docker image `/var/lib/hqc/artifacts`) | artifact storage directory (SPEC §12): files by sha256, `<dir>/<first 2 chars>/<sha256>`, and `tmp/` for uploads. The hub creates it on start and does not start if it cannot. Back it up together with the database (SPEC §20). In a container it must be a volume: otherwise the hub logs `is in the container's own layer, not a volume` at start, and the files go with the next deploy Unused artifacts are removed by a daily cleanup (`HQC_ARTIFACT_RETENTION_DAYS`) |
| `HQC_ARTIFACT_RETENTION_DAYS` | no, `30` | artifact cleanup (SPEC §12, T21): once a day (and right after start) the hub deletes artifact records that no event references and that have not been uploaded or attached to an input for this many days; the file is deleted from disk once no records for its sha256 remain. Whole days; `0` means never delete |
| `HQC_ARTIFACT_PUBLIC_BASE` | no | origin of a separate artifact domain, `https://artifacts.<hub domain>` without a path (`http://` only for loopback). Signed links point there, and HTML is rendered in an iframe only from there; the hub adds this origin to `img-src`/`media-src`/`frame-src`/`connect-src` of its CSP, and on this host serves only `/artifacts/*` (everything else is `404`). The domain is the same tunnel to the same hub, **outside** Access (§1.6). If unset, links are relative, on the hub's domain (behind Access), and HTML can only be downloaded |
| `HQC_ARTIFACT_KEY` | no | HMAC key for signed links, at least 32 characters (`openssl rand -hex 32`). If unset, a random one per run: links from the previous run stop working, and the client just requests new ones. Needed only if links must survive a restart |
| `HQC_PUBLISH_BASE` | no | origin of the publication domain (SPEC §12): pages and files an agent publishes with `hqc_publish` are served there by a public link, `https://<host>` without a path (`http://` only for loopback). Recommended: a registrable domain of its own (e.g. `pages.example.net` for a hub at `hqc.example.com`, not a subdomain of the hub's), so that published pages are another site than the hub for the browser. Neither the artifact domain nor an origin of `HQC_PUBLIC_ORIGINS`, otherwise the hub does not start. The proxy sends it to the same hub **outside** Access and the sign-in (§1.6, §1.9); on this host the hub serves only published files and `/health`. If unset, `hqc_publish` answers that publishing is not set up |
| `HQC_PUBLIC_ORIGINS` | no | comma-separated origins browsers open the hub at: `https://hqc.example.com`. When set, `Origin` on `/api/*` (WebSocket and writes) is checked against this list instead of the request's `Host`. Needed if a proxy in front of the hub rewrites `Host` to the container name (Caddy with `header_up Host`, cloudflared with `httpHostHeader`) and does not set `X-Forwarded-Host`; the symptom is `WebSocket connection to wss://…/api/ws failed` in the browser and `Origin does not match the hub's host` in the hub log |
| `HQC_CLIENT_IP_HEADER` | in OIDC mode | the header a reverse proxy in front of the hub puts the client's address in, from the TCP peer, e.g. `X-Real-Ip` for Traefik (§1.9). When set, the per-address limits on `/worker/*` (SPEC §20) take the address from this header (the TCP peer when it is absent), and the hub reads neither `CF-Connecting-IP` nor `CF-IPCountry` (the country on the enrollment screen). If unset: `CF-Connecting-IP` (Cloudflare Tunnel, §1.6), otherwise the TCP peer; in OIDC mode the hub then does not start |
| `HQC_TURN_WATCHDOG_S` | no, `900` | turn watchdog (SPEC §17.3), whole seconds: if a session is `running` and the worker has sent no event for it (including `agent.delta`) for longer than this, the hub closes the turn with `system turn_lost` "no events for N s", and the session stays in `error` until the next input. Waiting for an answer to approval/clarify and the worker being offline do not count. `0` turns it off |
| `HQC_MIRROR_SESSIONS_PER_DAY` | no, `200` | sessions the mirror may import from one worker's Claude Code transcripts in 24 h (SPEC §9.1, §20), a whole number; over it the worker reads the transcript again an hour later, and `0` imports no new transcript (known ones go on). Raise it to import the history of many folders at once |
| `HQC_ASK_TIMEOUT_S` | no, `600` | how long an `hqc_ask` waits for another session's answer (SPEC §7.1, §20), whole seconds from 1; it cannot be off, and a larger `timeout_s` of a call is cut to it. The worker also sets Claude Code's tool timeout for the MCP servers other than hqc's own to this plus a minute. A call that waits for the owner has no such limit |
| `HQC_PEER_BUFFER_MESSAGES` | no, `50` | messages from other sessions that wait unread in one session's send buffer (SPEC §7.1, §20); a whole number from 1, or `0` or `off` for no limit; the oldest beyond it are dropped with `system peer_evicted` |
| `HQC_PEER_BUFFER_KB` | no, `64` | the same buffer in KiB of the messages' texts (SPEC §7.1, §20); a whole number from 1, or `0` or `off` for no limit |
| `HQC_SCHEDULE_MIN_INTERVAL_MIN` | no, `5` | the shortest gap between two runs of a schedule's or a trigger's `cron` (SPEC §16, §20), whole minutes from 1; `0` or `off` for no minimum; a pattern with closer runs is refused |
| `HQC_SCHEDULES_PER_OWNER` | no, `100` | schedules of one owner that may still run, paused ones included (SPEC §16, §20); a whole number from 1, or `0` or `off` for no limit; over it a new one, or a finished one given a new time, is refused |
| `HQC_LIST_SESSIONS_MAX` | no, `200` | sessions one `hqc_list_sessions` returns, the most recently active first (SPEC §7, §20); a whole number from 1, or `0` or `off` for no limit; the answer says `truncated: true` when it left sessions out. With `off` the answer is still bounded by the reply line of the worker's MCP server (about 1 MiB), so a very long list is cut there |
| `HQC_ARTIFACT_MAX_MB` | no, `100` | the largest artifact in MB, 10^6 bytes (SPEC §12, §20): an upload by a person or by a worker's agent (`hqc_attach`, `hqc_publish`), and a download by a worker; a whole number from 1, or `0` or `off` for no limit; a published archive is still cut at 4 GiB − 1 byte, the size a plain zip holds (the hub reads no zip64), and an upload of a worker's agent is also bounded by `HQC_WORKER_UPLOAD_MB_PER_HOUR`. A proxy in front of the hub (a Cloudflare Tunnel cuts bodies at about 100 MB) may cut uploads whatever this is. The hub sends it to workers in `session.start`, and a worker takes the new value at the session's next start; a worker older than 0.373 keeps 100 |
| `HQC_INPUT_FILES_MAX_MB` | no, `500` | the most MB, 10^6 bytes, of attached files a worker downloads for one input, the files of its buffered messages and of an `hqc_ask` reply counted in (SPEC §20); a whole number from 1, or `0` or `off` for no limit. Sent to workers in `session.start` like `HQC_ARTIFACT_MAX_MB`; only a worker checks it |
| `HQC_WORKER_UPLOAD_MB_PER_HOUR` | no, `2000` | MB, 10^6 bytes, one worker uploads with `PUT /worker/artifacts` in an hour, sliding (SPEC §20); a whole number from 1, or `0` or `off` for no limit; over it `429 upload_limit`, and the agent's tool gets `limit_exceeded`; a file announced as larger than the whole hour's budget gets `413 too_large` naming it, as waiting never helps |
| `HQC_PUBLISH_MAX_FILES` | no, `10000` | files in the folder an agent publishes with `hqc_publish` (SPEC §7, §20); a whole number from 1 to 65534, the entries a plain zip archive holds (the hub reads no zip64); `0` or `off` is 65534. The worker that packs the folder and the hub that opens the archive both check it; sent to workers in `session.start`; a worker older than SPEC 0.373 keeps 10 000 files and 500 MiB |
| `HQC_PUBLISH_MAX_MIB` | no, `500` | MiB, 2^20 bytes, of a published folder's files unpacked together (SPEC §7, §20); a whole number from 1, or `0` or `off` for no limit (an entry of 4 GiB − 1 byte or more, or an archive past that, is refused whatever it is). As `HQC_PUBLISH_MAX_FILES` |
| `HQC_MIRROR_SESSIONS_PER_WORKSPACE` | no, `2000` | sessions the mirror may import from the transcripts of one folder in all (SPEC §9.2, §20); a whole number from 1, or `0` or `off` for no limit; over it the event is dropped, with a warn in the hub's log |
| `HQC_MCP_CALLS_PER_SESSION_MIN` | no, `60` | calls one session makes a minute to the hub's tools (`hqc_*`) and the MCP servers the hub gives agents, together (SPEC §20), a whole number from 1; over it a call gets `limit_exceeded`. Raise it for an agent that reads or searches the history in bulk |
| `HQC_MCP_CALLS_PER_WORKER_MIN` | no, `300` | the same calls from all sessions of one worker a minute (SPEC §20), a whole number from 1; over it a call gets `limit_exceeded` |
| `HQC_SEARCHES_PER_OWNER_MIN` | no, `30` | searches one user makes a minute, the client's search page and `hqc_search_history` of their agents together (SPEC §15, §20), a whole number from 1; over it `429 search_limit` / `limit_exceeded`. Fuzzy searches stay at 10 a minute within it |
| `HQC_SEARCH_CONCURRENCY` | no, `4` | searches running at once on the hub, of all users (SPEC §15, §20), a whole number from 1; over it `503 busy` / `unavailable`. Each search holds one of the hub's 16 database connections for its whole length, up to 5 s for each of its statements, so keep it well below 16 |
| `HQC_LIMIT_NOTICE_PERCENT` | no, `70` | from which share of a usage window (5-hour or weekly) of a worker's Claude Code account the chat shows the bar "You've used 82% of your weekly limit" above the input (SPEC §6), a whole number from 0 to 100; `0` shows no bar at all, "You've hit your … limit" included. The "More" menu of the chat shows the limits whatever it is |
| `HQC_ASR_URL` | no | `ws://` or `wss://` URL of a speech recognizer, used as it is, path and query included: with it the message field has a microphone button (SPEC §6, voice input). Unset: no voice input. The hub speaks to it the OpenAI Realtime transcription protocol in one of two dialects, told by the recognizer's first event: the OpenAI dialect — OpenAI itself (`wss://api.openai.com/v1/realtime?intent=transcription`, with `HQC_ASR_MODEL` and `HQC_ASR_KEY`) and servers that copy its naming, such as a GigaAM recognizer run beside the hub — or the vLLM dialect (`HQC_ASR_MODEL`, `HQC_ASR_SAMPLE_RATE=16000`). The recognizer sees the audio of every user |
| `HQC_ASR_SAMPLE_RATE` | no, `24000` | the PCM rate, in Hz, the recognizer expects, from 8000 to 48000; the client resamples the microphone to it |
| `HQC_ASR_MODEL` | no | the transcription model the hub names to the recognizer: `session.audio.input.transcription.model` in the OpenAI dialect, the top-level `model` of `session.update` in the vLLM dialect (which refuses audio without it). For OpenAI, `gpt-live-transcribe`: by OpenAI's guide it returns words as the speech arrives; with another OpenAI model the words may come only after the dictation is stopped (not checked) |
| `HQC_ASR_KEY` | no | the key of the recognizer, sent as `Authorization: Bearer` on the handshake, for every user of the hub; never logged or shown by the hub, but the WebSocket library prints the handshake with it at `TRACE`, so do not run with `RUST_LOG=trace`; keep it in the stack's secrets, not in the URL |
| `HQC_MCP_KEY` | no | 32 random bytes, base64 or 64 hex digits (`openssl rand -base64 32`): the key the headers (tokens) of the owners' remote MCP servers are sealed with in the database (SPEC 0.235). Without it the hub keeps no MCP server that needs a header (`422 mcp_key_missing`); with another key the stored headers cannot be read and must be set again. Keep it out of the database backups |
| `RUST_LOG` | no, `info` | log level (`tracing`), e.g. `hqc_hub=debug` |

There is no master key for `api_keys` (§3, §20) in iteration 1: user keys are not stored.

The hub needs outbound HTTPS: to `<team>.cloudflareaccess.com` (JWKS) and to browser push
services (`fcm.googleapis.com`, `web.push.apple.com`, `updates.push.services.mozilla.com`
etc.); for the usage page also to `raw.githubusercontent.com`, the table of model prices (SPEC §6
`GET /api/usage`).

Check after start: `curl http://127.0.0.1:8080/health` → `ok`; in the log
`hqc-hub listening addr=… protocol=1`.

### 1.3 systemd (Linux)

Without Docker; with Docker, see §1.8.

`/etc/hqc/hub.env` (mode `0600`, owner `root`; the file holds the database password and the VAPID key):

```sh
HQC_DATABASE_URL=postgresql://hqc:<password>@127.0.0.1/hqc
HQC_HUB_LISTEN=127.0.0.1:8080
HQC_ACCESS_TEAM_DOMAIN=<team>.cloudflareaccess.com
HQC_ACCESS_AUD=<AUD tag>
HQC_VAPID_PRIVATE=<base64url>
HQC_VAPID_PUBLIC=<base64url>
HQC_VAPID_SUBJECT=mailto:<you>@<domain>
HQC_CLIENT_DIR=/opt/hqc/client
RUST_LOG=info
```

`/etc/systemd/system/hqc-hub.service`:

```ini
[Unit]
Description=hqc hub
After=network-online.target postgresql.service
Wants=network-online.target
Requires=postgresql.service

[Service]
User=hqc
Group=hqc
EnvironmentFile=/etc/hqc/hub.env
ExecStart=/usr/local/bin/hqc-hub
Restart=on-failure
RestartSec=5
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
```

```sh
sudo useradd --system --no-create-home hqc
sudo install -m 0755 target/release/hqc-hub /usr/local/bin/
sudo mkdir -p /opt/hqc && sudo cp -r client/dist /opt/hqc/client
sudo systemctl daemon-reload && sudo systemctl enable --now hqc-hub
journalctl -u hqc-hub -f            # logs (the hub writes to stdout)
```

The hub reads the client files on every request: a new `client/dist` build in
`HQC_CLIENT_DIR` is picked up without a restart.

### 1.4 launchd (if the hub is on a Mac)

`/Library/LaunchDaemons/local.hqc.hub.plist` (owner `root:wheel`, mode `0600`: it contains
secrets); `UserName` is the unprivileged user the hub runs as:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>local.hqc.hub</string>
  <key>UserName</key><string>hqc</string>
  <key>ProgramArguments</key>
  <array><string>/usr/local/bin/hqc-hub</string></array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>HQC_DATABASE_URL</key><string>postgresql://hqc:PASSWORD@127.0.0.1/hqc</string>
    <key>HQC_HUB_LISTEN</key><string>127.0.0.1:8080</string>
    <key>HQC_ACCESS_TEAM_DOMAIN</key><string>TEAM.cloudflareaccess.com</string>
    <key>HQC_ACCESS_AUD</key><string>AUD_TAG</string>
    <key>HQC_VAPID_PRIVATE</key><string>BASE64URL</string>
    <key>HQC_VAPID_PUBLIC</key><string>BASE64URL</string>
    <key>HQC_VAPID_SUBJECT</key><string>mailto:you@example.com</string>
    <key>HQC_CLIENT_DIR</key><string>/usr/local/share/hqc/client</string>
    <key>RUST_LOG</key><string>info</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>10</integer>
  <key>StandardOutPath</key><string>/usr/local/var/log/hqc-hub.log</string>
  <key>StandardErrorPath</key><string>/usr/local/var/log/hqc-hub.log</string>
</dict>
</plist>
```

```sh
sudo launchctl bootstrap system /Library/LaunchDaemons/local.hqc.hub.plist
sudo launchctl kickstart -k system/local.hqc.hub     # restart
sudo launchctl bootout system/local.hqc.hub          # stop
```

The log directory must exist and be writable by the `hqc` user.

### 1.5 VAPID keys

You need a P-256 pair in "raw" form, base64url without `=`. With `openssl` (this is also how
`tools/e2e-local.sh` makes them; the hub accepts such keys):

```sh
openssl ecparam -name prime256v1 -genkey -noout -out vapid.pem
b64url() { openssl base64 -A | tr '+/' '-_' | tr -d '='; }
echo "HQC_VAPID_PRIVATE=$(openssl ec -in vapid.pem -outform DER 2>/dev/null | tail -c +8 | head -c 32 | b64url)"
echo "HQC_VAPID_PUBLIC=$(openssl ec -in vapid.pem -pubout -outform DER 2>/dev/null | tail -c 65 | b64url)"
```

Generate the keys once. Changing the keys invalidates all existing subscriptions: on every
device you will have to press "Subscribe to notifications" again. `vapid.pem` can be deleted
once the values are in `hub.env`.

### 1.6 Cloudflare Tunnel and Access

The hub is published under one name, e.g. `hqc.example.com`. People (`/`, `/api/*`,
including the WebSocket `/api/ws`) come in only through Access; workers (`/worker/*`) without
Access, let in by the worker token (§6, §20).

**Tunnel.** `cloudflared tunnel login`, `cloudflared tunnel create hqc`,
`cloudflared tunnel route dns hqc hqc.example.com`. Config `/etc/cloudflared/config.yml`
(two routes to the same hub; the split into "with Access" and "without Access" is done by the
Access applications below; the `/worker/` route is separated explicitly to make it visible and
so it can be pointed at a separate port if you want):

```yaml
tunnel: <tunnel UUID>
credentials-file: /etc/cloudflared/<tunnel UUID>.json
ingress:
  - hostname: hqc.example.com
    path: ^/worker/
    service: http://127.0.0.1:8080
  - hostname: hqc.example.com
    service: http://127.0.0.1:8080
  - service: http_status:404
```

`sudo cloudflared service install` installs it as a service (systemd or launchd). Hub in Docker
(§1.8): `service: http://hqc-hub:8080` for cloudflared in the same Docker network. The tunnel
passes WebSocket with no extra settings; long-lived connections are kept up by the hub and
worker heartbeat (20 s) and by reconnecting.

**Access** (Zero Trust → Access → Applications): two self-hosted applications on the same
domain:

1. `hqc`: domain `hqc.example.com`, empty path (the whole site). An **Allow** policy for your
   emails (or a group). Session Duration: long (e.g. 1 month); otherwise the PWA installed on
   the phone will often open on the login page.
2. `hqc-worker`: domain `hqc.example.com`, path `worker`. A **Bypass** policy, Include:
   Everyone. The more specific path wins, so `/worker/*` bypasses Access.

**Cookie of the `hqc` application** (Applications → `hqc` → Configure → Settings → Cookie
settings): **SameSite = Lax**, **HttpOnly** on, **Binding Cookie** off: with it Cloudflare does not pass WebSocket through Access (verified 2026-10-23). By
default the `CF_Authorization` cookie is sent with `SameSite=None`, and a foreign page in the
browser of someone logged in to hqc can open `wss://hqc.example.com/api/ws` with that cookie. The
hub itself rejects WebSocket and write requests with a foreign `Origin` (SPEC §20); Lax is the
second line of defence. After the change, check that the PWA installed on the phone opens
without logging in again.

**Rate limiting on `/worker/*`** (Security → WAF → Rate limiting rules, on the domain's zone):
a rule "URI Path starts with `/worker/`", characteristic IP, e.g. 60 requests per
10 seconds → Block for 1 minute; a separate, stricter one for `/worker/enroll` (e.g. 10 per
minute). The hub itself also rate-limits `/worker/*` by `CF-Connecting-IP` (SPEC §20); the
Cloudflare rule cuts off a flood before it reaches the tunnel and the database. Leave URL
normalization (Rules → Settings → Normalize incoming URLs) on: the Bypass for `/worker/`
must not be reachable with paths like `/worker/../api/me`.

**Trigger URLs** (`POST /worker/hook/{token}`, SPEC §16): every hub exposes this path, and it is
public by design: it lies under `/worker/`, which the sign-in proxies let through (the Access
Bypass above, the worker router of §1.9 without the middleware), and the token in it is its
only key. The token is `hqct_` and 43 base64url characters (256 bits); the hub keeps only its
SHA-256, and the URL itself is in the history of the session that made it. The hub limits it
per address, 60 calls a minute, with bad tokens in a bucket of their own so that a stale URL
does not lock out a worker behind the same address, and to 4 lookups at once hub-wide (SPEC
§20). The rate-limiting rule on `/worker/` above covers it too. The owner revokes a leaked URL,
or replaces it with a new one, with the buttons of the session's "Armed:" row in the chat, or with
`DELETE /api/sessions/{id}/trigger` and `POST /api/sessions/{id}/trigger/url` (SPEC §6).

**Artifact domain** (optional, SPEC §12): a separate name, e.g.
`artifacts.hqc.example.com`: one more `hostname` in the tunnel's `ingress` to the same
`http://127.0.0.1:8080` and `cloudflared tunnel route dns hqc artifacts.hqc.example.com`.
Do **not** put Access on this name (or use Bypass, Everyone): access is granted by the link
signature with a 10-minute TTL. In the hub, `HQC_ARTIFACT_PUBLIC_BASE=https://artifacts.hqc.example.com` (§1.2):
only with it are HTML attachments shown in a sandboxed iframe; on this name the hub serves only
`/artifacts/*`. Everything works without a separate domain: links go to the hub's domain behind
Access, and HTML can only be downloaded.

**Publication domain** (optional, SPEC §12), for `hqc_publish`: a name of its own, best on a
registrable domain apart from the hub's (e.g. `pages.example.net`, a zone in the same Cloudflare
account): one more `hostname` in the tunnel's `ingress` to the same `http://127.0.0.1:8080` and
`cloudflared tunnel route dns hqc pages.example.net`. Do **not** put Access on this name (or use
Bypass, Everyone): a publication is public by design, its link is the only key, and its owner
unpublishes it in the chat, or deletes the session (or the project) that published it. In the
hub, `HQC_PUBLISH_BASE=https://pages.example.net` (§1.2); on this name the hub serves only
published files and `/health`. Without it the agent's `hqc_publish` is refused.

Where to get the values for the hub:
- `HQC_ACCESS_AUD`: Applications → `hqc` → Configure (Overview) → **Application Audience
  (AUD) Tag**. It is the tag of the `hqc` application specifically (not `hqc-worker`).
- `HQC_ACCESS_TEAM_DOMAIN`: Settings → Custom Pages (or Team domain in the general Zero Trust
  settings): `<team>.cloudflareaccess.com`.

Check from outside: `https://hqc.example.com/` shows the Access login screen, then the client;
`curl -i https://hqc.example.com/worker/enroll -X POST -H 'content-type: application/json'
-d '{}'` returns a hub response (a body parse error, `4xx`), not a redirect to the Access login.
A request to `/api/me` bypassing Access (without the `Cf-Access-Jwt-Assertion` header) is
rejected by the hub itself. The request body limit through the tunnel is ~100 MB (§20).

**Turn HTTP/3 off in the zone** (Network → HTTP/3 with QUIC → Off). Verified 2026-10-23:
Chrome, having opened the site over HTTP/3, sets up the WebSocket inside the same QUIC session
(extended CONNECT, RFC 9220), and the Cloudflare edge does not carry such a stream to the origin
and resets it without a response. Symptoms: in the console `WebSocket connection to wss://…/api/ws failed:`
with no code, in Network the `ws` entry has an empty Protocol and status "Finished", the Caddy and
hub logs show no requests to `/api/ws` at all, while Safari and the phone work and the worker is
connected over `/worker/ws`. To reproduce from the Chrome console: `new WebSocket('wss://<hub>/worker/ws')`
should give "Unexpected response code: 401" from the hub; over HTTP/3 it also fails with no code,
so Access is not the cause. Temporary check on a single computer:
`chrome://flags/#enable-quic` → Disabled. After HTTP/3 is turned off in the zone, Chrome may keep
using QUIC from its Alt-Svc cache for a few more minutes.

### 1.7 Serving the client

The client is the static files of `client/dist` after `npm run build`. It calls `/api` by a
relative path and routes with `#`, so it must live on the same domain as the API, behind the
same Access application. The simplest way is to have the hub serve it:
`HQC_CLIENT_DIR=/opt/hqc/client` (copy the contents of `client/dist` there). `index.html`,
`sw.js` and the manifest are served with `Cache-Control: no-cache`, `assets/*` files (hashed
names) as immutable. In the Docker image (§1.8) the client is already in `/opt/hqc/client` and enabled.

### 1.8 Hub in Docker

Instead of §1.3: the ready image `ghcr.io/drzlo13/hqc-hub` (linux/amd64; Dockerfile at the
repository root). Nothing is built on the server, only `docker compose pull`. The image is
built by the `.github/workflows/image.yml` workflow, only after a green `ci` on the same commit.

**Tags.**

| tag | when it appears | what for |
|---|---|---|
| `sha-<7 chars of the commit>` | every build | deployment: immutable; to roll back, use the previous `sha-…` |
| `master` | every green push to `master` | floating, "latest master"; do not use in a production compose |
| `X.Y.Z`, `X.Y`, `latest` | tag `vX.Y.Z` (the version must match `workspace.package.version` in `Cargo.toml`) | releases; `vX.Y.Z-rc.N` produces only `X.Y.Z-rc.N` and `sha-…` |

In compose, use a specific `sha-…` or `X.Y.Z`. The version in the image is shown by
`docker run --rm ghcr.io/drzlo13/hqc-hub:<tag> --version` (`hqc-hub 0.1.0`), the commit by the
label `org.opencontainers.image.revision` (`docker image inspect`). The package is public: `pull`
needs no login. If the package is private: `docker login ghcr.io -u <github-login>` with a
classic PAT with only `read:packages`.

**What is in the image.** `/usr/local/bin/hqc-hub` (`ENTRYPOINT`, no arguments needed), the
client in `/opt/hqc/client`, user `hqc` (uid/gid 10001), port 8080, and from packages
`ca-certificates` and `libssl3t64`. Defaults (§1.2; override them in env):

| variable | value in the image |
|---|---|
| `HQC_HUB_LISTEN` | `0.0.0.0:8080` |
| `HQC_CLIENT_DIR` | `/opt/hqc/client` |
| `RUST_LOG` | `info` |
| `NO_COLOR` | `1`: logs without ANSI colours |

You must set: `HQC_DATABASE_URL`, `HQC_ACCESS_TEAM_DOMAIN`, `HQC_ACCESS_AUD` (or the four
`HQC_OIDC_*` and `HQC_CLIENT_IP_HEADER` instead of the last two, §1.9); for push,
`HQC_VAPID_PRIVATE`, `HQC_VAPID_PUBLIC`, `HQC_VAPID_SUBJECT` (§1.5). `HQC_DEV` does not work
in the container and is not needed: with `0.0.0.0` the hub refuses to start in dev mode.

**State.** The hub keeps everything in Postgres; it writes nothing to the container's disk (the
image root can be mounted read-only, `/tmp` is not needed), logs go to stdout. Only the database
needs a volume.

**`0.0.0.0:8080` is safe only as long as the port is not published.** Inside the container
this is the compose network's interface, not the host's; Access (§1.6) protects only what comes
through the tunnel. That is why `hqc-hub` has no `ports:`: `cloudflared` or Caddy reach it by
the name `hqc-hub:8080` in the same network. If they run on the host rather than in a container,
publish on loopback only: `ports: ["127.0.0.1:8080:8080"]`, never `8080:8080` (Docker opens
such a port on all interfaces, bypassing the host's ufw/nftables).

`/srv/hqc/compose.yml`:

```yaml
services:
  hqc-db:
    image: postgres:17
    restart: unless-stopped
    env_file: ./db.env
    volumes:
      - hqc-db:/var/lib/postgresql/data
    healthcheck:
      test: ["CMD", "pg_isready", "-U", "hqc", "-d", "hqc"]
      interval: 5s
      timeout: 5s
      retries: 10

  hqc-hub:
    image: ghcr.io/drzlo13/hqc-hub:sha-<commit>   # or X.Y.Z
    restart: unless-stopped
    depends_on:
      hqc-db:
        condition: service_healthy
    env_file: ./hub.env
    read_only: true
    volumes:
      # Artifact storage (the image's HQC_ARTIFACT_DIR); back it up together with the database.
      - hqc-artifacts:/var/lib/hqc/artifacts
    # no ports: the hub is reachable only through cloudflared/Caddy in this same network
    networks: [default, edge]

volumes:
  hqc-db:
  hqc-artifacts:

networks:
  # Shared network with cloudflared/Caddy from their compose project: docker network create edge.
  # If they are defined in this same compose.yml, remove edge and keep default.
  edge:
    external: true
```

`/srv/hqc/db.env` and `/srv/hqc/hub.env`: mode `0600`, keep them out of git; the password is
the same in both (`openssl rand -hex 24`; hex so it needs no escaping in the URL):

```sh
# db.env
POSTGRES_USER=hqc
POSTGRES_DB=hqc
POSTGRES_PASSWORD=<password>
```

```sh
# hub.env
HQC_DATABASE_URL=postgresql://hqc:<password>@hqc-db/hqc
HQC_ACCESS_TEAM_DOMAIN=<team>.cloudflareaccess.com
HQC_ACCESS_AUD=<AUD tag>
HQC_VAPID_PRIVATE=<base64url>
HQC_VAPID_PUBLIC=<base64url>
HQC_VAPID_SUBJECT=mailto:<you>@<domain>
```

**Check that `hqc-hub` and `hqc-db` have no `ports:` in `compose.yml`** (or only
`127.0.0.1:…`, see above). The hub trusts `CF-Connecting-IP` and `Cf-Access-Jwt-Assertion`
only because it can be reached only through the tunnel: a port open to the outside exposes
`/worker/*` and the static files without Cloudflare, and makes per-address limits spoofable.

The database is in the same compose network with no published port, so a connection without
TLS (§1.1) is acceptable here. `POSTGRES_*` take effect only on the first start on an empty
volume: to change the password later, run `ALTER ROLE hqc PASSWORD …` in the database and edit
both files.

In the tunnel (§1.6), use `http://hqc-hub:8080` instead of `http://127.0.0.1:8080` (cloudflared
in a container in the `edge` network); for Caddy, `reverse_proxy hqc-hub:8080`.

```sh
cd /srv/hqc
docker compose pull && docker compose up -d
docker compose logs -f hqc-hub       # wait for: hqc-hub listening addr=0.0.0.0:8080 protocol=1
docker compose exec hqc-db psql -U hqc -d hqc -c 'select version, description from _sqlx_migrations'
```

The image has no `HEALTHCHECK` (it has no `curl`); `GET /health` → `ok` is checked by the proxy
or by `curl` from a host that can see the hub. If the database is unreachable, the hub exits with
an error, and `restart: unless-stopped` restarts it.

**Upgrade.** Migrations are applied when the new container starts (§1.1), and there is no
migration rollback, so dump first:

```sh
cd /srv/hqc
docker compose exec -T hqc-db pg_dump -U hqc -Fc hqc > backup/hqc-$(date +%F-%H%M).dump
# in compose.yml: image: ghcr.io/drzlo13/hqc-hub:<new tag>
docker compose pull hqc-hub
docker compose up -d hqc-hub
docker compose logs --since 5m hqc-hub
```

Rollback: the previous tag in `compose.yml` and `up -d`. If the new version has already applied
a migration, the old hub may fail to start on that database; then restore the dump:
`docker compose stop hqc-hub`,
`docker compose exec -T hqc-db pg_restore -U hqc -d hqc --clean --if-exists < backup/<file>.dump`,
then `up -d`. The Postgres major version is tied to the volume: `postgres:17` → `18` only
through `pg_dump`/`pg_restore` into a new volume, not by changing the tag.

To build the image yourself: `docker build -t hqc-hub --build-arg REVISION=$(git rev-parse HEAD) .`
at the repository root (on a machine with the same architecture as the server, or with
`--platform linux/amd64`); without the argument the client shows commit `unknown`.

### 1.9 Behind Traefik with oauth2-proxy and Keycloak

Instead of Cloudflare Tunnel and Access (§1.6): Traefik sends every request for the site through
a forwardAuth middleware to oauth2-proxy, which signs people in with Keycloak and hands the hub
the ID token as `Authorization: Bearer`; the hub runs in OIDC mode (§1.2) and verifies the token
itself. Workers keep their own tokens: `/worker/*` has a router of its own without the
middleware. Only the emails of `HQC_OIDC_ALLOWED_EMAILS` get into the hub; any other account of
the realm gets `401`.

A hub user is bound to the `sub` of their first OIDC sign-in, and a token with the same email
and another `sub` gets `401`. When the account is recreated in the realm, or `HQC_OIDC_ISSUER`
changes, clear the binding in the hub's database — `UPDATE users SET oidc_sub = NULL WHERE
email = '<email>'`, for every user when the issuer changes; the next sign-in binds it again.

The realm the hub trusts has User registration off (Realm settings → Login): with it on, anyone
on the internet gets an account of the realm, and the hub's allow-list is then the only thing
between them and the hub.

The Keycloak client, in that realm:

- Client ID `hqc` (it is `HQC_OIDC_AUD`), Client authentication on, Standard flow only.
- Valid redirect URIs `https://hqc.example.com/oauth2/callback`, Web origins
  `https://hqc.example.com`.
- Advanced → Proof Key for Code Exchange Code Challenge Method: `S256`.
- `offline_access` among the client's optional scopes (it is there by default): with it the
  refresh token outlives the SSO session, and the phone stays signed in for the cookie's
  lifetime.
- The hub lets in only users whose email is verified (`email_verified` in the ID token, SPEC §6):
  tick Email verified on each user, or turn on Verify email in the realm. With
  `email_verified: false` oauth2-proxy itself refuses the sign-in at `/oauth2/callback` (`500`,
  `email in id_token … isn't verified` in its log); a token without the claim gets `403` from
  the hub.

The compose file of §1.8 with these changes: drop the `HQC_ACCESS_*` lines from `hub.env` (next
to `HQC_OIDC_*` the hub refuses to start), give the hub the environment and labels below, add
oauth2-proxy, and replace the `edge` network with `hqc-traefik`, a network only Traefik and
these containers are on, in the services and at the top level:

```yaml
  hqc-hub:
    # image, restart, depends_on, env_file and volumes as in §1.8; no ports
    environment:
      HQC_OIDC_ISSUER: https://auth.example.com/realms/<realm>
      HQC_OIDC_AUD: hqc
      HQC_OIDC_JWKS_URL: https://auth.example.com/realms/<realm>/protocol/openid-connect/certs
      HQC_OIDC_ALLOWED_EMAILS: you@example.com
      HQC_CLIENT_IP_HEADER: X-Real-Ip
      HQC_ARTIFACT_PUBLIC_BASE: https://artifacts.hqc.example.com
      HQC_PUBLISH_BASE: https://pages.example.net
    networks: [default, hqc-traefik]
    labels:
      traefik.enable: "true"
      traefik.docker.network: hqc-traefik
      # People: the whole site behind the sign-in.
      traefik.http.routers.hqc.rule: Host(`hqc.example.com`)
      traefik.http.routers.hqc.entrypoints: websecure
      traefik.http.routers.hqc.tls.certresolver: letsencrypt
      traefik.http.routers.hqc.middlewares: hqc-hsts,hqc-auth
      traefik.http.routers.hqc.service: hqc-hub
      # Workers: their own token, no sign-in (the longer rule wins over the one above).
      traefik.http.routers.hqc-worker.rule: Host(`hqc.example.com`) && PathPrefix(`/worker/`)
      traefik.http.routers.hqc-worker.entrypoints: websecure
      traefik.http.routers.hqc-worker.tls.certresolver: letsencrypt
      traefik.http.routers.hqc-worker.middlewares: hqc-hsts
      traefik.http.routers.hqc-worker.service: hqc-hub
      # Artifact domain: public, signed links only (SPEC §12), no sign-in.
      traefik.http.routers.hqc-artifacts.rule: Host(`artifacts.hqc.example.com`)
      traefik.http.routers.hqc-artifacts.entrypoints: websecure
      traefik.http.routers.hqc-artifacts.tls.certresolver: letsencrypt
      traefik.http.routers.hqc-artifacts.middlewares: hqc-hsts
      traefik.http.routers.hqc-artifacts.service: hqc-hub
      # Publication domain: public, published files only (SPEC §12), no sign-in.
      traefik.http.routers.hqc-pages.rule: Host(`pages.example.net`)
      traefik.http.routers.hqc-pages.entrypoints: websecure
      traefik.http.routers.hqc-pages.tls.certresolver: letsencrypt
      traefik.http.routers.hqc-pages.middlewares: hqc-hsts
      traefik.http.routers.hqc-pages.service: hqc-hub
      # Plain http: a redirect to https for both names.
      traefik.http.routers.hqc-http.rule: Host(`hqc.example.com`) || Host(`artifacts.hqc.example.com`) || Host(`pages.example.net`)
      traefik.http.routers.hqc-http.entrypoints: web
      traefik.http.routers.hqc-http.middlewares: hqc-https
      traefik.http.routers.hqc-http.service: hqc-hub
      traefik.http.services.hqc-hub.loadbalancer.server.port: "8080"
      traefik.http.middlewares.hqc-https.redirectscheme.scheme: https
      traefik.http.middlewares.hqc-https.redirectscheme.permanent: "true"
      traefik.http.middlewares.hqc-hsts.headers.stsSeconds: "31536000"
      traefik.http.middlewares.hqc-auth.forwardauth.address: http://hqc-oauth2-proxy:4180/
      traefik.http.middlewares.hqc-auth.forwardauth.trustForwardHeader: "true"
      traefik.http.middlewares.hqc-auth.forwardauth.authResponseHeaders: Authorization
      traefik.http.middlewares.hqc-auth.forwardauth.addAuthCookiesToResponse: _oauth2_proxy,_oauth2_proxy_0,_oauth2_proxy_1,_oauth2_proxy_2

  hqc-oauth2-proxy:
    image: quay.io/oauth2-proxy/oauth2-proxy:v7.15.5
    restart: unless-stopped
    env_file: oauth2-proxy.env   # OAUTH2_PROXY_CLIENT_SECRET, OAUTH2_PROXY_COOKIE_SECRET
    environment:
      OAUTH2_PROXY_PROVIDER: keycloak-oidc
      OAUTH2_PROXY_OIDC_ISSUER_URL: https://auth.example.com/realms/<realm>
      OAUTH2_PROXY_CLIENT_ID: hqc
      OAUTH2_PROXY_REDIRECT_URL: https://hqc.example.com/oauth2/callback
      OAUTH2_PROXY_HTTP_ADDRESS: 0.0.0.0:4180
      OAUTH2_PROXY_REVERSE_PROXY: "true"
      OAUTH2_PROXY_WHITELIST_DOMAINS: hqc.example.com
      OAUTH2_PROXY_UPSTREAMS: static://202
      OAUTH2_PROXY_EMAIL_DOMAINS: "*"
      OAUTH2_PROXY_SET_AUTHORIZATION_HEADER: "true"
      OAUTH2_PROXY_SKIP_PROVIDER_BUTTON: "true"
      OAUTH2_PROXY_SCOPE: openid email profile offline_access
      OAUTH2_PROXY_CODE_CHALLENGE_METHOD: S256
      OAUTH2_PROXY_COOKIE_CSRF_PER_REQUEST: "true"
      OAUTH2_PROXY_COOKIE_EXPIRE: 720h
      OAUTH2_PROXY_COOKIE_REFRESH: 4m
      OAUTH2_PROXY_COOKIE_SAMESITE: lax
      OAUTH2_PROXY_COOKIE_SECURE: "true"
    networks: [hqc-traefik]
    labels:
      traefik.enable: "true"
      traefik.docker.network: hqc-traefik
      traefik.http.routers.hqc-oauth2.rule: Host(`hqc.example.com`) && PathPrefix(`/oauth2/`)
      traefik.http.routers.hqc-oauth2.entrypoints: websecure
      traefik.http.routers.hqc-oauth2.tls.certresolver: letsencrypt
      traefik.http.routers.hqc-oauth2.middlewares: hqc-hsts
      traefik.http.services.hqc-oauth2.loadbalancer.server.port: "4180"
```

```yaml
networks:
  # Only Traefik and this stack, instead of edge: docker network create hqc-traefik, and add
  # it to the networks of Traefik's service in its own compose project.
  hqc-traefik:
    external: true
```

- `hqc-traefik`, not a network Traefik shares with other stacks (a common `proxy`): any
  container on the hub's network reaches `hqc-hub:8080` past Traefik and sets `X-Real-Ip`
  itself. The hub's port is not published (no `ports:`, as in §1.8), and the entrypoints'
  `forwardedHeaders.trustedIPs` stays empty (and `forwardedHeaders.insecure` off): otherwise
  Traefik keeps the `X-Real-Ip` that a trusted peer sent.
- `HQC_CLIENT_IP_HEADER: X-Real-Ip`, required in OIDC mode: Traefik sets `X-Real-Ip` to the
  address of the TCP peer and drops one the client sent (unless the entrypoint's
  `forwardedHeaders` trusts that peer), so the hub's per-address limits on `/worker/*` count
  real clients. Without the variable the hub does not start: it would take the address from a
  `CF-Connecting-IP` the client makes up, and without either header every client is Traefik's
  address, so 20 bad worker tokens a minute from anyone would turn away every worker's reconnect
  with `429`. Behind another proxy, name a header that the proxy sets to the TCP peer's address
  in place of whatever the client sent, not one it appends to (`X-Forwarded-For`): the hub reads
  only the first value of the header (the client's own when the proxy adds its value after it),
  and a list of addresses in one value is not an address, so every client counts as the proxy.
- `hqc-hsts` and `hqc-http`: SPEC §20 leaves HSTS to Cloudflare; here Traefik sets
  `Strict-Transport-Security` for a year on every https answer and permanently redirects plain
  http on the `web` entrypoint to https. If Traefik's static configuration already redirects
  `web` to `websecure` (`entryPoints.web.http.redirections`), the `hqc-http` router is not
  needed.
- `addAuthCookiesToResponse` (Traefik 3.0 or later): oauth2-proxy renews the session every
  `OAUTH2_PROXY_COOKIE_REFRESH` and sends the new cookie in its forwardAuth answer, which Traefik
  passes to the browser only for the cookies named here: `_oauth2_proxy` and the parts
  `_oauth2_proxy_0` to `_2` of a session over 4 KB (up to about 12 KB; a bigger one needs more
  names); without it every request after the first renewal renews again.
- Artifact domain: a DNS name for `artifacts.hqc.example.com` pointing at Traefik, and the router
  above without the sign-in; the hub serves only `/artifacts/*` there (§1.2
  `HQC_ARTIFACT_PUBLIC_BASE`). Without the router and the variable, signed links go to the hub's
  domain behind the sign-in and HTML attachments can only be downloaded.
- Publication domain: a DNS name for `pages.example.net` (best a registrable domain of its own,
  §1.2) pointing at Traefik, and the `hqc-pages` router above, without the sign-in: a publication
  is public by design, until its owner unpublishes it in the chat or deletes the session (or the
  project) that published it; the hub serves only published files there (§1.2
  `HQC_PUBLISH_BASE`). Without the router and the variable the agent's `hqc_publish` is refused.
- `OAUTH2_PROXY_COOKIE_REFRESH` shorter than the ID token lifetime, see `HQC_OIDC_ISSUER` in §1.2.
- `OAUTH2_PROXY_COOKIE_CSRF_PER_REQUEST`: a CSRF cookie of its own for every sign-in attempt
  (`_oauth2_proxy_<random>_csrf`). Without it there is one `_oauth2_proxy_csrf`, which also holds
  the PKCE verifier, and several tabs that start signing in at once (the session expired, or
  Keycloak was restarted) overwrite each other's: Keycloak refuses the code with
  `pkce_verification_failed` `Code mismatch`, and the sign-in ends in `500`.
- Without `OAUTH2_PROXY_WHITELIST_DOMAINS` oauth2-proxy refuses to return to the requested page
  after sign-in (`Rejecting invalid redirect … domain not in whitelist` in its log).
- `upstreams static://202`: oauth2-proxy only answers the forwardAuth check and proxies nothing.
- `OAUTH2_PROXY_COOKIE_SECRET`: 32 random bytes, `openssl rand -base64 32 | tr -- '+/' '-_'`;
  `OAUTH2_PROXY_CLIENT_SECRET`: Credentials of the Keycloak client.

Check from outside:

```sh
curl -s -o /dev/null -w '%{http_code} %{redirect_url}\n' https://hqc.example.com/
#   302 https://auth.example.com/realms/<realm>/protocol/openid-connect/auth?...client_id=hqc...
curl -s -o /dev/null -w '%{http_code}\n' https://hqc.example.com/worker/enroll
#   the hub's own 405, not a 302 to the sign-in
```

In the browser, after the sign-in the client opens and Settings shows the signed-in address.

### 1.10 Native clients: sign-in and Apple push

A native client is an app kept outside this repository, such as the hqc app for iPhone and iPad;
it uses the same API as the web client, and the hub gives it two things more.

**Sign-in**, off by default. With

```sh
HQC_NATIVE_SIGN_IN=1
```

in `hub.env` the app opens `/api/native/login` in the system browser, where Cloudflare Access
(§1.6) or an OIDC reverse proxy such as Traefik + oauth2-proxy + Keycloak (§1.9) signs the person
in with any identity provider, and exchanges the one-time code at `/worker/native/token`, which
both the `hqc-worker` Bypass application of §1.6 and the `hqc-worker` router of §1.9 already let
through without sign-in (SPEC §6). The exchange hands the app the credential that gets requests
past the front proxy: the Access JWT, or in OIDC mode the proxy's session cookies (or the ID
token when the proxy forwards no cookies), good for whatever else that proxy and its cookie
guard. The hub does not ask before it hands out the code: on a device whose browser is signed in
to the hub, any program that registers the `hqc-app` scheme can start a sign-in of its own and
get that credential; the browser only asks whether to open the app. In OIDC mode the app stores
the cookies and updates them from `Set-Cookie` headers whenever the proxy refreshes them
(`addAuthCookiesToResponse` in §1.9). Without the variable neither route is served (`404`), and
the app cannot sign in on its own.

**Notifications.** The published app gets Apple push through the relay of its publisher. Add one
line to `hub.env` and restart the hub:

```sh
HQC_APNS_RELAY_URL=https://iospush.hqc.one
```

The hub then sends each notice for the app to that relay, which passes it to Apple. The app
registers a key of its own with its device token, and the hub seals each notice with it: the
relay and Apple see a generic alert, the device token, the ciphertext, an opaque collapse id and
when a notice is sent, never the session, its title, the text or the request. A device without
a key is refused, so no notice goes in the clear. Without the line the app works
the same, without notifications.

#### Your own APNs key (only if you build and sign the app yourself)

A build of the app under your own Apple Developer team and bundle id needs push sent with your
own key instead of the relay:

1. developer.apple.com → Certificates, IDs & Profiles → **Keys** → "+", with **Apple Push
   Notifications service (APNs)**. Download the `.p8` (once only); note the **Key ID** and your
   **Team ID**.
2. In `hub.env` (the key as a read-only file in the container):

   ```sh
   HQC_APNS_KEY_FILE=/run/secrets/apns.p8   # or HQC_APNS_KEY with the PEM, \n for line breaks
   HQC_APNS_KEY_ID=ABC123DEFG
   HQC_APNS_TEAM_ID=DEF456GHIJ
   HQC_APNS_TOPIC=<your bundle id>
   # HQC_APNS_RELAY=1   # also relay other hubs' notices with this key, as the publisher's relay does
   ```

   ```yaml
   # compose.yml, service hqc-hub
   volumes:
     - ./apns.p8:/run/secrets/apns.p8:ro
   ```

   All four or none; with a key the hub cannot sign with, it logs `HQC_APNS_*: Apple push
   disabled`. A key and `HQC_APNS_RELAY_URL` together keep the hub from starting.

A debug build from Xcode registers as `sandbox` and is sent through APNs' sandbox host; a
TestFlight or App Store build through the production host. The hub that holds the key needs
outbound HTTPS (HTTP/2) to `api.push.apple.com` and `api.sandbox.push.apple.com`.

#### Notices to the Android app (FCM)

The Android app (https://github.com/Erop1928/hqc-android) gets notices over Firebase Cloud
Messaging, from a Firebase project of whoever builds the app: its `google-services.json` goes into
the app's `app/` before the build.
The hub sends with a service account of the same project:

1. console.firebase.google.com → the project → ⚙ Project settings → **Service accounts** →
   **Generate new private key**. A JSON file downloads; it is a secret, keep it only on the hub.
2. In `hub.env`, with the file as a read-only file in the container:

   ```sh
   HQC_FCM_CREDENTIALS_FILE=/run/secrets/fcm.json
   ```

   ```yaml
   # compose.yml, service hqc-hub
   volumes:
     - ./fcm.json:/run/secrets/fcm.json:ro
   ```

The app registers its token and a key of its own on start; the hub seals every notice with that
key, so Google sees only ciphertext. A file that is not a service account's key keeps the hub
from starting; one Google refuses logs `FCM push failed`. The hub needs outbound HTTPS to
`oauth2.googleapis.com` and `fcm.googleapis.com`.

## 2. Worker on macOS

### 2.1 Installation

```sh
cargo build --release -p hqc-worker
sudo install -m 0755 target/release/hqc-worker /usr/local/bin/
hqc-worker --version
which claude          # path to the Claude Code CLI, needed for claude_bin
claude --version      # the CLI is installed and logged in with this user's subscription
```

The worker runs as the macOS user whose Claude Code subscription and projects are used.
Subcommands: `enroll <hub_url>`, `run`; `mcp` and `env` print "not implemented" in
iteration 1.

Worker environment variables:

| variable | default | what it is |
|---|---|---|
| `HQC_HOME` | `~/.hqc` | worker directory: `worker.toml`, outbox, the token in file mode |
| `HQC_WORKER_CONFIG` | `$HQC_HOME/worker.toml` | config path, if it is not in `HQC_HOME` |
| `HQC_TOKEN_STORE` | unset | `file`: store the token in the file `$HQC_HOME/token` (0600) instead of Keychain; on a Mac only needed for tests and runs like `tools/e2e-local.sh` |
| `CLAUDE_CONFIG_DIR` | `~/.claude` | where Claude Code keeps transcripts; the worker looks there to choose between `--resume` and `--session-id` |
| `RUST_LOG` | `info` | log level; the token never appears in logs, even at `trace` |
| `SSL_CERT_FILE`, `SSL_CERT_DIR` | unset | PEM certificates the worker trusts instead of the machine's store (also on macOS); the public roots stay |

TLS roots (since SPEC 0.290): every HTTPS connection of the worker, not only to the hub (the hub
WebSocket, enroll, artifacts and skills, a local MCP server over HTTP, provider probes), trusts
the public roots and the machine's certificate store: on macOS the user, admin and system trust
settings, elsewhere the system bundle. `SSL_CERT_FILE` or `SSL_CERT_DIR`, when set, replace the
machine's store, on macOS too. A `cargo build --workspace` gives the hub's HTTP client the same
roots (Cargo unifies the features). The trade-off: a root added to the machine (a corporate
proxy, malware) can intercept these connections, the worker token and the headers sent to MCP
servers and model providers included.

### 2.2 `worker.toml`

`~/.hqc/worker.toml`. This is the only source of truth for the worker's restrictions: the hub
can neither set nor widen them (§2.1, §14). An unknown field is a startup error (a typo must not
silently weaken the restrictions).

```toml
# Hub URL, exactly the same as in `hqc-worker enroll` (no trailing /): the token is looked up
# in Keychain by it. Only https://; http:// is for localhost / 127.0.0.0/8 / [::1].
hub_url = "https://hqc.example.com"

# Allow http:// to a non-loopback hub (the worker token will travel in plain text). Only
# for debugging in an isolated network; for `enroll` the same is the --insecure-http flag.
# insecure_http = false

# How many agent processes may run at once; the hub receives the next start as
# `agent_start_failed` (retryable) and retries later. Default 8.
# max_sessions = 8

# Seconds a `git clone` of a workspace made with "Clone a repository", or a `git worktree add`
# of one made with "New worktree", may take; then git is killed and the half-made folder
# removed. Default 600. Both run in the environment of the new folder, never prompt, and the
# folders the worker created are listed in $HQC_HOME/created_workspaces.json (the only ones it
# ever deletes; a worktree only through `git worktree remove` in its origin).
# clone_timeout = 600

# Roots sessions never leave. Absolute paths; symlinks are resolved.
# A non-empty list. Workspaces (session folders) are added in the web client and must lie
# inside them: the worker checks every path itself (fs.stat, session.start), and the folder
# tree in the client shows only what is inside these roots.
allowed_roots = ["/Users/me/work"]

# Idle seconds after which an agent process exits (the next input brings it back
# with --resume). 0 or absent: an idle agent is left alone (§17.3).
idle_timeout = 0

# Path to the Claude Code CLI. Defaults to `claude` from the worker process's PATH. Under
# launchd PATH is short (~/.local/bin is not in it), so better set it explicitly.
claude_bin = "/Users/me/.local/bin/claude"

# Let agents continue their own subagents with Claude Code's SendMessage (by default it is
# disallowed together with ListAgents). Messages from other local sessions are then refused,
# but an agent can hand work to any local Claude session that accepts them, past hqc (SPEC §8.1).
# allow_subagent_messages = false

# Give agents Claude Code's task list tools (TaskCreate, TaskUpdate, TaskList, TaskGet), which
# CLI 2.1.312 gives the 5.x models only with CLAUDE_CODE_ENABLE_TODO_TOOLS=1: the worker sets it
# for every agent it starts. An owner's "Settings" → "Task list" sets it for that owner's agents
# on any worker, with this flag off as well. The client then shows the list as a "Tasks 3/7" bar
# above the input, after the goal's row and before the main agent's, and the task calls as a block
# of the feed (SPEC §6, §14). Default false.
# task_tools = false

# The [workspace] block is gone (since T14): workspaces are hub objects added in the client
# (project → Workspaces → "Add a workspace"). The worker ignores the old iteration 1 block and
# logs a warning about it on start; remove it from the file.

# Claude Code permission policy (SPEC §8.1, §14). The block may be omitted: then mode = "ask",
# allow_auto = true, allow_all = false, allow is empty, deny is the default set (sudo, ssh, scp,
# rm -rf /*, curl | sh, dd, mkfs, git push --force / -f).
[permissions]
# The mode of a session that does not choose one in hqc ("ask" | "auto" | "allow_all").
mode = "ask"
# Whether a session may be switched to "auto" in hqc. false: a session that asks for "auto"
# runs in "ask", whatever the web client says.
allow_auto = true
# Whether a session may be switched to "allow_all" in hqc (Claude Code's bypassPermissions).
# false, the default: a session that asks for it runs in "auto" ("ask" with allow_auto = false).
allow_all = false
allow = [
  # Edit/Write without parentheses: editing any file the user can write to, not only the
  # workspace; remove them if you want to confirm every edit.
  "Read", "Glob", "Grep", "Edit", "Write",
  "Bash(cargo build:*)", "Bash(cargo check:*)", "Bash(cargo test:*)",
  "Bash(cargo clippy:*)", "Bash(cargo fmt:*)", "Bash(cargo run:*)",
  "Bash(git status:*)", "Bash(git diff:*)", "Bash(git log:*)", "Bash(git show:*)",
  "Bash(git add:*)", "Bash(git commit:*)",
  "Bash(ls:*)", "Bash(mkdir:*)", "Bash(touch:*)",
]
deny = [
  "Bash(sudo:*)", "Bash(ssh:*)", "Bash(scp:*)", "Bash(rm -rf /*)",
  "Bash(curl * | sh)", "Bash(curl * | bash)", "Bash(dd:*)", "Bash(mkfs*)",
  "Bash(git push:*)", "Bash(cargo publish:*)", "Bash(git reset --hard:*)",
  "WebFetch",
]
```

Three levels of `[permissions]`, from strongest to weakest:

1. **`deny`**: not run and not asked about. Neither "Always allow", nor `mode = "auto"` or
   `"allow_all"`, nor the hub's `auto_approve` overrides it; instead of a card the chat shows
   the line "Blocked by worker policy". A tool without parentheses (`WebFetch`) disappears from
   the session entirely. Your own `deny` **replaces** the default set, so copy into it the default
   rules you need; `deny = []` disables the bans altogether.
2. **`allow`** and "Always allow" rules (the CLI writes them to
   `<git repository root>/.claude/settings.local.json`): run without asking.
3. **Everything else**: in "Ask" a permission card appears; in "Auto" the Claude Code
   classifier decides without asking (verified: it lets through both `rm -rf` outside the
   folder and `git push --force` if the user asked for it), so in this mode `deny` is the only
   boundary; in "Allow all" (Claude Code's `bypassPermissions`) it runs without asking and
   without the classifier, except a call an `ask` rule of Claude Code's settings files matches
   and where Claude Code asks in every mode: its own safety checks (a dangerous removal, a
   check it could not finish, an edit of its own configuration files) and tools that need a
   person (leaving plan mode); those are still asked about.

In an environment with `project_settings = true` (§14 of the SPEC) the permission rules of the
repository's `.claude/settings.json` join levels 1 and 2 (the rules screen lists them), and none
of the three levels covers the repository's own hooks: Claude Code runs them itself, without a
card and outside `deny`.

**The mode of each session** (T38). Every session runs in "Ask", "Auto" or "Allow all". The
chat header shows which: an orange "Auto" or "Allow all" badge, or "Ask" in plain text ("Ask
(Auto asked)" when the session asked for a higher mode than the worker runs it in). It is
chosen in the new-session form ("Permissions": the worker's default, Ask, Auto or Allow all)
and switched in the session's "More" menu ("Switch to …" for each of the other two); going to
Auto or Allow all asks for one confirmation, going to Ask none. A running agent switches at
once, even in the middle of a turn (the next tool call is decided in the new mode); a stopped
one starts in it. Only you, as the worker's owner, can switch a session on your worker to Auto
or Allow all, and Allow all runs only on a worker with `allow_all = true`. Sessions an agent starts with `hqc_spawn` always begin in Ask, and a message from
another session never changes a session's mode. A turn another session's message starts runs
no higher than that session's mode, but what the turn leaves running (a background subagent or
command, a wake-up the agent set) goes on in the session's own mode after it.

- `mode` is the default for sessions created without a choice (and for sessions from before
  T38). "auto" or "allow_all" here makes every such session run without asking, so the worker
  logs a warning at start.
- `allow_auto = false` is the machine's veto on Auto: the worker runs a session that asks for
  Auto in Ask whatever the hub sends, logs `the hub asked for permission mode auto;
  [permissions] allow_auto = false, running ask`, and reports Ask, which the header then shows.
  `mode = "auto"` together with `allow_auto = false` is a startup error.
- `allow_all` (default `false`) lets a session run in Allow all. Without it a session the hub
  asks to run in Allow all runs in the highest mode the worker allows, Auto (Ask with
  `allow_auto = false`): the worker logs `the hub asked for permission mode allow_all;
  [permissions] allow_all = false, running auto` and reports that mode. `mode = "allow_all"`
  without `allow_all = true` is a startup error. The setting is the machine's own, like
  `allow_auto`: the hub cannot turn it on, a rail against a hub bug or an owner's session gone
  wrong (a compromised hub gets as much by answering the cards itself, SPEC §2.1). With `allow_all = true` the worker starts every
  Claude Code process with `--allow-dangerously-skip-permissions`, so
  that a running session can be switched to Allow all; a process started before that switches
  only at its next start. Run as root, Claude Code exits at start with that flag unless
  `IS_SANDBOX=1` is set, so a worker running as root keeps `allow_all = false` or sets
  `IS_SANDBOX=1` in the environment's `env`.
- In Auto and Allow all the `deny` list is still passed to Claude Code and still blocks.
  `auto_approve` of the hub is a different, older switch: it answers the cards that do reach
  the hub; in Auto there are none, in Allow all those of `ask` rules and of the cases Claude
  Code asks about in every mode (its safety checks, tools that need a person), and
  `auto_approve` answers those too.

Rule syntax: `Bash(cargo test:*)` is the `cargo test` command with any arguments (a prefix up
to a word boundary: `Bash(mkfs*)` does not catch `mkfs.ext4`), `Bash(curl * | sh)`: `*` is any
characters, `Bash(git status)` is exactly this command; compound commands (`a && b`, `a | b`)
the CLI checks part by part. `Read`, `Edit`, `WebFetch` are the whole tool,
`mcp__hqc` is all tools of the MCP server (hqc already lets most of them run; allowing all of
them takes `hqc_card`, `hqc_api` and `hqc_spawn` away from `auto`'s classifier, SPEC §8.1). An invalid rule is a worker startup error: the CLI
would silently drop the whole settings file, `deny` included. `Bash(rm -rf /*)` catches any
absolute path, including inside the workspace; relative ones (`rm -rf target`) pass.

**Environments and bindings** (SPEC §14, T43). `[permissions]` applies to every session on the
machine; to let one folder do what the others may not (here: `ssh` to one host), give it an
environment and bind the folder to it:

```toml
[environments.infra]
env = { GITHUB_TOKEN = "..." }        # variables for the agent, on top of the allowlist below
ssh_keys = ["infra_ed25519"]          # keys of the store $HQC_HOME/keys/ (below)
allow_local_mcp = false               # true: EVERY MCP server of this machine's CLI, claude.ai connectors
                                      # (mail, drive, calendar...) included; use mcp_servers below instead
hub_mcp = false                       # true: the owner's remote MCP servers from the hub (SPEC 0.235)
project_settings = false              # true: the repository's CLAUDE.md, .claude/settings.json too
[environments.infra.permissions]
unblock = ["Bash(ssh:*)"]             # deny rules of [permissions] lifted here only
allow = ["Bash(ssh debian@192.168.1.20:*)"]
deny = ["Bash(git push:*)"]           # added to the deny of [permissions]
# lifted only for the command `ssh` sends to this host (SPEC 0.246): a card instead of a refusal
remote_unblock = { "pi@bench.local" = ["Bash(sudo:*)"] }

[[env_bindings]]
path = "/Users/me/work/lab/infra"
environment = "infra"
```

- A session's environment is the binding with the longest path that contains its workspace
  (`/a/b` does not contain `/a/bc`; symlinks are resolved), else `default` (no variables, no
  local MCP, no project settings, `[permissions]` as it is). A binding may name `default` to give a subfolder back.
  The worker decides this itself on every start; the hub only shows it (the rules screen's
  header, "env infra" on the workspace row in the project settings).
- Effective rules in a bound folder: the deny of `[permissions]` minus `unblock`, plus the
  environment's `deny`; the allow of `[permissions]` plus the environment's `allow`; then the
  folder's HQC rules; then the session's mode. `unblock` must name a rule of the `deny` of
  `[permissions]` exactly (with the default deny: as listed above), otherwise the worker does not
  start. The rules screen lists the environment's rules with the source
  `worker.toml [environments.infra]`.
- `remote_unblock` lifts a deny rule only inside `ssh <host> <command>` to that host as written,
  and only in Ask mode, where the worker checks commands itself: the agent's
  `ssh pi@bench.local "apt update && sudo apt upgrade"` then gets a permission card instead of a
  refusal, while a local `sudo`, another host or user, `$( )` or backticks, braces or globs
  before the command, and options such as `-F`, `-J`, `-l` or `ProxyCommand` (also after the
  host) stay denied.
- `env` values never leave the machine: not in the hub, the logs or `hqc-worker env`. `HQC_*`
  names are refused. A changed `worker.toml` takes effect after a restart of the worker.
- `hqc-worker env` lists the environments (keys by name) and bindings; `hqc-worker env which
  <folder>` shows the environment of a folder, the binding that decided it, its keys and the
  effective rules with their sources. An environment no binding names is marked there ("no
  binding names it") and logged as a warning at start: check the table names, a
  `[environments.x.permissions]` under `[environments.y]` makes a separate environment `x`.

**MCP servers of the machine** (SPEC §14 `mcp_servers`, iteration 9). To give the agents of one
environment a server that runs here (KiCad, Fusion 360, Framelink for Figma, Figma's Dev Mode),
declare it in that environment; no other session gets it, and nothing else of the machine's
Claude Code comes with it (no `~/.claude.json` server, no `claude.ai` connector):

```toml
[environments.firmware.mcp_servers.figma]
command = "npx"                                   # absolute, or found in the worker's PATH
args = ["-y", "figma-developer-mcp@0.6.4", "--stdio"]
env = { FIGMA_API_KEY = { vault = "figma token" } }   # or a plain value; `field = "..."` optional
# cwd = "/abs/folder"                             # default: the session's working folder

[environments.firmware.mcp_servers.figma-dev]
type = "http"
url = "http://127.0.0.1:3845/mcp"
# headers = { Authorization = { vault = "dev token" } }
```

- Restart the worker after editing (SIGUSR1); a mistake in the table stops it with the reason.
  `hqc-worker env` and `env which <folder>` list the servers, values as `***` or the Vaultwarden
  entry's name.
- Claude Code, ACP agent and Codex sessions get them. The tools are
  `mcp__figma__*` and ask for permission like any tool (the deny list applies). A hub server of
  the same name (Settings → MCP servers) is replaced by the machine's.
- Values from Vaultwarden are read with `rbw` each time a session's CLI starts the server (as a
  provider's key); they go into the program's environment or the HTTP headers, never onto a
  command line, into `hello`, a log, a file or the transcript. The program gets PATH, HOME, USER,
  LANG and the like, then its `env`; not the worker's or Claude Code's variables.
- This keeps the token out of sight, not out of reach: the agent runs as the same OS user, so it
  can still read what a server it can talk to was given (the running server's environment, or
  `rbw get` itself), as it can an environment's `env` or a provider's key. A real boundary needs
  another OS user.
- The tools are not pinned (since SPEC 0.334): an update of a server reaches the agents at its
  next start. A `pin = …` line left in a table is ignored, and `~/.hqc/mcp-pins.json` from an
  older worker means nothing: delete it. `hqc-worker mcp approve` and `mcp pins` are gone.
- A server that cannot start (program missing, `rbw` locked or the entry missing) puts
  `The MCP server <name> of this machine could not start: <why>` into the chat; the session
  goes on without it.

**ssh keys of an environment** (SPEC §14, T44). A session gets no ssh-agent unless its folder's
environment has `ssh_keys`: the user's own agent (`SSH_AUTH_SOCK` of the worker) is never passed,
so `git` over ssh and `ssh` from an agent work only in such a folder. Your terminal and VS Code
are not affected. To give `infra` a key of its own:

```sh
ssh-keygen -t ed25519 -N "" -C hqc-infra -f /tmp/infra_ed25519   # or an existing key without passphrase
hqc-worker env add-key infra_ed25519 /tmp/infra_ed25519
rm /tmp/infra_ed25519                                              # the store has the copy
# add the public half (/tmp/infra_ed25519.pub) to the host's authorized_keys, then
# ssh_keys = ["infra_ed25519"] in [environments.infra], and restart the worker
```

- The store is `$HQC_HOME/keys/` (`~/.hqc/keys/`): 0700, one key per file, 0600, the file name is
  the key name. `add-key` creates it with these modes and refuses to replace a key of the same
  name (remove the file first). A key with a passphrase does not work: nothing can prompt for
  it, and the session fails to start with `ssh-add`'s message.
- The worker refuses to start (and `hqc-worker env` refuses to print) if the store, a file in
  it or `$HQC_HOME/agents/` is readable by group or others, is a symlink or belongs to another
  user; the message says which `chmod` fixes it. A name in `ssh_keys` that is not in the store
  also stops it.
- Every process of a session in the environment gets its own `ssh-agent` on a socket in
  `$HQC_HOME/agents/` with the keys loaded; it stops when the process does (stop, kill, crash,
  idle stop, worker shutdown). After a crash of the worker the next start empties the agents it
  left and removes their sockets (`stale ssh-agent sockets removed` in the log).
- Move the project's key out of `~/.ssh`: without a separate OS user the agent can still read
  `~/.ssh` and use what is there; the store only helps for keys that are no longer there.
- `hqc-worker env` and the logs show key names, never keys; `hello` carries no key names.

**Model providers** (SPEC §3 Provider, §14, since 0.144). A provider is an Anthropic-compatible
endpoint with one model (a local model behind gpu-arbiter, a GLM at z.ai, an Anthropic API key),
picked per session in the model menu. Describe it once in the client (Settings → Models: name,
label, base URL, model, context window); every worker runs it, and the model menus offer it at
once. A keyless endpoint (a local model) needs nothing more. For an endpoint that needs a key,
give the key on each worker that should use it (since SPEC 0.370 this is the only thing
`[providers.*]` does):

```toml
[providers.zai]                             # the provider's name in Settings → Models
base_url = "https://api.z.ai/api/anthropic" # must equal the base URL there (a trailing / does not count)
api_key = "..."                             # stays on this machine; sent only to this base_url
# api_key = { vault = "zai key" }           # or a Vaultwarden entry (optional `field = "..."`), read by rbw at every agent start
```

- The key goes only to a provider with both this name and this `base_url`: a provider renamed or
  pointed elsewhere in Settings runs without it. Without a key the agent gets a placeholder
  token, and an endpoint that needs a key answers with its own auth error in the chat.
- A session on a provider gets none of the worker's own `ANTHROPIC_*` variables (a gateway's
  `ANTHROPIC_AUTH_TOKEN` or `ANTHROPIC_CUSTOM_HEADERS` included), nor its Claude OAuth tokens,
  client certificate or `CLAUDE_CODE_USE_BEDROCK`/`_VERTEX`/`_FOUNDRY`: the hub names the URL,
  so only the key above goes there. A live card's script of such a session gets none either.

- A key from Vaultwarden needs [`rbw`](https://github.com/doy/rbw) 1.15 or newer, signed in, on
  the worker's `PATH`; `vault = true` is not needed (it gates only the `hqc_secret` card). The
  worker reads the key each time it starts the session's agent; a locked `rbw` asks to unlock
  through its pinentry (see "Secrets in a session" below; 25 s to answer). A running
  agent keeps the key it started with: after changing it in Vaultwarden, Restart session. If
  `rbw` cannot give the key, the agent does not start, once and not three times (no retries:
  they would stack pinentry windows), and the chat says why; unlock `rbw` (or answer the prompt
  still open there) and send again.
- Restart the worker after adding or changing a key.
- A session on a provider: every model name of Claude Code (subagents and the small fast model
  too) goes to the provider's one model; the session's title is still made with Haiku on the
  subscription; the chat header shows the provider, not a cost.
- A session without a provider runs as before: an `ANTHROPIC_BASE_URL` of the worker's own
  environment or of an environment's `env` (a gateway of yours) passes unchanged. A gateway that
  answers 400 for the tools' `eager_input_streaming` (since SPEC 0.400) needs
  `CLAUDE_CODE_ENABLE_FINE_GRAINED_TOOL_STREAMING = "0"` in the same `env`.
- Since SPEC 0.418 a turn that meets a usage limit, or any 429 or 529, waits for it to pass, for
  hours if need be, and goes on by itself. To have it end with the error instead, as before, put
  `CLAUDE_CODE_RETRY_WATCHDOG = "0"` into the environment's `env`.
- On macOS a provider on the local network needs Local Network access for the worker: System
  Settings → Privacy & Security → Local Network → `hqc-worker` on. Without it the CLI fails with
  `API Error: No internet route … (EHOSTUNREACH)`. A rebuilt `hqc-worker` may need it turned on
  again.

**Secrets in a session** (SPEC §14, since 0.147). With

```toml
session_secrets = true                  # at the top, before any [table]
```

and a restart of the worker, the chat of a session on this worker has a key button beside the
attach one: give the agent a password (it gets the file `$HQC_SECRETS/<name>`, not the value;
the form's note goes into your message) or an ssh private key (loaded into the session's own
ssh-agent; "Remember for this workspace" keeps it for every later session there). The agent can
ask for one itself (`hqc_secret`, a card in the chat; a phone's password manager fills it) or
make a key for a device it sets up (`hqc_ssh_keygen`: it gets the public half to put into the
device's `authorized_keys`). Claude Code sessions only.

- A secret is gone when the agent's process ends (stop, idle stop, restart): the agent asks
  again. Kept keys are in `~/.hqc/workspace-keys/` (0600, without a passphrase); `hqc-worker env`
  lists them by workspace, the workspace's rules screen in the client lists and deletes them.
- The hub passes a secret through and stores it nowhere. What the agent does with a secret it
  has is up to it: give one only to a session you see asking for a reason you know.
- Off (the default): the button is not shown, and the worker refuses `secret.put`.
- A secret from Vaultwarden (since 0.216): with `vault = true` beside `session_secrets` and
  [`rbw`](https://github.com/doy/rbw) 1.15 or newer (`rbw --version`) on the worker's `PATH`,
  signed in and unlocked, an agent that knows the entry names it in `hqc_secret` (its exact name
  or its id); the card shows it, you confirm or change it, and the worker reads the value with
  `rbw` itself — it never passes the hub. The worker reads what that `rbw` account can, and
  while `rbw` is unlocked the agents' own commands on that machine can read it as well, without
  a card. The agent may name a field of the entry too (`username`, `notes`, `totp` — the stored
  secret, not a code —, a custom field's exact name; a worker of hqc 0.243 or newer); the card has a labelled "Field" box for it (unmasked: it is a name, not
  the password; empty means the password, for an ssh key its private key). A locked `rbw` is asked to unlock: its
  `pinentry` on that machine asks for the master password. For a confirmation on a read after a
  pause — what 1Password's Touch ID gives T3 Code — set `rbw config set lock_timeout 1` (seconds) and
  use a pinentry with Touch ID, for example
  [pinentry-rbw-macos](https://github.com/pppobear/pinentry-rbw-macos) (third-party, not
  checked here); the worker waits 25 s for the answer. Reads run one at a time, so concurrent
  ones wait for one prompt; a prompt nobody answered stays open on that machine (answer it, then
  give again). An unlock done for one read opens the vault to every process of your user, and
  `rbw-agent` starts `lock_timeout` (3600 s by default) again at every use by any of them: an
  agent's own `rbw get` there keeps it open for as long as it reads, without a prompt, and a short
  `lock_timeout` locks it only once nothing uses it. The window does not say who asks (an
  agent's own `rbw get` raises the same one). A machine without a screen has no
  pinentry that can ask: keep `rbw` unlocked there. When it stays locked or is not answered, the
  card says so and stays open: unlock `rbw` on that machine, or type the value.

**The browser in a session** (SPEC §14, since 0.148). To let an agent look through pages in
your accounts (listings on eBay, Amazon, AliExpress) in this machine's Chrome:

1. Install the Claude in Chrome extension (Chrome Web Store, publisher Anthropic,
   `fcoeoabgfenejglbffodgkkbkcdhcgfn`) and sign it in to the same Claude account as the worker's
   `claude` (which must be signed in with `/login`, not an API key or a `setup-token` token).
2. `browser = true` at the top of `worker.toml`, then restart the worker.
3. In a session's chat, "More" → "Browser: off · Give the browser". The agent restarts with it.

The agent opens its own tab group in your profile, signed in as you; drag a tab into that group to
give it that tab. It can read, navigate, click and type there under the session's mode, never
upload files. Watch the tab group: a page can carry instructions, and a click there is yours.
Every other session runs with `--no-chrome`.

**The task list** (SPEC §14, since 0.223). With `task_tools = true` at the top of `worker.toml`
(then restart the worker) the agents of that worker get Claude Code's task tools; since 0.329 an
owner's "Settings" → "Task list" gives them to that owner's agents on any worker, from the next
start or restart of an agent. The chat shows the list they keep as a "Tasks" row above the input,
a bar of one piece for each task and "3/7", which opens to the whole list, and the task calls,
consecutive ones in one "Tasks" block of the feed, each row opening to the list after that call;
in the block above the input the goal's row (`/goal`) stands first, then the task list, then the
main agent's row. Both off (the default):
the 5.x models of Claude Code have none of these tools, so their sessions show no row; the older
models in the CLI's list (Opus 4.7 and 4.6, Sonnet 4.6, Haiku 4.5) have the tools without the
flag and their list shows.

`show_in_vscode` (default `true`): the worker starts Claude Code with
`CLAUDE_CODE_ENTRYPOINT=claude-vscode`; otherwise the CLI writes the transcript with
`entrypoint: sdk-cli`, and the VS Code extension's conversation history shows only its own
sessions (verified 2026-10-24 on 2.1.309). The worker always puts `voiceEnabled: false` into
`--settings`, the title runs below included: otherwise macOS asks for microphone access on
behalf of `hqc-worker`.

Session titles (SPEC §3 Session, §8.1, T24) are made up by the worker on the same subscription:
after the session's first reply the hub sends `title.request`, and the worker runs `claude -p --model
claude-sonnet-5-5 --max-turns 1 --no-session-persistence --setting-sources user …` without tools in
an empty folder `~/.hqc/titles/<0|1>` and then deletes it. This is one short sonnet turn per
session, reaching the model the way the agents do (the `env` of `~/.claude/settings.json`, a
gateway included; the user's hooks and `CLAUDE.md` are left out); it leaves no transcript and no
trace in the VS Code history. If `claude` cannot answer, the worker log says `no session title: …`,
and the title is taken from the first line of the prompt. `HQC_SESSION_TITLES=0` on the hub turns
the run off.

### 2.3 Enrollment (`enroll`)

```sh
hqc-worker enroll https://hqc.example.com
# Enrollment code: K7QM-3XPW
# Confirm it in the hqc web app: https://hqc.example.com/#/enroll?code=K7QM-3XPW
# Waiting...
```

Open the link (from a phone or laptop, logged in through Access) and confirm the code, or
in the client go to "Settings" → "Workers" → "Enroll a machine" and type the code by hand (case and hyphen
do not matter). Before the "Confirm" button the client shows the machine name, OS, request time
and country (from Cloudflare): if this is not your machine and not an `enroll` you have just
started, do not confirm; the link may have been sent to you. The code lives for 10 minutes. After
confirmation the worker prints `Enrolled as worker <id>.` and stores the token:

- on macOS in Keychain, generic password, service `hqc-worker`, account = `hub_url`.
  To view: `security find-generic-password -s hqc-worker -a https://hqc.example.com`;
- with `HQC_TOKEN_STORE=file` (and on other OSes) in `$HQC_HOME/token`, mode 0600.

The worker's name in the web app is the host name without the domain (`home-mac`, not
`home-mac.tail….ts.net`); set a different one with `--name`:
`hqc-worker enroll --name home-mac https://hqc.example.com`.

Over ssh the keychain is usually locked. `enroll` tests the store with a trial write before
requesting a code, and if Keychain refuses it exits right away with a hint: run
`security unlock-keychain` in the same ssh session and retry, or set `HQC_TOKEN_STORE=file`
(then `run` must use it too). The hub issues the token only once, so the hub is never reached
and nothing is burned.

`enroll` does not write `worker.toml`: if it is missing, the worker will tell you the path.

**A workspace folder deleted outside hqc** (SPEC §3 Workspace, since 0.282). When a workspace's
folder is removed by hand (a worktree removed with `git worktree remove`, a clone deleted), the
worker tells the hub after its next connection, and the workspace's row in the project settings
shows "Folder missing on <worker>". No session starts there ("the folder … is gone from
<worker>"), and the worker logs it at info only, so it no longer fills the service session with
warnings. Press "Remove" to drop the record: nothing is deleted on the worker. If the folder comes
back (restored, or the worktree added again at the same path), the mark goes after the worker's
next reconnect. A warning `workspace.rules refused: not a folder inside allowed_roots` is still
there for a path that exists outside `allowed_roots`: fix `allowed_roots` or remove the workspace.

**Re-enrolling the same machine** (SPEC §5.1, since 0.21). If a machine is enrolled again
(after rebuilding the binary, changing the token store (Keychain → `HQC_TOKEN_STORE=file`),
or token revocation), it must stay the same worker; otherwise its sessions, workspaces and the
worker's service session stay forever on the old id, "offline". Steps:

1. Stop the old `run` (`launchctl bootout gui/$(id -u)/local.hqc.worker`): a worker that is
   currently connected cannot be replaced (`409 worker_online`).
2. `hqc-worker enroll <hub_url>` (with `HQC_TOKEN_STORE=file` if the token should be kept in a
   file), open the link.
3. On the confirmation screen, below the machine details, is a list of your workers that are
   offline or revoked, with their session counts. Choose "The same machine, replace <name>" and press
   "Confirm replacement". "New worker" (the default) creates a new record with a new id.
4. `enroll` prints `Enrolled as worker <id> (replaced <name>).`: `<id>` is the same as before.
   The old token stopped working at the moment of confirmation; the worker's service session
   shows the line `Worker re-enrolled: “old” → “new”`. Start `run` again.

The name and OS come from the new enrollment (use `--name` to keep the old one). Agent
processes of the old run are considered finished (as on a worker restart): input continues
through `--resume`. If "New worker" was confirmed by mistake, revoke it, then re-enroll the
machine once more replacing the old one; a spare worker without sessions is removed with the
"Delete" button (§2.7).

### 2.4 launchd agent for `run`

An agent (LaunchAgent), not a daemon: the worker needs the user's Keychain (its token and the
Claude Code login), which is available only in the user's session.

`~/Library/LaunchAgents/local.hqc.worker.plist` (paths are absolute; launchd does not expand
`~`):

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>local.hqc.worker</string>
  <key>ProgramArguments</key>
  <array>
    <string>/usr/local/bin/hqc-worker</string>
    <string>run</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key><string>/Users/me/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
    <key>RUST_LOG</key><string>info</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>10</integer>
  <key>ProcessType</key><string>Interactive</string>
  <key>StandardOutPath</key><string>/Users/me/Library/Logs/hqc-worker.log</string>
  <key>StandardErrorPath</key><string>/Users/me/Library/Logs/hqc-worker.log</string>
</dict>
</plist>
```

`PATH` is also needed by `claude` itself (it runs `git`, the shell and so on), even if
`claude_bin` is set.

```sh
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/local.hqc.worker.plist
launchctl print gui/$(id -u)/local.hqc.worker | grep -E 'state|pid'
launchctl kill SIGUSR1 gui/$(id -u)/local.hqc.worker  # restart once no agent works (an update; called off after 30 min)
launchctl kickstart -k gui/$(id -u)/local.hqc.worker   # restart now
launchctl bootout gui/$(id -u)/local.hqc.worker        # stop
```

Stopping sends SIGTERM: the worker ends the agent processes, reports `stopped` to the hub and
spends up to 5 s flushing the outbox; whatever is unsent stays on disk and goes out on the next start.

For an update, install the new binary and send `SIGUSR1` instead (SPEC 0.256): the worker waits
until no agent has a turn, waiting input or background work, then stops as on SIGTERM, and
launchd (`KeepAlive`) starts the new binary. A turn, a background subagent or a build is not cut.
When agents still work after 30 minutes, the restart is called off (SPEC 0.364): the log says
"restart cancelled", the old binary keeps running, and another `SIGUSR1` waits again. On Linux
under systemd: `systemctl --user kill -s USR1 hqc-worker`. Whatever a restart still takes (a
crash, a reboot), the hub tells the agent in a note.

A Keychain item is bound to the signature of the binary that created it. An unsigned build (`cargo build`, the linker's ad-hoc signature) gets a new signature on every rebuild, so after `hqc-worker` is replaced, the worker under launchd gets stuck on a Keychain dialog on the Mac's screen (`SecurityAgent` shows up next to it in `ps`), and the log stays empty. Verified 2026-10-23 on 0.1.0. For a machine where the worker is rebuilt, use the file store: `HQC_TOKEN_STORE=file` at `enroll` and the same variable in the plist's `EnvironmentVariables`; the token lives in `$HQC_HOME/token` with mode 0600. Keychain makes sense only for a signed release binary.

### 2.5 Where things are, logs

| what | where |
|---|---|
| config | `~/.hqc/worker.toml` |
| token | Keychain (`hqc-worker` / `hub_url`); in file mode `~/.hqc/token` |
| outbox (events not yet acknowledged by the hub) | `~/.hqc/outbox/outbox.sqlite3` (SQLite, WAL); `sqlite3 ~/.hqc/outbox/outbox.sqlite3 'select count(*) from outbox'` shows how many are waiting to be sent |
| worker logs | stderr; under launchd `~/Library/Logs/hqc-worker.log` (`tail -f`) |
| title run folders | `~/.hqc/titles/0`, `~/.hqc/titles/1`; exist only during a run |
| Claude Code transcripts | `~/.claude/projects/<workspace path with everything except letters and digits replaced by ->/<runtime_session_id>.jsonl` |

What to look for in the log: `connected to hub worker_id=…`: connected; `hub rejected the
worker token`: the token is revoked or this is the wrong hub; `worker update needed`: the protocol
version does not match (the worker retries once an hour and does nothing else); `agent start failed`:
`claude` does not start (path, login).

### 2.6 Signing the worker's Claude Code in

When a turn ends with "Claude Code on this worker is signed out" (or `claude auth status` on the
machine says so), sign it in from the client, not on the machine: "Settings" → "Workers" →
"Sign in" under the worker (SPEC 0.185). "Open the sign-in page" opens Anthropic's page; sign in
with the account this machine should use, copy the code it shows, paste it into the field and
"Send". The worker runs `claude auth login` itself, so the tokens land where the CLI keeps them
(the login Keychain on macOS: the worker runs in the GUI domain, where it is unlocked) and never
pass through the hub. A worker older than 0.185 has no "Sign in": update it, or run `claude` in
a terminal on the machine (not over ssh: the Keychain is locked there, and the CLI writes
`~/.claude/.credentials.json` instead).

### 2.6.1 ACP agents (Antigravity CLI and others)

The worker runs other agents than Claude Code through the generic ACP adapter (SPEC §8.2): an
agent that speaks the Agent Client Protocol v1 over stdio, declared in `worker.toml`. hqc has no
code for any one agent: a block below is all it knows of one. Install the agent and sign it in
**on the machine** (hqc does not sign these agents in), add its block, restart the worker
(SIGUSR1), and check `hqc-worker env`: the agent is listed with its `warning`. It runs in every
folder, in that folder's environment (an old `environments` line is ignored). At its start the
worker asks each agent `initialize`; one that does not answer is not offered (the log says why).
In the client the new session window then has an "Agent" chip.

Upgrading to SPEC 0.338: a block with no `environments` key, or with `environments = []`, used to
run nowhere; it now runs in every folder with that folder's environment (variables, ssh keys, MCP
servers). If you parked an agent that way, remove its block or comment it out.

What hqc controls and what it does not:

- the agent runs in the session's folder with the environment's variables and ssh keys, gets
  hqc's MCP servers (`hqc`, the hub's servers with `hub_mcp`, the environment's `mcp_servers`)
  and no files or terminal of the worker's: it uses its own tools;
- the worker sees only what the agent **asks** about. On each permission request it checks the
  command of an `execute` call (`rawInput.command`, `cmd` or `CommandLine`) against `deny` (refused, no card)
  and the allow rules and hqc's folder rules (allowed once, no card); a request whose command it
  cannot read is always a card. What the agent runs without asking (reads, its own auto modes)
  never reaches the worker: there the agent's own sandbox and settings are the boundary;
- what the agent connects by itself (MCP servers of its own settings, extensions, hooks) is
  outside hqc's control; keep them out of its settings on the worker's machine;
- `allow_all` needs `[permissions] allow_all = true`, as for Claude Code.
- give `modes` whenever the agent has modes: hqc reads the agent's mode reports by that table,
  and takes a mode it does not name as Allow all (`ask_also` lists the agent's read-only modes
  that count as Ask); a turn under a cap stops when the agent moves above it. An agent without `modes` is assumed to run Ask
  and hqc sees none of its own mode switches. When the agent's permission mode is a config option of its own (not a session
  mode), name that option in `mode_option`: the mode is set and read there, and the agent's session modes are left alone;
  on Windows a signal to the agent ends it and everything it started, the MCP servers included, at once.

Antigravity CLI (Google's agent; Gemini CLI no longer serves Google accounts since 2026-06-18).
Install `agy` (1.5.1 or newer) from Google's installer, then sign in on the machine: `agy` once in
a terminal, or `agy acp --login` over ssh (it prints a URL; open it, paste the code back). On a
headless Linux box the keyring needs a D-Bus session (`export $(dbus-launch)`). Then:

```toml
[acp_agents.agy]
command = "/usr/local/bin/agy"          # absolute: `command -v agy`
args = ["acp"]
modes = { ask = "default", auto = "auto", ask_also = ["plan"] }   # agy's modes for Ask and Auto; `plan` (read-only) counts as Ask too
allow_all_args = ["--dangerously-skip-permissions"]   # Allow all, only with [permissions] allow_all
steer = "prompt"                        # what you send during a turn goes into it (see below)
warning = "Google's consumer terms lean against third-party clients of Antigravity; accounts were suspended for it in Feb 2026. Use at your own risk; a spare Google account is safer."
```

agy 1.5.20 has the modes `default`, `accept-edits`, `auto` and `plan`. `accept-edits` is not
mapped: hqc never sets it, and if the agent moves there by itself hqc takes it as Allow all, as
any mode the table does not name. agy offers its models and thinking levels as config options:
the chat's header lists them once a session of it has started, and the new session window offers
the models agy offered in its last session on the worker (none before the first). agy reports no
account limits over ACP, so the client shows none for it.

`steer = "prompt"` lets a message you send while agy works go into its running turn, as for
Claude Code: agy 1.5.22 takes a second prompt during a turn and answers both in one. Leave the
line out (or `steer = "off"`, the default) and messages wait for the end of the turn; give it to
no other agent unless you know it takes a prompt during a turn. When agy starts a daemon command
it goes on by itself once the command ends, after its turn: hqc shows that as a turn of its own
(the session is busy until agy goes quiet), and a session with a daemon still running is not
stopped by `idle_timeout`.

**The terms.** Running `agy` from hqc on a Google AI Pro, Ultra or free account is at the owner's
risk: Antigravity's Additional Terms §6 forbid "using third party software, tools, or services
to access the Service", its FAQ says wrapping agy in third-party agents is not supported under
consumer plans, and Google suspended accounts for it in February 2026 (since September the
penalty is the Antigravity account, not the whole Google account). A spare Google account is
safer. The `warning` line keeps this in front of whoever reads `hqc-worker env` or the log.

Not checked yet on a real agy (T78): whether it asks over ACP at all and for which calls, the
options and `rawInput` of its requests (a subagent's requests reportedly never reach the client),
how it names the MCP tools hqc gives it and whether their processes descend from `agy acp`.

MiniMax Code (MCode). Install the CLI with its official installer and sign in on the machine (`mcode login`, or the
account of its desktop app), then:

```toml
[acp_agents.mcode]
command = "/usr/local/bin/node"            # absolute: `command -v node`
args = ["/opt/minimax-code/releases/0.8.2/node_modules/@minimax-ai/code/cli.js", "acp"]
mode_option = "permissionMode"             # the config option that carries the mode (the whole process)
modes = { ask = "default", auto = "auto", allow_all = "bypassPermissions" }
```

`mcode acp` is the ACP server: start it as `node <cli.js> acp`, not through the `mcode` launcher (a `.cmd` on Windows), which a
worker cannot start and end reliably. `permissionMode` is a config option of category `_permission` for the whole process,
beside the session modes `default` and `plan`, which are not permission modes: with `mode_option` hqc leaves them alone. In Ask
(`default`) MiniMax Code lets safe commands, reads and writes in the working folder through by its own rules and asks for the
rest; what it runs without asking never reaches hqc. The account's own settings (`~/.minimax/config.yaml`, its
`permissionMode` included) are what the process starts with; hqc sets the mode of its session on top. `steer` is left off:
input waits for the end of the turn.

When a session says "The agent … is not signed in on this machine", sign the agent in on the
machine as above; the next message starts it again.

### 2.6.2 Codex

OpenAI's Codex runs as `codex app-server`, one process per session (SPEC §8.6), on the owner's
ChatGPT plan. The worker speaks the App Server of **Codex 0.177.x** only: install exactly that
version (`npm i -g @openai/codex@0.177` or the release binary), and sign in **on the machine**:
`codex login --device-auth` (device codes must be enabled in ChatGPT's security settings; it
prints a link and a code to open on any device), or sign in elsewhere and copy `~/.codex/auth.json`
(treat it like a password). Then:

```toml
[codex]
command = "/opt/homebrew/bin/codex"     # absolute: `command -v codex`
```

Restart the worker (SIGUSR1); its log says "Codex available" with the version and the number of
models, or why not (another version, not signed in). In the client the Agent chip offers Codex
and the Model chip its models. Modes: Ask runs Codex in its read-only sandbox and asks before
anything else (a card, unless an allow rule answers it); Auto runs it in its workspace-write
sandbox, and the worker answers what Codex asks about itself (Codex's own reviewer is not used):
in Auto the worker accepts what passes deny; what it cannot check comes as a card. A command out
of the sandbox or an MCP tool runs without a card unless your `deny` rules match it; network
access, a file change outside the workspace and a script the rules cannot read (`$(…)`, a nested
shell) come as cards. The sandbox bounds what runs without a request. Allow all runs it with no sandbox and no questions (only with
`[permissions] allow_all = true`). The worker's `deny` sees every command Codex asks about. Deny rules on MCP tools (`mcp__srv__tool`, `mcp__srv`) hold in every mode:
those tools are not offered to Codex at all; hqc's own `hqc` tools and those your allow rules
name run without asking. MCP servers of `~/.codex/config.toml` reach the agent too: keep them out of it on
the worker's machine. When a session says "Codex is not signed in on this machine", sign in again
as above.

### 2.7 Token revocation

In the client: "Settings" → "Workers" → "Revoke". The hub marks the token revoked, drops the
connection and archives the worker's service session (with the line `Token of worker “…” revoked` in it);
the worker disappears from the "Workers" group in the left column, and in "Settings" it stays,
marked "revoked", with a "Delete" button. The worker itself will keep reconnecting and logging `hub
rejected the worker token; run hqc-worker enroll again`. On the machine itself, then stop the
agent (`launchctl bootout …`) and delete the old token:
`security delete-generic-password -s hqc-worker -a https://hqc.example.com`
(in file mode, `rm ~/.hqc/token`). To bring the machine back with its sessions: `hqc-worker
enroll <hub_url>` and, when confirming, "The same machine, replace <name>" (§2.3): the
revocation is lifted, and the id, sessions and workspaces remain.

**Deleting a revoked worker.** "Settings" → "Delete" on the revoked worker: the hub deletes the
worker record, its service session with its history and its workspace records (folders on the
machine are not touched). While the worker has non-archived sessions, the hub refuses (`409
worker_has_sessions`), and the client shows their number: either move them by re-enrolling the
machine as a replacement for this worker (§2.3), or archive them. Archived sessions survive the
deletion, without a worker or workspace, as history only (they cannot be restored). Revoke a
non-revoked worker first.

If a laptop or a token is stolen, revoke from the client right away: the hub stores only a hash,
and a new token is issued only through code confirmation under your Access login.

### 2.8 Worker on Windows

The same binary, built on Windows (`cargo build -p hqc-worker --release`, the MSVC toolchain):
`target\release\hqc-worker.exe`. The C runtime is linked in, so the Visual C++ redistributable is
not needed. Keep the exe in a folder only your user can write, such as `%USERPROFILE%\.local\bin`.
What differs from §2.1–§2.7:

- `HQC_HOME` is `%USERPROFILE%\.hqc` (`$HOME\.hqc` when `HOME` is set, as in Git Bash). The token
  is always the file `$HQC_HOME\token`. Windows has no file modes, so at its start the worker
  gives `HQC_HOME` and everything in it a protected ACL that only your user can read (what it
  makes later inherits it), but not the folders above it: outside your profile put it right in
  the root of a drive or in a folder only your user can write. It does not start when it cannot
  close it, nor when the folder or anything in it belongs to another user (make your user its
  owner: `icacls <folder> /setowner <user> /T`; for a folder another user's worker has closed that
  is refused: use another one). What an elevated shell made belongs to the Administrators group,
  which is taken too. `HQC_HOME` must not be a link; name the folder it points to.
- The MCP channel is a named pipe instead of `mcp.sock` (SPEC §7.2); nothing to configure.
- Claude Code: the native install (`claude.exe` in `%USERPROFILE%\.local\bin`) is found in
  `PATH`, with `PATHEXT`; so is an install by npm. Otherwise set `claude_bin` in `worker.toml`,
  to an `.exe`: through another `.cmd` an agent whose system prompt has several lines (a room's)
  does not start. Keep it current (`claude update`): the worker is checked against the versions
  the fixtures name.
- `worker.toml` paths are Windows paths; TOML literal strings keep the backslashes:
  `allowed_roots = ['C:\Users\me\work']`. Workspaces show as plain drive paths (`C:\Users\me\work\x`).
- Git for Windows is required: agents' Bash runs in its Git Bash. Without it Claude Code gives
  them a PowerShell tool instead, which `Bash(...)` rules of `[permissions]`, the default `deny`
  among them, do not cover. A path such as `/c/Users/me/x` or `C:\Users\me\x` counts as absolute
  for the rules.
- Not on Windows yet: live cards (`hqc_card` scripts), the `hqc-mcp` link (a script runs
  `hqc-worker mcp call` instead), `ssh_keys` of environments. The hub checks a
  new clone's or worktree's path as a POSIX one, so add a project's folder as an existing folder.
- Enrollment as in §2.3: `hqc-worker.exe enroll https://hqc.example.com`.
- Start at logon: a Task Scheduler task that runs `hqc-worker.exe run` at the user's logon,
  "Run only when user is logged on" (the agents use the user's profile and Claude Code sign-in).
  In PowerShell, as that user, no administrator rights needed:

  ```powershell
  $run = New-ScheduledTaskAction -Execute cmd -Argument '/c ""%USERPROFILE%\.local\bin\hqc-worker.exe" run >> "%USERPROFILE%\.hqc\worker.log" 2>&1"'
  $at  = New-ScheduledTaskTrigger -AtLogOn -User (whoami)
  $set = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit 0
  Register-ScheduledTask -TaskName hqc-worker -Action $run -Trigger $at -Settings $set
  Start-ScheduledTask -TaskName hqc-worker
  ```

  The settings matter: Task Scheduler's defaults end a task after 3 days, when the machine goes on
  battery, and do not start it on battery. The worker logs to stderr only (`RUST_LOG` as on
  macOS), hence the `>>`; while setting it up, run `hqc-worker.exe run` in a terminal. The task's
  console window stays open while it runs, and closing it ends the worker and its agents.
  `Stop-ScheduledTask -TaskName hqc-worker` does the same; a turn that was running goes on after
  the next start.
- Git: keep `core.autocrlf` off in this repository (`.gitattributes` keeps LF): fixtures are read
  byte for byte.

## 3. Client

Build: `cd client && npm ci && npm run build` → `client/dist`; serving is in §1.7. For
development, see `client/README.md` (`npm run dev`, `npm run dev:mock`).

From the phone:

1. Open `https://hqc.example.com/`, log in through Access.
2. Install the PWA. Android (Chrome): menu → "Install app". iPhone (Safari):
   "Share" → "Add to Home Screen". On iOS the installed app keeps cookies separately from
   Safari, so you will have to log in through Access once more inside it.
3. Turn on notifications: in the app, "Settings" → "Subscribe to notifications", and
   allow. Push arrives for `approval.request`, `clarify.request`, the agent's final reply
   and an undelivered input, if that session is not currently open on any device
   (§16). Tapping it opens the session.

Push limitations:
- **iOS / iPadOS**: Web Push works only from a PWA installed to the Home Screen
  (iOS 16.4+), not from a Safari tab; subscribe from inside the installed app.
- Push requires HTTPS (through the tunnel you have it); it does not work over a LAN IP.
- If the Access session has expired, the notification still arrives (push goes from the hub
  through the browser's service), but tapping it opens the login page.
- The client's service worker caches nothing: without a connection to the hub the client does not open.

## 4. Check

A manual version of what `tools/e2e-local.sh` does (it can be run on any developer machine:
it starts the hub in dev mode on loopback, a separate database `hqc_e2e` and a temporary
worker, runs the scenario with one `claude-haiku-5-5` turn and cleans everything up; it costs
one short subscription request).

1. `https://hqc.example.com/health` (after logging in to Access): `ok`. The client opens,
   and "Settings" shows your email.
2. "Settings" → "Notifications": not "VAPID keys are not configured on the hub". Subscribe.
3. On the Mac: `hqc-worker enroll https://hqc.example.com`, confirm the code via the link,
   `launchctl bootstrap …` (§2.4). In "Settings" → "Workers" the machine is `online`.
   In the left column, on a project (the personal one or a new one, "+ project"), go to
   "Workspaces" → "Add a workspace": choose the worker and a folder inside `allowed_roots` (from
   the tree or by path). The project's first workspace becomes its primary one.
4. Create a session in the project ("New session": title optional, the primary workspace
   preselected, a folder inside it optional), send:
   `Run the shell command: touch hqc-e2e && echo hqc-e2e. Then reply with exactly: DONE`.
   The "awaiting delivery" mark under the message goes away, the session is "Running".
5. A `Bash` card appears and a permission request with buttons; close the app on the
   phone: a push about the request should arrive. Open it, press "Allow".
6. The tool card gets the result `hqc-e2e`, the final reply `DONE` arrives, the
   session is "Idle".
7. On the Mac: the file `hqc-e2e` appeared in the workspace folder; the transcript
   `~/.claude/projects/<encoded workspace path>/<uuid>.jsonl` exists.
8. "Stop" during the next turn interrupts it; an open permission request is then
   closed as cancelled.
9. Taking over a session from VS Code (SPEC §9.3; needs a Claude Code with a registry of live
   sessions `~/.claude/sessions`; on start the worker log shows `capabilities` with `sessions_registry: true`).
   In VS Code, in a folder inside `allowed_roots`, start a Claude Code session and get a reply. In
   the client: project → "Workspaces" → "Import from Claude Code", choose this folder (or, if the
   folder is already a workspace of the project, its "VS Code sessions" switch is on: since T21 it
   is on for every workspace by default). The session appears
   in the project with the banner "Session is open in VS Code … close it there"; there is no
   "Take over" button, and the input field is closed.
10. **Close the session in VS Code** (the Claude Code tab with this session). Within a couple of
    seconds the banner goes away and the session is "Idle"; no need to wait 30 s. Send a message
    from the client: the reply arrives, nothing changes in VS Code.
11. Reopen the session in VS Code (from the list of past sessions): the session in the client is
    "In VS Code" again; if the hqc agent was still working, it stops after the turn and the feed
    shows the line "Returned to VS Code" asking to close the session there. If the feed shows a
    "Fork" line with a warning, VS Code did not continue from the end of the transcript: the
    listed hqc turns did not make it into its context (reopen the session in VS Code so it rereads
    the file).

If something is wrong: the hub log (`journalctl -u hqc-hub`, in Docker `docker compose logs hqc-hub`),
the worker log (`~/Library/Logs/hqc-worker.log`), the session state in the client ("Error": press
"Retry" after fixing the cause).

## 5. Known limitations of iteration 1

Per §19.1 and the notes `docs/notes/t2..t6-questions.md`:

- ~~One project, one workspace~~: lifted in T14: projects are created, renamed and
  deleted in the client (the personal one: description only), and a project has several
  workspaces on any workers. Workspaces are `dir` only (an existing folder); `clone`, `worktree`,
  `ephemeral` and the session template are iteration 4. A session without a workspace (§8.4)
  cannot be created from the client. Deleting a workspace removes only the record; while it has
  non-archived sessions, the hub does not delete it.
- **Upgrading from iteration 1** (hub migration `0005`): the workspace from the old `[workspace]
  path` (the hub remembers it from the last `hello`) moves into the personal project, and sessions
  are bound to it; sessions whose folder is unknown are archived with the system
  record "Archived on upgrade…". The `[workspace]` block in `worker.toml` can be removed after the
  worker is upgraded (it is ignored).
- **No hqc MCP** (`hqc-worker mcp` is not implemented): agents do not message each other,
  no `ask`/`send`, no attachments from the agent, no search, no schedules.
- **No mirror and no import of VS Code sessions**, no takeover; a session started in hqc is visible
  in `~/.claude/projects`, but changes made in VS Code do not come back to hqc.
- **No artifacts**: attachments to messages are not passed to the agent (the worker logs a warn).
- **Environments** (since T43, §2.2): the agent process gets only `PATH`, `HOME`, `USER`,
  `LOGNAME`, `SHELL`, `LANG`, `LC_*`, `TERM`, `TMPDIR`, `CLAUDE_*`, `ANTHROPIC_*` from the
  worker's environment, plus the `env` of the folder's environment, plus (since T44)
  `SSH_AUTH_SOCK` of its own ssh-agent if the environment has `ssh_keys`; `HQC_*`, the user's
  `SSH_AUTH_SOCK` and everything else are not passed.
- **Transcripts are kept by Claude Code**: at its start the CLI deletes transcripts older than
  `cleanupPeriodDays` (30 days by default), and a session whose transcript is gone continues
  without its conversation (the feed says `transcript_missing`, SPEC §8.1). On a worker set it
  high in `~/.claude/settings.json` of the account the worker runs as:
  `"cleanupPeriodDays": 100000` (about 270 years).
- **One owner per hub**, who owns its workers; another person runs another hub (SPEC §11).
  `allow_foreign_sessions` went in SPEC 0.337: a `worker.toml` that still has it loads, and
  the line can go.
- **Claude Code adapter**: `system_prompt` and `disallowed_tools` are passed
  (`--append-system-prompt`, `--disallowedTools`);
  the repository's `.claude/settings.json` is not applied (`--setting-sources user,local`), but
  `.claude/settings.local.json` is (that is where `always` writes); in an environment with
  `project_settings = true` the repository's `CLAUDE.md` and `.claude/settings.json` apply too
  (`--setting-sources user,project,local`, SPEC §14). `MCP_TOOL_TIMEOUT` is not
  passed; there is no turn limit (`--max-turns`). Read-only commands
  (e.g. `echo`) the CLI allows by itself, without a request (§8.1). The format of the answer to a
  multiple-choice question (`AskUserQuestion`) has not been verified on a live build.
- **Turn state**: a turn that ended without final text may, with a late `ack` of the input,
  stay "Running" until the next turn (§5.2 **[verify]**).
- **`session.kill`** clears the worker's queue; pending inputs are resent only after the
  worker's next reconnect (T3, item 10).
- **Worker token**: Keychain only on macOS; on other OSes a 0600 file. No tray and no
  `hqc-worker update`: an incompatible version is reported only in the log.
- **Hub**: Postgres without TLS (database on the same host); `/worker/*` limits are kept in the
  hub process's memory, by the address from `CF-Connecting-IP` (enroll 10/min and 10 live codes per
  address, 1000 in total; poll 60/min; 20 invalid `/worker/ws` tokens per minute; 16 token checks
  at once), and the counters reset on restart; no master key and no `api_keys`.
- **Client**: verified by tests and the build; a manual run on a phone through Access and
  real push on iOS/Android were not done within T6 (no device in the autonomous
  run); this is the first thing to do after installation (§4). Session history
  loads from the beginning in full (no lazy loading of the tail), and there is no offline mode.
