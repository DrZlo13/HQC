//! Hub configuration from the environment.

use std::{path::PathBuf, time::Duration};

use anyhow::{bail, Context};
use chrono::TimeDelta;
use hqc_proto::frame::FileLimits;

#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    pub listen: String,
    pub auth: AuthConfig,
    pub vapid: Option<VapidConfig>,
    /// Apple push to the native client (SPEC §16): `HQC_APNS_*`, all or none.
    pub apns: Option<ApnsConfig>,
    /// `HQC_APNS_RELAY_URL`: a hub that sends Apple push for this one (its
    /// `/worker/push/relay`), for a hub without a key of its own (SPEC §16).
    pub apns_relay_url: Option<String>,
    /// `HQC_APNS_RELAY=1`: this hub, which has the key, relays other hubs' Apple push.
    pub apns_relay_serve: bool,
    /// Firebase Cloud Messaging to the Android app (SPEC §16): the service account of
    /// `HQC_FCM_CREDENTIALS_FILE` (or `HQC_FCM_CREDENTIALS`, its JSON).
    pub fcm: Option<FcmConfig>,
    /// `HQC_NATIVE_SIGN_IN=1`: the routes of the native client's sign-in
    /// (`/api/native/login`, `/worker/native/token`, SPEC §6). Off by default: the exchange hands
    /// the front proxy's credential to an app.
    pub native_sign_in: bool,
    /// `HQC_AGENT_API=1`: an agent calls the hub's REST API as its session's owner with `hqc_api`
    /// (SPEC 0.314, [`crate::agent_api`]). Off by default.
    pub agent_api: bool,
    /// `HQC_SESSION_TITLES=0`: no `title.request` to the workers; a session the agent does not
    /// name is titled by the first line of its prompt ([`crate::titles`]). On by default.
    pub session_titles: bool,
    /// `HQC_ASR_URL`, `HQC_ASR_SAMPLE_RATE`, `HQC_ASR_MODEL`, `HQC_ASR_KEY`: the speech
    /// recognizer voice input relays audio to (SPEC 0.318, [`crate::voice`]). `None`: voice input is off.
    pub voice: Option<VoiceConfig>,
    /// The built web client (`client/dist`) served on `/`; `None`: the hub serves only the APIs.
    pub client_dir: Option<PathBuf>,
    pub timing: Timing,
    pub limits: Limits,
    pub artifacts: ArtifactConfig,
    /// `HQC_PUBLIC_ORIGINS`: the origins browsers reach the hub at (`https://hqc.example.com`),
    /// comma-separated. When set, `Origin` on `/api/*` is checked against this list instead of
    /// the request's `Host`, which a reverse proxy may rewrite (SPEC §20). Empty: the `Host`
    /// or `X-Forwarded-Host` of the request.
    pub public_origins: Vec<String>,
    /// `HQC_CLIENT_IP_HEADER`: the header a reverse proxy puts the client's address in
    /// (`X-Real-Ip` for Traefik). When set, per-address limits take the address from it (the
    /// TCP peer when it is absent), and neither `CF-Connecting-IP` nor `CF-IPCountry` is read
    /// (SPEC §20). `None`: `CF-Connecting-IP`, else the TCP peer. Required in OIDC mode.
    pub client_ip_header: Option<axum::http::HeaderName>,
    /// The remote MCP servers of owners (SPEC 0.235).
    pub mcp: McpConfig,
}

/// The recognizer of voice input (SPEC 0.318).
#[derive(Clone, PartialEq, Eq)]
pub struct VoiceConfig {
    /// `ws://` or `wss://` URL of the recognizer, used as it is.
    pub url: String,
    /// The PCM rate the recognizer expects, in Hz.
    pub sample_rate: u32,
    /// `HQC_ASR_MODEL`: the transcription model the hub names to the recognizer.
    pub model: Option<String>,
    /// `HQC_ASR_KEY`: sent as `Authorization: Bearer` on the handshake; never shown.
    pub key: Option<String>,
}

impl std::fmt::Debug for VoiceConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceConfig")
            .field("url", &self.url)
            .field("sample_rate", &self.sample_rate)
            .field("model", &self.model)
            .field("key", &self.key.as_ref().map(|_| "<set>"))
            .finish()
    }
}

pub const DEFAULT_ASR_SAMPLE_RATE: u32 = 24_000;
const ASR_SAMPLE_RATES: std::ops::RangeInclusive<u32> = 8_000..=48_000;

/// `HQC_ASR_URL` (a `ws://` or `wss://` URL; unset = voice input off), `HQC_ASR_SAMPLE_RATE`
/// (a whole number of Hz from 8000 to 48000, unset = [`DEFAULT_ASR_SAMPLE_RATE`]),
/// `HQC_ASR_MODEL` and `HQC_ASR_KEY` (both optional). The rate and the key are checked whether
/// the URL is set or not; the key's value is never in an error.
pub fn voice_from(
    url: Option<&str>,
    rate: Option<&str>,
    model: Option<&str>,
    key: Option<&str>,
) -> anyhow::Result<Option<VoiceConfig>> {
    let sample_rate = match rate.map(str::trim).filter(|v| !v.is_empty()) {
        None => DEFAULT_ASR_SAMPLE_RATE,
        Some(v) => v
            .parse::<u32>()
            .ok()
            .filter(|n| ASR_SAMPLE_RATES.contains(n))
            .with_context(|| {
                format!("HQC_ASR_SAMPLE_RATE={v}: expected a whole number from 8000 to 48000")
            })?,
    };
    let key = key.map(str::trim).filter(|v| !v.is_empty());
    if let Some(key) = key {
        if axum::http::HeaderValue::from_str(&format!("Bearer {key}")).is_err() {
            bail!("HQC_ASR_KEY: not usable in an Authorization header");
        }
    }
    let Some(url) = url.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if !(url.starts_with("ws://") || url.starts_with("wss://")) {
        bail!("HQC_ASR_URL={url}: expected a ws:// or wss:// URL");
    }
    Ok(Some(VoiceConfig {
        url: url.to_string(),
        sample_rate,
        model: model
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string),
        key: key.map(str::to_string),
    }))
}

/// `HQC_MCP_KEY` (SPEC 0.235).
#[derive(Clone, Default)]
pub struct McpConfig {
    /// 32 bytes, base64 or 64 hex digits: the key the headers of the owners' MCP servers are
    /// sealed with. `None`: the hub keeps no server with headers (`422 mcp_key_missing`).
    pub key: Option<[u8; 32]>,
}

/// `HQC_MCP_KEY`: 32 bytes as base64 or 64 hex digits.
fn mcp_key_from(v: Option<&str>) -> anyhow::Result<Option<[u8; 32]>> {
    let Some(v) = v.map(str::trim) else {
        return Ok(None);
    };
    let bytes = if v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()) {
        (0..32)
            .map(|i| u8::from_str_radix(&v[2 * i..2 * i + 2], 16))
            .collect::<Result<Vec<u8>, _>>()?
    } else {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(v)
            .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(v))
            .context("HQC_MCP_KEY: not base64 nor hex")?
    };
    let key: [u8; 32] = bytes.try_into().map_err(|_| {
        anyhow::anyhow!("HQC_MCP_KEY: 32 bytes are needed (openssl rand -base64 32)")
    })?;
    Ok(Some(key))
}

/// The artifact store and its signed links (SPEC §12).
#[derive(Clone)]
pub struct ArtifactConfig {
    /// `HQC_ARTIFACT_DIR`: content by sha256, `<dir>/<sha[0..2]>/<sha>`.
    pub dir: PathBuf,
    /// `HQC_ARTIFACT_PUBLIC_BASE`: origin of the artifact domain (`https://artifacts.<hub>`),
    /// outside Cloudflare Access. Signed links point there, HTML is shown inline only on it.
    /// `None`: links are relative to the hub and HTML is only downloaded.
    pub public_base: Option<String>,
    /// Largest artifact, in bytes (SPEC §12); `HQC_ARTIFACT_MAX_MB`, `u64::MAX` when it is off.
    /// Sent to the workers in `session.start`.
    pub max_bytes: u64,
    /// The most bytes of the artifacts of one input a worker downloads (SPEC §20);
    /// `HQC_INPUT_FILES_MAX_MB`, `u64::MAX` when it is off. Only the workers check it.
    pub max_input_bytes: u64,
    /// The most files in a published archive (SPEC §20), checked by the worker that packs it and
    /// by the hub that opens it; `HQC_PUBLISH_MAX_FILES`, the zip ceiling
    /// ([`hqc_proto::mcp::ZIP_MAX_ENTRIES`]) when it is off.
    pub publish_max_files: usize,
    /// The most bytes of a published archive, unpacked; `HQC_PUBLISH_MAX_MIB`, `u64::MAX` when it
    /// is off.
    pub publish_max_unpacked_bytes: u64,
    /// Lifetime of a signed link (SPEC §12: 10 minutes).
    pub link_ttl: Duration,
    /// HMAC key of signed links: `HQC_ARTIFACT_KEY`, else random per process (links of a
    /// previous run stop working; the client asks for a new one).
    pub key: Vec<u8>,
    /// `HQC_ARTIFACT_RETENTION_DAYS` (T21, default 30, `0` off): artifacts no event refers to
    /// and unused for this long are removed by a daily cleanup.
    pub retention: Option<Duration>,
    /// `HQC_PUBLISH_BASE` (since SPEC 0.209): origin of the domain published pages are served on
    /// (`https://view.example.net`), outside Cloudflare Access and apart from the hub and the
    /// artifact domain. `None`: `hqc_publish` is unavailable.
    pub publish_base: Option<String>,
}

pub const DEFAULT_ARTIFACT_RETENTION_DAYS: u64 = 30;

/// `HQC_ARTIFACT_RETENTION_DAYS`: whole days, 0 = never remove, unset = 30.
pub fn retention_from(v: Option<&str>) -> anyhow::Result<Option<Duration>> {
    let days = match v.map(str::trim).filter(|v| !v.is_empty()) {
        None => DEFAULT_ARTIFACT_RETENTION_DAYS,
        Some(v) => v
            .parse::<u64>()
            .with_context(|| format!("HQC_ARTIFACT_RETENTION_DAYS={v}: expected whole days"))?,
    };
    Ok((days > 0).then(|| Duration::from_secs(days * 86_400)))
}

impl ArtifactConfig {
    /// Defaults with a random key.
    pub fn new(dir: PathBuf) -> Self {
        let files = FileLimits::default();
        let mut key = vec![0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut key);
        Self {
            dir,
            public_base: None,
            max_bytes: files.max_artifact_bytes,
            max_input_bytes: files.max_input_bytes,
            publish_max_files: files.publish_max_files,
            publish_max_unpacked_bytes: files.publish_max_unpacked_bytes,
            link_ttl: Duration::from_secs(600),
            key,
            retention: Some(Duration::from_secs(
                DEFAULT_ARTIFACT_RETENTION_DAYS * 86_400,
            )),
            publish_base: None,
        }
    }

    /// The size limits a worker keeps in `session.start`, and `hqc_publish` is opened by.
    pub fn file_limits(&self) -> FileLimits {
        FileLimits {
            max_artifact_bytes: self.max_bytes,
            max_input_bytes: self.max_input_bytes,
            publish_max_files: self.publish_max_files,
            publish_max_unpacked_bytes: self.publish_max_unpacked_bytes,
        }
    }

    /// `host[:port]` of [`Self::public_base`], lowercase.
    pub fn public_host(&self) -> Option<String> {
        host_of(self.public_base.as_deref()?)
    }

    /// `host[:port]` of [`Self::publish_base`], lowercase.
    pub fn publish_host(&self) -> Option<String> {
        host_of(self.publish_base.as_deref()?)
    }
}

fn host_of(base: &str) -> Option<String> {
    let rest = base.split_once("://")?.1;
    Some(rest.trim_end_matches('/').to_ascii_lowercase())
}

/// `https://host`, or `http://` to a loopback host, without a user before the host; a path may
/// follow. The rule of `HQC_ARTIFACT_PUBLIC_BASE`, `HQC_PUBLIC_ORIGINS` and the `HQC_OIDC_*`
/// URLs.
fn is_https_or_loopback(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() || host.contains('@') {
        return false;
    }
    match scheme {
        "https" => true,
        "http" => crate::security::is_loopback_host(host),
        _ => false,
    }
}

/// `HQC_ARTIFACT_PUBLIC_BASE`: `https://host[:port]` (or `http://` on loopback), no path.
pub fn artifact_public_base(v: &str) -> anyhow::Result<String> {
    origin_base("HQC_ARTIFACT_PUBLIC_BASE", v)
}

/// `HQC_PUBLISH_BASE`: as [`artifact_public_base`].
pub fn publish_base(v: &str) -> anyhow::Result<String> {
    origin_base("HQC_PUBLISH_BASE", v)
}

fn origin_base(name: &str, v: &str) -> anyhow::Result<String> {
    let v = v.trim().trim_end_matches('/');
    let host = v.split_once("://").map(|x| x.1).unwrap_or("");
    if !is_https_or_loopback(v) || host.contains(['/', '?', '#', '@']) {
        bail!("{name}={v}: expected https://host[:port] (http only on loopback), without a path");
    }
    Ok(v.to_string())
}

/// The publication domain is none of the hub's own (SPEC §12): not the artifact domain, not an
/// origin of `HQC_PUBLIC_ORIGINS`.
fn check_publish_base(a: &ArtifactConfig, public_origins: &[String]) -> anyhow::Result<()> {
    let Some(host) = a.publish_host() else {
        return Ok(());
    };
    // Compared by the bare name, as requests are routed (`artifacts::host_is`).
    let name = crate::artifacts::host_name(&host);
    if a.public_host()
        .is_some_and(|h| crate::artifacts::host_name(&h) == name)
    {
        bail!("HQC_PUBLISH_BASE: the publication domain must not be the artifact domain");
    }
    if public_origins
        .iter()
        .any(|o| host_of(o).is_some_and(|h| crate::artifacts::host_name(&h) == name))
    {
        bail!("HQC_PUBLISH_BASE: the publication domain must not be the hub's own");
    }
    Ok(())
}

/// Limits of the unauthenticated `/worker/*` routes and of push subscriptions (SPEC §20).
/// Per-address limits use [`crate::security::ClientIp`].
#[derive(Clone, Debug)]
pub struct Limits {
    /// `POST /worker/enroll` per address and minute.
    pub enroll_per_min: usize,
    /// Unconfirmed enrollment codes per address.
    pub enroll_active_per_ip: i64,
    /// Unconfirmed enrollment codes in total.
    pub enroll_active_total: i64,
    /// `POST /worker/enroll/poll` per address and minute.
    pub poll_per_min: usize,
    /// `/worker/ws` attempts with a bad token per address and minute; then 429 without a
    /// database lookup.
    pub ws_auth_failures_per_min: usize,
    /// `/worker/ws` token lookups in flight at once; more get 503.
    pub ws_auth_concurrency: usize,
    /// Push subscriptions per user.
    pub push_subs_per_user: i64,
    /// Open `worker.approval.request` per worker; more get `error invalid_frame` (SPEC §20).
    pub worker_approvals_open: i64,
    /// Sessions the mirror may create per worker in 24 h (SPEC §9.2, §20);
    /// `HQC_MIRROR_SESSIONS_PER_DAY`.
    pub mirror_sessions_per_day: i64,
    /// Sessions of a workspace created by the mirror, in total (SPEC §9.2, §20);
    /// `HQC_MIRROR_SESSIONS_PER_WORKSPACE`, `i64::MAX` when it is off.
    pub mirror_sessions_per_workspace: i64,
    /// `fs.*` requests in flight per worker; more get `429 worker_busy` (SPEC §20).
    pub worker_fs_concurrency: usize,
    /// `mcp.call` per calling session and minute; more get `limit_exceeded` (SPEC §20);
    /// `HQC_MCP_CALLS_PER_SESSION_MIN`.
    pub mcp_calls_per_session_min: usize,
    /// `mcp.call` per worker and minute, counted before the token is looked up;
    /// `HQC_MCP_CALLS_PER_WORKER_MIN`.
    pub mcp_calls_per_worker_min: usize,
    /// Open `hqc_ask`s of one session; `HQC_OPEN_ASKS_PER_SESSION`, `i64::MAX` when it is off.
    pub open_asks_per_session: i64,
    /// Asks nested in one chain (SPEC §7.1); `HQC_ASK_DEPTH`. A chain's `depth` stops growing at
    /// 255, so `u8::MAX` is the limit turned off.
    pub ask_depth: u8,
    /// Peer messages (`hqc_send`, `hqc_ask`, the prompt of `hqc_spawn`) a session sends per
    /// minute; `HQC_PEER_MESSAGES_PER_SESSION_MIN`, `usize::MAX` when it is off.
    pub peer_messages_per_session_min: usize,
    /// The send buffer of one session (SPEC §7.1) keeps at most this many messages;
    /// `HQC_PEER_BUFFER_MESSAGES`, `i64::MAX` when it is off ...
    pub peer_buffer_messages: i64,
    /// ... and at most this many bytes of their texts; `HQC_PEER_BUFFER_KB`, `u64::MAX` when it is
    /// off.
    pub peer_buffer_bytes: u64,
    /// Peer messages in one chain, in total (SPEC §7.1); `HQC_PEER_MESSAGES_PER_CHAIN`,
    /// `i64::MAX` when it is off.
    pub peer_messages_per_chain: i64,
    /// Peer messages one after another in one chain (its `hops`), and posts of a room's
    /// conversation after the owner's or a non-member's message (SPEC §7.1, §7.1.1);
    /// `HQC_PEER_HOPS_PER_CHAIN`, `u8::MAX` when it is off.
    pub peer_hops_per_chain: u8,
    /// Sessions spawned in one chain (SPEC §7.1); `HQC_SPAWNS_PER_CHAIN` ...
    pub spawns_per_chain: i64,
    /// ... and per owner in the last hour; `HQC_SPAWNS_PER_HOUR`. Both `i64::MAX` when off.
    pub spawns_per_hour: i64,
    /// Searches (`GET /api/search`, `hqc_search_history`) per owner and minute;
    /// `HQC_SEARCHES_PER_OWNER_MIN` ...
    pub searches_per_owner_min: usize,
    /// ... of which fuzzy ones.
    pub fuzzy_searches_per_owner_min: usize,
    /// Searches running at once on the hub; more are refused; `HQC_SEARCH_CONCURRENCY`.
    pub search_concurrency: usize,
    /// Runs of scheduled messages and of triggers sent per owner and hour (SPEC §16); more are
    /// skipped; `HQC_SCHEDULE_RUNS_PER_HOUR`, `usize::MAX` when it is off.
    pub schedule_runs_per_owner_hour: usize,
    /// The shortest gap between two runs of a schedule's `cron`; `HQC_SCHEDULE_MIN_INTERVAL_MIN`,
    /// zero when it is off.
    pub schedule_min_interval: TimeDelta,
    /// Schedules of one owner that may still run (`next_run` set, paused ones included);
    /// `HQC_SCHEDULES_PER_OWNER`, `i64::MAX` when it is off.
    pub schedules_per_owner: i64,
    /// Agent reactions (`hqc_react`) a session sends per minute; `HQC_AGENT_REACTIONS_PER_MIN`,
    /// `usize::MAX` when it is off.
    pub agent_reactions_per_min: usize,
    /// Most sessions one `hqc_list_sessions` returns; `HQC_LIST_SESSIONS_MAX`, `usize::MAX` when
    /// it is off.
    pub list_sessions_max: usize,
    /// Bytes a worker uploads with `PUT /worker/artifacts` per hour;
    /// `HQC_WORKER_UPLOAD_MB_PER_HOUR`, `u64::MAX` when it is off.
    pub worker_upload_bytes_per_hour: u64,
    /// The share of a usage window, in percent, from which the chat shows the limit bar above
    /// the input (`Me::limit_notice_percent`, SPEC §6), `0` no bar; `HQC_LIMIT_NOTICE_PERCENT`.
    pub limit_notice_percent: u8,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            enroll_per_min: 10,
            enroll_active_per_ip: 10,
            enroll_active_total: 1000,
            poll_per_min: 60,
            ws_auth_failures_per_min: 20,
            ws_auth_concurrency: 16,
            push_subs_per_user: 10,
            worker_approvals_open: 20,
            mirror_sessions_per_day: DEFAULT_MIRROR_SESSIONS_PER_DAY,
            mirror_sessions_per_workspace: 2000,
            worker_fs_concurrency: 4,
            mcp_calls_per_session_min: DEFAULT_MCP_CALLS_PER_SESSION_MIN,
            mcp_calls_per_worker_min: DEFAULT_MCP_CALLS_PER_WORKER_MIN,
            open_asks_per_session: 5,
            ask_depth: 3,
            peer_messages_per_session_min: 20,
            peer_buffer_messages: 50,
            peer_buffer_bytes: 64 * 1024,
            peer_messages_per_chain: DEFAULT_PEER_MESSAGES_PER_CHAIN,
            peer_hops_per_chain: DEFAULT_PEER_HOPS_PER_CHAIN,
            spawns_per_chain: DEFAULT_SPAWNS_PER_CHAIN,
            spawns_per_hour: DEFAULT_SPAWNS_PER_HOUR,
            searches_per_owner_min: DEFAULT_SEARCHES_PER_OWNER_MIN,
            fuzzy_searches_per_owner_min: 10,
            search_concurrency: DEFAULT_SEARCH_CONCURRENCY,
            schedule_runs_per_owner_hour: 60,
            schedule_min_interval: TimeDelta::minutes(5),
            schedules_per_owner: 100,
            agent_reactions_per_min: 30,
            list_sessions_max: 200,
            worker_upload_bytes_per_hour: 2_000_000_000,
            limit_notice_percent: DEFAULT_LIMIT_NOTICE_PERCENT,
        }
    }
}

/// How people are authenticated on `/api/*` (SPEC §6, §20).
#[derive(Clone, Debug)]
pub enum AuthConfig {
    /// Cloudflare Access: the `Cf-Access-Jwt-Assertion` JWT, checked against the team's JWKS.
    Access {
        /// `<team>.cloudflareaccess.com`; the issuer is `https://<team_domain>`.
        team_domain: String,
        /// The Access application audience tag.
        aud: String,
        /// Override of `https://<team_domain>/cdn-cgi/access/certs`; tests only.
        jwks_url: Option<String>,
    },
    /// An OIDC provider behind a reverse proxy (oauth2-proxy with Keycloak, for example): the
    /// ID token from `Authorization: Bearer`, checked against the provider's JWKS.
    Oidc {
        /// The exact expected `iss` (`https://auth.example.com/realms/<realm>`).
        issuer: String,
        /// The expected `aud`: the client id.
        aud: String,
        /// The provider's JWKS (no discovery).
        jwks_url: String,
        /// `HQC_OIDC_ALLOWED_EMAILS`: the only emails let in, trimmed and lowercase; not empty.
        allowed_emails: Vec<String>,
    },
    /// Local development without Access: every request is this user. Only with `HQC_DEV=1`.
    Dev { email: String },
}

/// VAPID keys for Web Push (SPEC §16), base64url without padding as most generators print them.
#[derive(Clone)]
pub struct VapidConfig {
    pub private_key: String,
    pub public_key: String,
    /// `sub` claim, `mailto:` or `https:` URL.
    pub subject: String,
}

impl std::fmt::Debug for VapidConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VapidConfig")
            .field("public_key", &self.public_key)
            .field("subject", &self.subject)
            .finish_non_exhaustive()
    }
}

/// An APNs token-based key (SPEC §16): the `.p8` key from the Apple Developer account, its
/// key id, the team id, and the topic (the native app's bundle id).
#[derive(Clone)]
pub struct ApnsConfig {
    pub key_pem: String,
    pub key_id: String,
    pub team_id: String,
    pub topic: String,
}

impl std::fmt::Debug for ApnsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApnsConfig")
            .field("key_id", &self.key_id)
            .field("team_id", &self.team_id)
            .field("topic", &self.topic)
            .finish_non_exhaustive()
    }
}

/// A Google service account allowed to send FCM messages for the Firebase project (SPEC §16):
/// the fields of its JSON key the hub uses.
#[derive(Clone)]
pub struct FcmConfig {
    pub project_id: String,
    pub client_email: String,
    pub private_key: String,
}

impl std::fmt::Debug for FcmConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FcmConfig")
            .field("project_id", &self.project_id)
            .field("client_email", &self.client_email)
            .finish_non_exhaustive()
    }
}

/// The service account's JSON key as Google hands it out.
pub fn fcm_from(json: &str) -> anyhow::Result<FcmConfig> {
    let v: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| anyhow::anyhow!("the FCM credentials are not JSON: {e}"))?;
    let field = |k: &str| {
        v[k].as_str()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "the FCM credentials have no {k}: use the service account's JSON key"
                )
            })
    };
    if v["type"].as_str() != Some("service_account") {
        bail!("the FCM credentials are not a service account's JSON key");
    }
    let project_id = field("project_id")?;
    if !project_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        bail!("the FCM credentials' project_id is not a project id");
    }
    let private_key = field("private_key")?;
    // Checked here, so a bad key stops the hub at start as malformed JSON does.
    jsonwebtoken::EncodingKey::from_rsa_pem(private_key.as_bytes()).map_err(|e| {
        anyhow::anyhow!("the FCM service account's private_key is not an RSA key in PEM: {e}")
    })?;
    Ok(FcmConfig {
        project_id,
        client_email: field("client_email")?,
        private_key,
    })
}

#[derive(Clone, Debug)]
pub struct Timing {
    /// WebSocket ping interval to workers and clients (SPEC §5: heartbeat 20 s).
    pub heartbeat: Duration,
    /// A worker connection with no traffic for this long is dropped.
    pub worker_idle_timeout: Duration,
    /// Delay before re-sending `session.start` after a retryable failure.
    pub start_retry_delay: Duration,
    /// Failed starts in a row before pending input is marked `failed` (SPEC §5.2).
    pub max_start_failures: i32,
    /// How often expired approval / clarify requests are looked for.
    pub expiry_interval: Duration,
    /// Lifetime of an enrollment code (SPEC §5.1).
    pub enroll_ttl: Duration,
    /// `ask_timeout_s` in `session.start` (SPEC §7.1): how long an `hqc_ask` and the calls that
    /// wait for the owner wait, which the worker's MCP tool timeout follows; `HQC_ASK_TIMEOUT_S`,
    /// it cannot be off.
    pub ask_timeout_s: u32,
    /// A `running` session with no event from its worker for this long loses its turn
    /// (SPEC §17.3); `HQC_TURN_WATCHDOG_S`, `None` (0) turns the watchdog off. Checked every
    /// `expiry_interval`.
    pub turn_watchdog: Option<Duration>,
    /// How long the hub waits for the worker's answer to `title.request` (T24, SPEC §3
    /// Session) before the title comes from the first prompt.
    pub title_request: Duration,
    /// Voice input (SPEC §20): how long the hub waits for the recognizer to accept the
    /// connection and show its first event (`session.created`).
    pub voice_connect: Duration,
    /// Voice input: a dictation whose client sent nothing for this long, and has not
    /// stopped, is taken as lost: both sockets close without `done`.
    pub voice_idle: Duration,
    /// Voice input: how long after `stop` the hub waits for the recognizer's next event (the
    /// last words); each event starts the wait again.
    pub voice_finish: Duration,
    /// Voice input: how often the hub sends the client `alive` while the dictation runs.
    pub voice_alive: Duration,
    /// A move to another worker ends when nothing came for this long from the worker that has
    /// a request of the move open (`session.export`, `session.import`).
    pub move_stall: Duration,
    /// A part of a moving conversation file that stops for this long between two pieces of
    /// its body is dropped; the worker puts it again.
    pub move_part_stall: Duration,
    /// How long a move waits for the new worker to answer `session.start`.
    pub move_start_wait: Duration,
    /// How long a move waits for a worker to answer `session.drop_transcript`, and a size
    /// query to answer `session.transcript_size`.
    pub move_answer_wait: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            heartbeat: Duration::from_secs(20),
            worker_idle_timeout: Duration::from_secs(60),
            start_retry_delay: Duration::from_secs(2),
            max_start_failures: 3,
            expiry_interval: Duration::from_secs(1),
            enroll_ttl: Duration::from_secs(600),
            ask_timeout_s: 600,
            turn_watchdog: Some(Duration::from_secs(DEFAULT_TURN_WATCHDOG_S)),
            title_request: Duration::from_secs(30),
            voice_connect: Duration::from_secs(5),
            voice_idle: Duration::from_secs(60),
            voice_finish: Duration::from_secs(30),
            voice_alive: Duration::from_secs(5),
            move_stall: Duration::from_secs(300),
            move_part_stall: Duration::from_secs(60),
            move_start_wait: Duration::from_secs(60),
            move_answer_wait: Duration::from_secs(30),
        }
    }
}

pub const DEFAULT_TURN_WATCHDOG_S: u64 = 900;

/// `HQC_TURN_WATCHDOG_S`: whole seconds, 0 = off, unset = [`DEFAULT_TURN_WATCHDOG_S`].
pub fn turn_watchdog_from(v: Option<&str>) -> anyhow::Result<Option<Duration>> {
    let secs = match v.map(str::trim).filter(|v| !v.is_empty()) {
        None => DEFAULT_TURN_WATCHDOG_S,
        Some(v) => v
            .parse::<u64>()
            .with_context(|| format!("HQC_TURN_WATCHDOG_S={v}: expected whole seconds"))?,
    };
    Ok((secs > 0).then(|| Duration::from_secs(secs)))
}

pub const DEFAULT_MIRROR_SESSIONS_PER_DAY: i64 = 200;

/// `HQC_MIRROR_SESSIONS_PER_DAY`: a whole number of sessions, unset =
/// [`DEFAULT_MIRROR_SESSIONS_PER_DAY`]; `0` imports no new transcript, known ones go on.
pub fn mirror_sessions_per_day_from(v: Option<&str>) -> anyhow::Result<i64> {
    match v.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(DEFAULT_MIRROR_SESSIONS_PER_DAY),
        Some(v) => Ok(i64::from(v.parse::<u32>().with_context(|| {
            format!("HQC_MIRROR_SESSIONS_PER_DAY={v}: expected a whole number of sessions")
        })?)),
    }
}

pub const DEFAULT_MCP_CALLS_PER_SESSION_MIN: usize = 60;
pub const DEFAULT_MCP_CALLS_PER_WORKER_MIN: usize = 300;
pub const DEFAULT_SEARCHES_PER_OWNER_MIN: usize = 30;
pub const DEFAULT_SEARCH_CONCURRENCY: usize = 4;

/// A rate or concurrency limit from the variable `name`: a whole number from 1, unset or blank
/// = `default`.
pub fn limit_from(name: &str, default: usize, v: Option<&str>) -> anyhow::Result<usize> {
    match v.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(default),
        Some(v) => v
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .with_context(|| format!("{name}={v}: expected a whole number from 1")),
    }
}

/// Whether a limit's variable turns it off: `0` or `off` in any case.
fn limit_off(v: &str) -> bool {
    v == "0" || v.eq_ignore_ascii_case("off")
}

pub const DEFAULT_PEER_MESSAGES_PER_CHAIN: i64 = 50;
pub const DEFAULT_SPAWNS_PER_CHAIN: i64 = 5;
pub const DEFAULT_SPAWNS_PER_HOUR: i64 = 20;
pub const DEFAULT_PEER_HOPS_PER_CHAIN: u8 = 20;

const KB: u64 = 1024;
const MB: u64 = 1_000_000;
const MIB: u64 = 1 << 20;

/// The value of the variable `name` of a limit that can be off: unset or blank = `default`; `0` or
/// `off` = `off`, the value of no limit (mostly the largest value of the type); else what `parse`
/// reads, and when it reads nothing, an error that names the variable and says what is
/// `expected`.
fn limit_value<T>(
    name: &str,
    default: T,
    off: T,
    expected: &str,
    v: Option<&str>,
    parse: impl Fn(&str) -> Option<T>,
) -> anyhow::Result<T> {
    match v.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(default),
        Some(v) if limit_off(v) => Ok(off),
        Some(v) => {
            parse(v).with_context(|| format!("{name}={v}: expected {expected}, or 0 or off"))
        }
    }
}

/// A count limit from the variable `name` (`HQC_PEER_MESSAGES_PER_CHAIN`, `HQC_SPAWNS_PER_CHAIN`,
/// `HQC_SPAWNS_PER_HOUR`, ...): a whole number from 1; `0` or `off` is no limit, `i64::MAX`;
/// unset or blank = `default`.
pub fn count_limit_from(name: &str, default: i64, v: Option<&str>) -> anyhow::Result<i64> {
    limit_value(name, default, i64::MAX, "a whole number from 1", v, |v| {
        v.parse::<u32>().ok().filter(|n| *n > 0).map(i64::from)
    })
}

/// A limit counted in a `usize`, a rate or a number of items, from the variable `name`
/// (`HQC_PEER_MESSAGES_PER_SESSION_MIN`, `HQC_LIST_SESSIONS_MAX`, ...): as [`count_limit_from`],
/// off is `usize::MAX`.
pub fn usize_limit_from(name: &str, default: usize, v: Option<&str>) -> anyhow::Result<usize> {
    limit_value(name, default, usize::MAX, "a whole number from 1", v, |v| {
        v.parse::<usize>().ok().filter(|n| *n > 0)
    })
}

/// `HQC_PUBLISH_MAX_FILES`: a whole number from 1 to [`hqc_proto::mcp::ZIP_MAX_ENTRIES`], the
/// entries a plain zip archive takes (the hub reads no zip64); `0` or `off` is that ceiling.
pub fn publish_files_from(name: &str, default: usize, v: Option<&str>) -> anyhow::Result<usize> {
    limit_value(
        name,
        default,
        hqc_proto::mcp::ZIP_MAX_ENTRIES,
        &format!(
            "a whole number from 1 to {}",
            hqc_proto::mcp::ZIP_MAX_ENTRIES
        ),
        v,
        |v| {
            v.parse::<usize>()
                .ok()
                .filter(|n| (1..=hqc_proto::mcp::ZIP_MAX_ENTRIES).contains(n))
        },
    )
}

/// A limit of a chain from the variable `name` (`HQC_PEER_HOPS_PER_CHAIN`, `HQC_ASK_DEPTH`): a
/// whole number from 1 to 254; `0` or `off` is no limit, `u8::MAX`: a chain's `hops` and `depth`
/// stop growing at 255, so they never pass it.
pub fn chain_limit_from(name: &str, default: u8, v: Option<&str>) -> anyhow::Result<u8> {
    limit_value(
        name,
        default,
        u8::MAX,
        "a whole number from 1 to 254",
        v,
        |v| v.parse::<u8>().ok().filter(|n| (1..=254).contains(n)),
    )
}

/// A size limit from the variable `name` (`HQC_ARTIFACT_MAX_MB`, ...), in bytes: a whole number
/// of `unit` bytes from 1 (`1_000_000` for MB, `1024` for KB, `1 << 20` for MiB); `0` or `off`
/// is no limit, `u64::MAX`; unset or blank = `default` bytes. A size that does not fit in 64 bits
/// is refused.
pub fn size_limit_from(
    name: &str,
    default: u64,
    unit: u64,
    v: Option<&str>,
) -> anyhow::Result<u64> {
    limit_value(name, default, u64::MAX, "a whole number from 1", v, |v| {
        v.parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
            .and_then(|n| n.checked_mul(unit))
    })
}

/// `HQC_ASK_TIMEOUT_S`: whole seconds from 1, unset or blank = `default`. It cannot be off: the
/// worker's MCP tool timeout is this plus a minute.
pub fn ask_timeout_from(default: u32, v: Option<&str>) -> anyhow::Result<u32> {
    match v.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(default),
        Some(v) => v
            .parse::<u32>()
            .ok()
            .filter(|n| *n > 0)
            .with_context(|| format!("HQC_ASK_TIMEOUT_S={v}: expected whole seconds from 1")),
    }
}

/// `HQC_SCHEDULE_MIN_INTERVAL_MIN`: whole minutes from 1, unset or blank = `default`; `0` or `off`
/// is no minimum, a zero gap.
pub fn min_interval_from(default: TimeDelta, v: Option<&str>) -> anyhow::Result<TimeDelta> {
    limit_value(
        "HQC_SCHEDULE_MIN_INTERVAL_MIN",
        default,
        TimeDelta::zero(),
        "whole minutes from 1",
        v,
        |v| {
            v.parse::<u32>()
                .ok()
                .filter(|n| *n > 0)
                .map(|n| TimeDelta::minutes(i64::from(n)))
        },
    )
}

pub const DEFAULT_LIMIT_NOTICE_PERCENT: u8 = 70;

/// `HQC_LIMIT_NOTICE_PERCENT`: a whole number from 0 to 100, unset =
/// [`DEFAULT_LIMIT_NOTICE_PERCENT`]; `0` shows no limit bar.
pub fn limit_notice_percent_from(v: Option<&str>) -> anyhow::Result<u8> {
    match v.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(DEFAULT_LIMIT_NOTICE_PERCENT),
        Some(v) => v.parse::<u8>().ok().filter(|n| *n <= 100).with_context(|| {
            format!("HQC_LIMIT_NOTICE_PERCENT={v}: expected a whole number from 0 to 100")
        }),
    }
}

impl Config {
    /// Variables: `HQC_DATABASE_URL`, `HQC_HUB_LISTEN`, `HQC_ACCESS_TEAM_DOMAIN`,
    /// `HQC_ACCESS_AUD`, `HQC_OIDC_ISSUER`, `HQC_OIDC_AUD`, `HQC_OIDC_JWKS_URL`,
    /// `HQC_OIDC_ALLOWED_EMAILS`, `HQC_DEV`, `HQC_DEV_USER`, `HQC_VAPID_PRIVATE`,
    /// `HQC_VAPID_PUBLIC`, `HQC_VAPID_SUBJECT`, `HQC_CLIENT_DIR`, `HQC_TURN_WATCHDOG_S`,
    /// `HQC_ARTIFACT_DIR`, `HQC_ARTIFACT_PUBLIC_BASE`, `HQC_ARTIFACT_KEY`,
    /// `HQC_ARTIFACT_RETENTION_DAYS`, `HQC_PUBLISH_BASE`, `HQC_PUBLIC_ORIGINS`,
    /// `HQC_CLIENT_IP_HEADER`, `HQC_MIRROR_SESSIONS_PER_DAY`, `HQC_PEER_MESSAGES_PER_CHAIN`,
    /// `HQC_PEER_HOPS_PER_CHAIN`, `HQC_SPAWNS_PER_CHAIN`, `HQC_SPAWNS_PER_HOUR`,
    /// `HQC_LIMIT_NOTICE_PERCENT`, `HQC_MCP_CALLS_PER_SESSION_MIN`,
    /// `HQC_MCP_CALLS_PER_WORKER_MIN`, `HQC_SEARCHES_PER_OWNER_MIN`, `HQC_SEARCH_CONCURRENCY`,
    /// `HQC_ASR_URL`, `HQC_ASR_SAMPLE_RATE`, `HQC_ASR_MODEL`, `HQC_ASR_KEY`, and the limits of
    /// [`Limits`], [`Timing::ask_timeout_s`] and [`ArtifactConfig`] named in their fields.
    pub fn from_env() -> anyhow::Result<Self> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let database_url = var("HQC_DATABASE_URL").context("HQC_DATABASE_URL is not set")?;
        let listen = var("HQC_HUB_LISTEN").unwrap_or_else(|| "127.0.0.1:8080".into());
        let auth = auth_from(var, &listen)?;

        let vapid = match (var("HQC_VAPID_PRIVATE"), var("HQC_VAPID_PUBLIC")) {
            (Some(private_key), Some(public_key)) => Some(VapidConfig {
                private_key,
                public_key,
                subject: var("HQC_VAPID_SUBJECT").unwrap_or_else(|| "mailto:hqc@localhost".into()),
            }),
            (None, None) => None,
            _ => bail!("set both HQC_VAPID_PRIVATE and HQC_VAPID_PUBLIC, or neither"),
        };

        let apns_key = match (var("HQC_APNS_KEY"), var("HQC_APNS_KEY_FILE")) {
            (Some(_), Some(_)) => bail!("set HQC_APNS_KEY or HQC_APNS_KEY_FILE, not both"),
            (Some(k), None) => Some(k.replace("\\n", "\n")),
            (None, Some(f)) => Some(
                std::fs::read_to_string(&f)
                    .map_err(|e| anyhow::anyhow!("HQC_APNS_KEY_FILE {f}: {e}"))?,
            ),
            (None, None) => None,
        };
        let apns = match (
            apns_key,
            var("HQC_APNS_KEY_ID"),
            var("HQC_APNS_TEAM_ID"),
            var("HQC_APNS_TOPIC"),
        ) {
            (Some(key_pem), Some(key_id), Some(team_id), Some(topic)) => Some(ApnsConfig {
                key_pem,
                key_id,
                team_id,
                topic,
            }),
            (None, None, None, None) => None,
            _ => bail!(
                "set all of HQC_APNS_KEY (or HQC_APNS_KEY_FILE), HQC_APNS_KEY_ID, HQC_APNS_TEAM_ID and HQC_APNS_TOPIC, or none"
            ),
        };

        let apns_relay_url = match var("HQC_APNS_RELAY_URL") {
            Some(u) => {
                let u = u.trim_end_matches('/').to_string();
                let parsed = reqwest::Url::parse(&u)
                    .map_err(|e| anyhow::anyhow!("HQC_APNS_RELAY_URL {u}: {e}"))?;
                let loopback =
                    matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
                if parsed.scheme() != "https" && !(parsed.scheme() == "http" && loopback) {
                    bail!("HQC_APNS_RELAY_URL must be https:// (http:// only to a loopback host)");
                }
                if apns.is_some() {
                    bail!("set HQC_APNS_KEY* or HQC_APNS_RELAY_URL, not both");
                }
                Some(u)
            }
            None => None,
        };
        let apns_relay_serve = var("HQC_APNS_RELAY").as_deref() == Some("1");
        let fcm = match (var("HQC_FCM_CREDENTIALS"), var("HQC_FCM_CREDENTIALS_FILE")) {
            (Some(_), Some(_)) => {
                bail!("set HQC_FCM_CREDENTIALS or HQC_FCM_CREDENTIALS_FILE, not both")
            }
            (Some(j), None) => Some(fcm_from(&j)?),
            (None, Some(f)) => {
                Some(fcm_from(&std::fs::read_to_string(&f).map_err(|e| {
                    anyhow::anyhow!("HQC_FCM_CREDENTIALS_FILE {f}: {e}")
                })?)?)
            }
            (None, None) => None,
        };
        let native_sign_in = var("HQC_NATIVE_SIGN_IN").as_deref() == Some("1");
        let agent_api = var("HQC_AGENT_API").as_deref() == Some("1");
        let session_titles = var("HQC_SESSION_TITLES").as_deref() != Some("0");
        let voice = voice_from(
            var("HQC_ASR_URL").as_deref(),
            var("HQC_ASR_SAMPLE_RATE").as_deref(),
            var("HQC_ASR_MODEL").as_deref(),
            var("HQC_ASR_KEY").as_deref(),
        )?;
        if apns_relay_serve && apns.is_none() {
            bail!("HQC_APNS_RELAY=1 needs the APNs key (HQC_APNS_KEY*, HQC_APNS_KEY_ID, HQC_APNS_TEAM_ID, HQC_APNS_TOPIC)");
        }

        let client_dir = var("HQC_CLIENT_DIR").map(PathBuf::from);
        if let Some(dir) = &client_dir {
            if !dir.join("index.html").is_file() {
                bail!(
                    "HQC_CLIENT_DIR={}: no index.html (build the client: npm run build in client/)",
                    dir.display()
                );
            }
        }

        let mut artifacts = ArtifactConfig::new(
            var("HQC_ARTIFACT_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("artifacts")),
        );
        artifacts.public_base = var("HQC_ARTIFACT_PUBLIC_BASE")
            .map(|v| artifact_public_base(&v))
            .transpose()?;
        if let Some(k) = var("HQC_ARTIFACT_KEY") {
            if k.len() < 32 {
                bail!("HQC_ARTIFACT_KEY: at least 32 characters");
            }
            artifacts.key = k.into_bytes();
        }
        artifacts.retention = retention_from(var("HQC_ARTIFACT_RETENTION_DAYS").as_deref())?;
        artifacts.publish_base = var("HQC_PUBLISH_BASE")
            .map(|v| publish_base(&v))
            .transpose()?;
        let public_origins = public_origins(var("HQC_PUBLIC_ORIGINS").as_deref())?;
        check_publish_base(&artifacts, &public_origins)?;
        artifacts.max_bytes = size_limit_from(
            "HQC_ARTIFACT_MAX_MB",
            artifacts.max_bytes,
            MB,
            var("HQC_ARTIFACT_MAX_MB").as_deref(),
        )?;
        artifacts.max_input_bytes = size_limit_from(
            "HQC_INPUT_FILES_MAX_MB",
            artifacts.max_input_bytes,
            MB,
            var("HQC_INPUT_FILES_MAX_MB").as_deref(),
        )?;
        artifacts.publish_max_files = publish_files_from(
            "HQC_PUBLISH_MAX_FILES",
            artifacts.publish_max_files,
            var("HQC_PUBLISH_MAX_FILES").as_deref(),
        )?;
        artifacts.publish_max_unpacked_bytes = size_limit_from(
            "HQC_PUBLISH_MAX_MIB",
            artifacts.publish_max_unpacked_bytes,
            MIB,
            var("HQC_PUBLISH_MAX_MIB").as_deref(),
        )?;
        let timing = Timing::default();
        let defaults = Limits::default();
        std::fs::create_dir_all(&artifacts.dir).with_context(|| {
            format!(
                "HQC_ARTIFACT_DIR={}: cannot create",
                artifacts.dir.display()
            )
        })?;

        Ok(Self {
            database_url,
            listen,
            auth,
            vapid,
            apns,
            apns_relay_url,
            apns_relay_serve,
            fcm,
            native_sign_in,
            agent_api,
            session_titles,
            voice,
            client_dir,
            timing: Timing {
                turn_watchdog: turn_watchdog_from(var("HQC_TURN_WATCHDOG_S").as_deref())?,
                ask_timeout_s: ask_timeout_from(
                    timing.ask_timeout_s,
                    var("HQC_ASK_TIMEOUT_S").as_deref(),
                )?,
                ..timing
            },
            limits: Limits {
                mirror_sessions_per_day: mirror_sessions_per_day_from(
                    var("HQC_MIRROR_SESSIONS_PER_DAY").as_deref(),
                )?,
                peer_messages_per_chain: count_limit_from(
                    "HQC_PEER_MESSAGES_PER_CHAIN",
                    DEFAULT_PEER_MESSAGES_PER_CHAIN,
                    var("HQC_PEER_MESSAGES_PER_CHAIN").as_deref(),
                )?,
                peer_hops_per_chain: chain_limit_from(
                    "HQC_PEER_HOPS_PER_CHAIN",
                    DEFAULT_PEER_HOPS_PER_CHAIN,
                    var("HQC_PEER_HOPS_PER_CHAIN").as_deref(),
                )?,
                ask_depth: chain_limit_from(
                    "HQC_ASK_DEPTH",
                    defaults.ask_depth,
                    var("HQC_ASK_DEPTH").as_deref(),
                )?,
                open_asks_per_session: count_limit_from(
                    "HQC_OPEN_ASKS_PER_SESSION",
                    defaults.open_asks_per_session,
                    var("HQC_OPEN_ASKS_PER_SESSION").as_deref(),
                )?,
                peer_messages_per_session_min: usize_limit_from(
                    "HQC_PEER_MESSAGES_PER_SESSION_MIN",
                    defaults.peer_messages_per_session_min,
                    var("HQC_PEER_MESSAGES_PER_SESSION_MIN").as_deref(),
                )?,
                peer_buffer_messages: count_limit_from(
                    "HQC_PEER_BUFFER_MESSAGES",
                    defaults.peer_buffer_messages,
                    var("HQC_PEER_BUFFER_MESSAGES").as_deref(),
                )?,
                peer_buffer_bytes: size_limit_from(
                    "HQC_PEER_BUFFER_KB",
                    defaults.peer_buffer_bytes,
                    KB,
                    var("HQC_PEER_BUFFER_KB").as_deref(),
                )?,
                schedule_runs_per_owner_hour: usize_limit_from(
                    "HQC_SCHEDULE_RUNS_PER_HOUR",
                    defaults.schedule_runs_per_owner_hour,
                    var("HQC_SCHEDULE_RUNS_PER_HOUR").as_deref(),
                )?,
                schedule_min_interval: min_interval_from(
                    defaults.schedule_min_interval,
                    var("HQC_SCHEDULE_MIN_INTERVAL_MIN").as_deref(),
                )?,
                schedules_per_owner: count_limit_from(
                    "HQC_SCHEDULES_PER_OWNER",
                    defaults.schedules_per_owner,
                    var("HQC_SCHEDULES_PER_OWNER").as_deref(),
                )?,
                agent_reactions_per_min: usize_limit_from(
                    "HQC_AGENT_REACTIONS_PER_MIN",
                    defaults.agent_reactions_per_min,
                    var("HQC_AGENT_REACTIONS_PER_MIN").as_deref(),
                )?,
                list_sessions_max: usize_limit_from(
                    "HQC_LIST_SESSIONS_MAX",
                    defaults.list_sessions_max,
                    var("HQC_LIST_SESSIONS_MAX").as_deref(),
                )?,
                worker_upload_bytes_per_hour: size_limit_from(
                    "HQC_WORKER_UPLOAD_MB_PER_HOUR",
                    defaults.worker_upload_bytes_per_hour,
                    MB,
                    var("HQC_WORKER_UPLOAD_MB_PER_HOUR").as_deref(),
                )?,
                mirror_sessions_per_workspace: count_limit_from(
                    "HQC_MIRROR_SESSIONS_PER_WORKSPACE",
                    defaults.mirror_sessions_per_workspace,
                    var("HQC_MIRROR_SESSIONS_PER_WORKSPACE").as_deref(),
                )?,
                spawns_per_chain: count_limit_from(
                    "HQC_SPAWNS_PER_CHAIN",
                    DEFAULT_SPAWNS_PER_CHAIN,
                    var("HQC_SPAWNS_PER_CHAIN").as_deref(),
                )?,
                spawns_per_hour: count_limit_from(
                    "HQC_SPAWNS_PER_HOUR",
                    DEFAULT_SPAWNS_PER_HOUR,
                    var("HQC_SPAWNS_PER_HOUR").as_deref(),
                )?,
                mcp_calls_per_session_min: limit_from(
                    "HQC_MCP_CALLS_PER_SESSION_MIN",
                    DEFAULT_MCP_CALLS_PER_SESSION_MIN,
                    var("HQC_MCP_CALLS_PER_SESSION_MIN").as_deref(),
                )?,
                mcp_calls_per_worker_min: limit_from(
                    "HQC_MCP_CALLS_PER_WORKER_MIN",
                    DEFAULT_MCP_CALLS_PER_WORKER_MIN,
                    var("HQC_MCP_CALLS_PER_WORKER_MIN").as_deref(),
                )?,
                searches_per_owner_min: limit_from(
                    "HQC_SEARCHES_PER_OWNER_MIN",
                    DEFAULT_SEARCHES_PER_OWNER_MIN,
                    var("HQC_SEARCHES_PER_OWNER_MIN").as_deref(),
                )?,
                search_concurrency: limit_from(
                    "HQC_SEARCH_CONCURRENCY",
                    DEFAULT_SEARCH_CONCURRENCY,
                    var("HQC_SEARCH_CONCURRENCY").as_deref(),
                )?,
                limit_notice_percent: limit_notice_percent_from(
                    var("HQC_LIMIT_NOTICE_PERCENT").as_deref(),
                )?,
                ..Limits::default()
            },
            artifacts,
            public_origins,
            client_ip_header: var("HQC_CLIENT_IP_HEADER")
                .map(|v| {
                    axum::http::HeaderName::from_bytes(v.trim().as_bytes())
                        .with_context(|| format!("HQC_CLIENT_IP_HEADER={v}: not a header name"))
                })
                .transpose()?,
            mcp: McpConfig {
                key: mcp_key_from(var("HQC_MCP_KEY").as_deref())?,
            },
        })
    }
}

/// How people are authenticated, from `var` (unset or blank: `None`): Cloudflare Access
/// (`HQC_ACCESS_TEAM_DOMAIN`, `HQC_ACCESS_AUD`), an OIDC ID token (`HQC_OIDC_ISSUER`,
/// `HQC_OIDC_AUD`, `HQC_OIDC_JWKS_URL`, `HQC_OIDC_ALLOWED_EMAILS`, all four, the two URLs
/// https or http to loopback, and `HQC_CLIENT_IP_HEADER`) or `HQC_DEV=1` with `HQC_DEV_USER` on
/// a loopback `listen`. Variables of two modes at once refuse to start.
fn auth_from(var: impl Fn(&str) -> Option<String>, listen: &str) -> anyhow::Result<AuthConfig> {
    let dev = var("HQC_DEV").as_deref() == Some("1");
    let team_domain = var("HQC_ACCESS_TEAM_DOMAIN");
    let aud = var("HQC_ACCESS_AUD");
    let oidc = [
        "HQC_OIDC_ISSUER",
        "HQC_OIDC_AUD",
        "HQC_OIDC_JWKS_URL",
        "HQC_OIDC_ALLOWED_EMAILS",
    ]
    .map(|k| (k, var(k).map(|v| v.trim().to_string())));
    let oidc_set = oidc.iter().any(|(_, v)| v.is_some());
    let auth = if dev {
        if team_domain.is_some() || aud.is_some() {
            bail!(
                "HQC_DEV=1 together with HQC_ACCESS_*: refusing to start in an ambiguous auth mode"
            );
        }
        if oidc_set {
            bail!(
                "HQC_DEV=1 together with HQC_OIDC_*: refusing to start in an ambiguous auth mode"
            );
        }
        let email = var("HQC_DEV_USER").context("HQC_DEV=1 requires HQC_DEV_USER=<email>")?;
        // Without Access every request is HQC_DEV_USER: never reachable from outside.
        if !is_loopback_listen(listen) {
            bail!("HQC_DEV=1 requires a loopback HQC_HUB_LISTEN (127.0.0.1, [::1] or localhost), got {listen}");
        }
        AuthConfig::Dev { email }
    } else {
        if var("HQC_DEV_USER").is_some() {
            tracing::warn!("HQC_DEV_USER is ignored without HQC_DEV=1");
        }
        if oidc_set {
            if team_domain.is_some() || aud.is_some() {
                bail!("HQC_OIDC_* together with HQC_ACCESS_*: refusing to start in an ambiguous auth mode");
            }
            let missing: Vec<&str> = oidc
                .iter()
                .filter(|(_, v)| v.is_none())
                .map(|(k, _)| *k)
                .collect();
            if !missing.is_empty() {
                bail!(
                    "HQC_OIDC_* needs all four variables, not set: {}",
                    missing.join(", ")
                );
            }
            let [issuer, aud, jwks_url, allowed] = oidc.map(|(_, v)| v.unwrap_or_default());
            for (k, url) in [
                ("HQC_OIDC_ISSUER", &issuer),
                ("HQC_OIDC_JWKS_URL", &jwks_url),
            ] {
                if !is_https_or_loopback(url) {
                    bail!("{k}={url}: expected https://host/... (http:// only to a loopback host)");
                }
            }
            let allowed_emails: Vec<String> = allowed
                .split(',')
                .map(|e| e.trim().to_lowercase())
                .filter(|e| !e.is_empty())
                .collect();
            if allowed_emails.is_empty() {
                bail!("HQC_OIDC_ALLOWED_EMAILS={allowed}: no email in the list");
            }
            // Behind a proxy other than Cloudflare the client sets `CF-Connecting-IP` itself.
            if var("HQC_CLIENT_IP_HEADER").is_none() {
                bail!("HQC_OIDC_* requires HQC_CLIENT_IP_HEADER (X-Real-Ip behind Traefik): without it a CF-Connecting-IP the client sends would be its address");
            }
            AuthConfig::Oidc {
                issuer,
                aud,
                jwks_url,
                allowed_emails,
            }
        } else {
            AuthConfig::Access {
                team_domain: normalize_team_domain(
                    &team_domain.context("HQC_ACCESS_TEAM_DOMAIN is not set")?,
                ),
                aud: aud.context("HQC_ACCESS_AUD is not set")?,
                jwks_url: None,
            }
        }
    };
    Ok(auth)
}

/// `HQC_PUBLIC_ORIGINS`: comma-separated `https://host[:port]` (or `http://` on loopback),
/// no path; lowercase, default ports dropped.
pub fn public_origins(v: Option<&str>) -> anyhow::Result<Vec<String>> {
    let mut out = Vec::new();
    for raw in v.unwrap_or("").split(',') {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let o =
            artifact_public_base(raw).map_err(|e| anyhow::anyhow!("HQC_PUBLIC_ORIGINS: {e}"))?;
        out.push(crate::security::normalize_origin(&o).unwrap_or(o));
    }
    Ok(out)
}

/// `HQC_HUB_LISTEN` binds a loopback address only: `127.0.0.0/8`, `[::1]` or `localhost`.
pub fn is_loopback_listen(listen: &str) -> bool {
    if let Ok(addr) = listen.parse::<std::net::SocketAddr>() {
        return addr.ip().is_loopback();
    }
    listen
        .rsplit_once(':')
        .is_some_and(|(host, port)| host == "localhost" && port.parse::<u16>().is_ok())
}

/// `https://team.cloudflareaccess.com/` -> `team.cloudflareaccess.com`.
pub fn normalize_team_domain(s: &str) -> String {
    s.trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fcm_credentials_are_checked_at_start() {
        let pem = include_str!("../tests/fixtures/test-access-key.pem");
        let key = |private_key: &str| {
            serde_json::json!({
                "type": "service_account",
                "project_id": "hqc-test",
                "client_email": "hub@hqc-test.iam.gserviceaccount.com",
                "private_key": private_key,
                "token_uri": "https://elsewhere.example/token",
            })
            .to_string()
        };
        let c = fcm_from(&key(pem)).unwrap();
        assert_eq!(c.project_id, "hqc-test");
        // Malformed JSON and a key that is no RSA PEM both stop the hub at start.
        assert!(fcm_from("{not json").is_err());
        let bad = fcm_from(&key("-----BEGIN PRIVATE KEY-----
AAAA
-----END PRIVATE KEY-----
"))
        .unwrap_err();
        assert!(bad.to_string().contains("private_key"), "{bad}");
    }

    #[test]
    fn dev_mode_listens_on_loopback_only() {
        for ok in [
            "127.0.0.1:8080",
            "127.0.0.2:1",
            "[::1]:8080",
            "localhost:8080",
        ] {
            assert!(is_loopback_listen(ok), "{ok}");
        }
        for bad in [
            "0.0.0.0:8080",
            "[::]:8080",
            "192.168.1.5:8080",
            "hub.lan:8080",
            "localhost",
        ] {
            assert!(!is_loopback_listen(bad), "{bad}");
        }
    }

    #[test]
    fn turn_watchdog_variable() {
        let d = |s| Some(Duration::from_secs(s));
        assert_eq!(turn_watchdog_from(None).unwrap(), d(900));
        assert_eq!(turn_watchdog_from(Some(" ")).unwrap(), d(900));
        assert_eq!(turn_watchdog_from(Some("30")).unwrap(), d(30));
        assert_eq!(turn_watchdog_from(Some("0")).unwrap(), None);
        assert!(turn_watchdog_from(Some("15m")).is_err());
    }

    #[test]
    fn retention_variable() {
        let days = |d: u64| Some(Duration::from_secs(d * 86_400));
        assert_eq!(retention_from(None).unwrap(), days(30));
        assert_eq!(retention_from(Some("7")).unwrap(), days(7));
        assert_eq!(retention_from(Some("0")).unwrap(), None);
        assert!(retention_from(Some("2w")).is_err());
    }

    #[test]
    fn mirror_sessions_per_day_variable() {
        assert_eq!(mirror_sessions_per_day_from(None).unwrap(), 200);
        assert_eq!(mirror_sessions_per_day_from(Some(" ")).unwrap(), 200);
        assert_eq!(mirror_sessions_per_day_from(Some("5000")).unwrap(), 5000);
        assert!(mirror_sessions_per_day_from(Some("-1")).is_err());
        assert!(mirror_sessions_per_day_from(Some("1k")).is_err());
    }

    #[test]
    fn peer_chain_variables() {
        let from = |v| count_limit_from("HQC_PEER_MESSAGES_PER_CHAIN", 50, v);
        assert_eq!(from(None).unwrap(), 50);
        assert_eq!(from(Some(" ")).unwrap(), 50);
        assert_eq!(from(Some("200")).unwrap(), 200);
        for off in ["0", " off ", "OFF"] {
            assert_eq!(from(Some(off)).unwrap(), i64::MAX, "{off}");
        }
        for bad in ["-1", "1k", "00x"] {
            let e = from(Some(bad)).unwrap_err().to_string();
            assert!(e.contains("HQC_PEER_MESSAGES_PER_CHAIN"), "{bad}: {e}");
        }
        let hops = |v| chain_limit_from("HQC_PEER_HOPS_PER_CHAIN", DEFAULT_PEER_HOPS_PER_CHAIN, v);
        assert_eq!(hops(None).unwrap(), 20);
        assert_eq!(hops(Some(" 80 ")).unwrap(), 80);
        assert_eq!(hops(Some("254")).unwrap(), 254);
        for off in ["0", "off", "Off"] {
            assert_eq!(hops(Some(off)).unwrap(), u8::MAX, "{off}");
        }
        for bad in ["255", "300", "-1", "1k"] {
            let e = hops(Some(bad)).unwrap_err().to_string();
            assert!(e.contains("HQC_PEER_HOPS_PER_CHAIN"), "{bad}: {e}");
        }
    }

    #[test]
    fn ask_depth_variable() {
        let from = |v| chain_limit_from("HQC_ASK_DEPTH", Limits::default().ask_depth, v);
        assert_eq!(from(None).unwrap(), 3);
        assert_eq!(from(Some(" ")).unwrap(), 3);
        assert_eq!(from(Some("10")).unwrap(), 10);
        assert_eq!(from(Some("254")).unwrap(), 254);
        for off in ["0", "off", "OFF"] {
            assert_eq!(from(Some(off)).unwrap(), u8::MAX, "{off}");
        }
        for bad in ["255", "-1", "deep"] {
            let e = from(Some(bad)).unwrap_err().to_string();
            assert!(e.contains("HQC_ASK_DEPTH"), "{bad}: {e}");
        }
    }

    #[test]
    fn spawn_limit_variables() {
        let from = |v| count_limit_from("HQC_SPAWNS_PER_CHAIN", DEFAULT_SPAWNS_PER_CHAIN, v);
        assert_eq!(from(None).unwrap(), 5);
        assert_eq!(from(Some(" 40 ")).unwrap(), 40);
        assert_eq!(from(Some("off")).unwrap(), i64::MAX);
        assert_eq!(from(Some("0")).unwrap(), i64::MAX);
        let e = from(Some("-3")).unwrap_err().to_string();
        assert!(e.contains("HQC_SPAWNS_PER_CHAIN"), "{e}");
        let hour = |v| count_limit_from("HQC_SPAWNS_PER_HOUR", DEFAULT_SPAWNS_PER_HOUR, v);
        assert_eq!(hour(None).unwrap(), 20);
        assert_eq!(hour(Some("OFF")).unwrap(), i64::MAX);
    }

    #[test]
    fn count_limits_of_the_hub() {
        let d = Limits::default();
        for (name, default, want) in [
            ("HQC_OPEN_ASKS_PER_SESSION", d.open_asks_per_session, 5),
            ("HQC_SCHEDULES_PER_OWNER", d.schedules_per_owner, 100),
            ("HQC_PEER_BUFFER_MESSAGES", d.peer_buffer_messages, 50),
            (
                "HQC_MIRROR_SESSIONS_PER_WORKSPACE",
                d.mirror_sessions_per_workspace,
                2000,
            ),
        ] {
            let from = |v| count_limit_from(name, default, v);
            assert_eq!(from(None).unwrap(), want, "{name}");
            assert_eq!(from(Some(" 7 ")).unwrap(), 7, "{name}");
            assert_eq!(from(Some("0")).unwrap(), i64::MAX, "{name}");
            assert_eq!(from(Some("Off")).unwrap(), i64::MAX, "{name}");
            let e = from(Some("many")).unwrap_err().to_string();
            assert!(e.contains(name), "{e}");
        }
    }

    #[test]
    fn usize_limits_of_the_hub() {
        let d = Limits::default();
        for (name, default, want) in [
            (
                "HQC_PEER_MESSAGES_PER_SESSION_MIN",
                d.peer_messages_per_session_min,
                20,
            ),
            (
                "HQC_SCHEDULE_RUNS_PER_HOUR",
                d.schedule_runs_per_owner_hour,
                60,
            ),
            ("HQC_AGENT_REACTIONS_PER_MIN", d.agent_reactions_per_min, 30),
            ("HQC_LIST_SESSIONS_MAX", d.list_sessions_max, 200),
        ] {
            let from = |v| usize_limit_from(name, default, v);
            assert_eq!(from(None).unwrap(), want, "{name}");
            assert_eq!(from(Some("")).unwrap(), want, "{name}");
            assert_eq!(from(Some(" 9 ")).unwrap(), 9, "{name}");
            assert_eq!(from(Some("0")).unwrap(), usize::MAX, "{name}");
            assert_eq!(from(Some("off")).unwrap(), usize::MAX, "{name}");
            for bad in ["-1", "1.5", "lots"] {
                let e = from(Some(bad)).unwrap_err().to_string();
                assert!(e.contains(name), "{bad}: {e}");
            }
        }
    }

    #[test]
    fn size_limit_variables() {
        let from = |unit, v| size_limit_from("HQC_ARTIFACT_MAX_MB", 100_000_000, unit, v);
        assert_eq!(from(MB, None).unwrap(), 100_000_000);
        assert_eq!(from(MB, Some("  ")).unwrap(), 100_000_000);
        assert_eq!(from(MB, Some("250")).unwrap(), 250_000_000);
        assert_eq!(from(KB, Some("64")).unwrap(), 65_536);
        assert_eq!(from(MIB, Some("500")).unwrap(), 500 * 1024 * 1024);
        for off in ["0", "off", " OFF "] {
            assert_eq!(from(MB, Some(off)).unwrap(), u64::MAX, "{off}");
        }
        // A size over 64 bits is no number of this variable's unit.
        for bad in ["-1", "1G", "18446744073709551615", "99999999999999999999"] {
            let e = from(MB, Some(bad)).unwrap_err().to_string();
            assert!(e.contains("HQC_ARTIFACT_MAX_MB"), "{bad}: {e}");
        }
        let d = Limits::default();
        assert_eq!(d.peer_buffer_bytes, 64 * KB);
        assert_eq!(d.worker_upload_bytes_per_hour, 2000 * MB);
        let a = ArtifactConfig::new(PathBuf::from("a"));
        assert_eq!(a.max_bytes, 100 * MB);
        assert_eq!(a.max_input_bytes, 500 * MB);
        assert_eq!(a.publish_max_files, 10_000);
        assert_eq!(a.publish_max_unpacked_bytes, 500 * MIB);
    }

    #[test]
    fn publish_files_variable_stops_at_the_zip_ceiling() {
        let d = hqc_proto::mcp::DEFAULT_SITE_FILES;
        let from = |v| publish_files_from("HQC_PUBLISH_MAX_FILES", d, v);
        assert_eq!(from(None).unwrap(), 10_000);
        assert_eq!(from(Some(" 9 ")).unwrap(), 9);
        assert_eq!(from(Some("65534")).unwrap(), 65_534);
        for off in ["0", "off"] {
            assert_eq!(from(Some(off)).unwrap(), 65_534, "{off}");
        }
        for bad in ["65535", "65536", "-1", "lots"] {
            let e = from(Some(bad)).unwrap_err().to_string();
            assert!(e.contains("HQC_PUBLISH_MAX_FILES"), "{bad}: {e}");
        }
    }

    #[test]
    fn ask_timeout_variable() {
        let d = Timing::default().ask_timeout_s;
        assert_eq!(d, 600);
        assert_eq!(ask_timeout_from(d, None).unwrap(), 600);
        assert_eq!(ask_timeout_from(d, Some(" ")).unwrap(), 600);
        assert_eq!(ask_timeout_from(d, Some(" 1800 ")).unwrap(), 1800);
        // It cannot be off: the worker's tool timeout is this and a minute.
        for bad in ["0", "off", "-5", "10m"] {
            let e = ask_timeout_from(d, Some(bad)).unwrap_err().to_string();
            assert!(e.contains("HQC_ASK_TIMEOUT_S"), "{bad}: {e}");
        }
    }

    #[test]
    fn schedule_min_interval_variable() {
        let d = Limits::default().schedule_min_interval;
        assert_eq!(d, TimeDelta::minutes(5));
        assert_eq!(min_interval_from(d, None).unwrap(), d);
        assert_eq!(min_interval_from(d, Some("")).unwrap(), d);
        assert_eq!(
            min_interval_from(d, Some(" 15 ")).unwrap(),
            TimeDelta::minutes(15)
        );
        for off in ["0", "off", "OFF"] {
            assert_eq!(
                min_interval_from(d, Some(off)).unwrap(),
                TimeDelta::zero(),
                "{off}"
            );
        }
        for bad in ["-1", "5m", "0.5"] {
            let e = min_interval_from(d, Some(bad)).unwrap_err().to_string();
            assert!(e.contains("HQC_SCHEDULE_MIN_INTERVAL_MIN"), "{bad}: {e}");
        }
    }

    #[test]
    fn rate_limit_variables() {
        let from = |v| limit_from("HQC_SEARCH_CONCURRENCY", 4, v);
        assert_eq!(from(None).unwrap(), 4);
        assert_eq!(from(Some(" ")).unwrap(), 4);
        assert_eq!(from(Some(" 12 ")).unwrap(), 12);
        for bad in ["0", "-1", "1k", "2.5"] {
            let e = from(Some(bad)).unwrap_err().to_string();
            assert!(e.contains("HQC_SEARCH_CONCURRENCY"), "{bad}: {e}");
        }
    }

    #[test]
    fn voice_variables() {
        assert_eq!(voice_from(None, None, None, None).unwrap(), None);
        assert!(
            voice_from(Some(" "), Some("96000"), None, None).is_err(),
            "rate checked alone"
        );
        let v = voice_from(
            Some("wss://asr.example/v1/realtime?model=m"),
            None,
            None,
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(v.url, "wss://asr.example/v1/realtime?model=m");
        assert_eq!(v.sample_rate, 24_000);
        let v = voice_from(Some("ws://asr:8000/x"), Some("16000"), None, None)
            .unwrap()
            .unwrap();
        assert_eq!(v.sample_rate, 16_000);
        for ok in ["8000", "48000"] {
            assert!(voice_from(None, Some(ok), None, None).is_ok(), "{ok}");
        }
        for bad in ["7999", "48001", "abc", "-1", "24.5"] {
            let e = voice_from(None, Some(bad), None, None)
                .unwrap_err()
                .to_string();
            assert!(e.contains("HQC_ASR_SAMPLE_RATE"), "{bad}: {e}");
        }
        for bad in ["http://asr", "asr:8000", "ftp://x"] {
            let e = voice_from(Some(bad), None, None, None)
                .unwrap_err()
                .to_string();
            assert!(e.contains("HQC_ASR_URL"), "{bad}: {e}");
        }
        // The model and the key are optional, trimmed, and empty is unset.
        let v = voice_from(Some("ws://a/"), None, Some(" m "), Some(" sk-abc "))
            .unwrap()
            .unwrap();
        assert_eq!(v.model.as_deref(), Some("m"));
        assert_eq!(v.key.as_deref(), Some("sk-abc"));
        let v = voice_from(Some("ws://a/"), None, Some(" "), Some(""))
            .unwrap()
            .unwrap();
        assert_eq!((v.model, v.key), (None, None));
        // A key that cannot be a header value is refused by name, never echoed; and it is not
        // in the Debug of the configuration.
        let e = voice_from(Some("ws://a/"), None, None, Some("bad\nkey-secret"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("HQC_ASR_KEY") && !e.contains("secret"), "{e}");
        let v = voice_from(Some("ws://a/"), None, None, Some("sk-visible"))
            .unwrap()
            .unwrap();
        assert!(!format!("{v:?}").contains("sk-visible"), "{v:?}");
    }

    #[test]
    fn limit_notice_percent_variable() {
        assert_eq!(limit_notice_percent_from(None).unwrap(), 70);
        assert_eq!(limit_notice_percent_from(Some("0")).unwrap(), 0);
        assert_eq!(limit_notice_percent_from(Some("95")).unwrap(), 95);
        assert_eq!(limit_notice_percent_from(Some("100")).unwrap(), 100);
        for bad in ["101", "-1", "70%"] {
            assert!(limit_notice_percent_from(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn artifact_base() {
        assert_eq!(
            artifact_public_base("https://artifacts.example.com/").unwrap(),
            "https://artifacts.example.com"
        );
        assert!(artifact_public_base("http://127.0.0.1:8081").is_ok());
        for bad in [
            "http://artifacts.example.com",
            "https://a.example.com/x",
            "artifacts.example.com",
            "https://",
        ] {
            assert!(artifact_public_base(bad).is_err(), "{bad}");
        }
        let mut c = ArtifactConfig::new("x".into());
        c.public_base = Some("https://Artifacts.example.com:8443".into());
        assert_eq!(c.public_host().unwrap(), "artifacts.example.com:8443");
    }

    /// SPEC 0.209: `HQC_PUBLISH_BASE` takes an origin as `HQC_ARTIFACT_PUBLIC_BASE` does, and is
    /// neither the artifact domain nor the hub's.
    #[test]
    fn publish_base_variable() {
        assert_eq!(
            publish_base("https://View.example.net/").unwrap(),
            "https://View.example.net"
        );
        for bad in [
            "http://view.example.net",
            "https://view.example.net/p",
            "view.example.net",
        ] {
            let e = publish_base(bad).unwrap_err().to_string();
            assert!(e.starts_with("HQC_PUBLISH_BASE="), "{e}");
        }
        let mut c = ArtifactConfig::new("x".into());
        c.publish_base = Some("https://View.example.net".into());
        assert_eq!(c.publish_host().unwrap(), "view.example.net");
        assert!(check_publish_base(&c, &[]).is_ok());
        c.public_base = Some("https://view.example.net".into());
        assert!(check_publish_base(&c, &[]).is_err());
        c.public_base = Some("https://artifacts.example.com".into());
        assert!(check_publish_base(&c, &["https://view.example.net".into()]).is_err());
        assert!(check_publish_base(&c, &["https://hqc.example.com".into()]).is_ok());
    }

    const OIDC: [(&str, &str); 5] = [
        ("HQC_OIDC_ISSUER", " https://auth.example.com/realms/home "),
        ("HQC_OIDC_AUD", "hqc"),
        (
            "HQC_OIDC_JWKS_URL",
            "https://auth.example.com/realms/home/protocol/openid-connect/certs",
        ),
        (
            "HQC_OIDC_ALLOWED_EMAILS",
            " Bob@Example.com, ,alice@example.com ",
        ),
        ("HQC_CLIENT_IP_HEADER", "X-Real-Ip"),
    ];

    /// [`OIDC`] with `k` set to `v`, or without `k`.
    fn oidc_with(k: &'static str, v: Option<&'static str>) -> Vec<(&'static str, &'static str)> {
        let mut vars: Vec<_> = OIDC.iter().copied().filter(|(n, _)| *n != k).collect();
        vars.extend(v.map(|v| (k, v)));
        vars
    }

    fn auth(vars: &[(&str, &str)], listen: &str) -> anyhow::Result<AuthConfig> {
        auth_from(
            |k| {
                vars.iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            },
            listen,
        )
    }

    #[test]
    fn oidc_mode_with_all_its_variables() {
        match auth(&OIDC, "0.0.0.0:8080").unwrap() {
            AuthConfig::Oidc {
                issuer,
                aud,
                jwks_url,
                allowed_emails,
            } => {
                assert_eq!(issuer, "https://auth.example.com/realms/home");
                assert_eq!(aud, "hqc");
                assert_eq!(jwks_url, OIDC[2].1);
                assert_eq!(allowed_emails, ["bob@example.com", "alice@example.com"]);
            }
            other => panic!("{other:?}"),
        }
    }

    /// The realm may have accounts that are not the hub's people (SPEC §6).
    #[test]
    fn oidc_mode_needs_an_allow_list() {
        for vars in [
            oidc_with("HQC_OIDC_ALLOWED_EMAILS", None),
            oidc_with("HQC_OIDC_ALLOWED_EMAILS", Some(" , ")),
        ] {
            let e = auth(&vars, "0.0.0.0:8080").unwrap_err().to_string();
            assert!(e.contains("HQC_OIDC_ALLOWED_EMAILS"), "{e}");
        }
    }

    /// Behind a proxy other than Cloudflare the client sets `CF-Connecting-IP` (SPEC §20).
    #[test]
    fn oidc_mode_needs_the_client_ip_header() {
        let vars = oidc_with("HQC_CLIENT_IP_HEADER", None);
        let e = auth(&vars, "0.0.0.0:8080").unwrap_err().to_string();
        assert!(e.contains("HQC_CLIENT_IP_HEADER"), "{e}");
    }

    /// Over plain http to another host anyone on the path can replace the signing keys.
    #[test]
    fn oidc_urls_are_https_or_loopback() {
        for k in ["HQC_OIDC_ISSUER", "HQC_OIDC_JWKS_URL"] {
            for bad in [
                "http://auth.example.com/realms/home",
                "http://127.0.0.1@auth.example.com/realms/home",
                "auth.example.com/realms/home",
            ] {
                let e = auth(&oidc_with(k, Some(bad)), "0.0.0.0:8080")
                    .unwrap_err()
                    .to_string();
                assert!(e.contains(k), "{k}={bad}: {e}");
            }
            for ok in [
                "http://127.0.0.1:8080/realms/home",
                "http://localhost/certs",
            ] {
                assert!(
                    auth(&oidc_with(k, Some(ok)), "0.0.0.0:8080").is_ok(),
                    "{k}={ok}"
                );
            }
        }
    }

    #[test]
    fn oidc_mode_partly_set_names_the_missing() {
        let e = auth(&OIDC[..2], "0.0.0.0:8080").unwrap_err().to_string();
        assert!(
            e.contains("HQC_OIDC_JWKS_URL") && !e.contains("HQC_OIDC_AUD"),
            "{e}"
        );
        let e = auth(&OIDC[2..], "0.0.0.0:8080").unwrap_err().to_string();
        assert!(
            e.contains("HQC_OIDC_ISSUER") && e.contains("HQC_OIDC_AUD"),
            "{e}"
        );
    }

    #[test]
    fn oidc_mode_with_access_is_ambiguous() {
        for access in [
            ("HQC_ACCESS_TEAM_DOMAIN", "team.cloudflareaccess.com"),
            ("HQC_ACCESS_AUD", "tag"),
        ] {
            let mut vars = OIDC.to_vec();
            vars.push(access);
            let e = auth(&vars, "0.0.0.0:8080").unwrap_err().to_string();
            assert!(e.contains("ambiguous"), "{e}");
        }
    }

    #[test]
    fn oidc_mode_with_dev_is_ambiguous() {
        let mut vars = OIDC.to_vec();
        vars.extend([("HQC_DEV", "1"), ("HQC_DEV_USER", "dev@example.com")]);
        let e = auth(&vars, "127.0.0.1:8080").unwrap_err().to_string();
        assert!(e.contains("ambiguous"), "{e}");
    }

    #[test]
    fn access_and_dev_modes_are_selected_as_before() {
        let access = [
            ("HQC_ACCESS_TEAM_DOMAIN", "https://t.cloudflareaccess.com/"),
            ("HQC_ACCESS_AUD", "a"),
        ];
        match auth(&access, "0.0.0.0:8080").unwrap() {
            AuthConfig::Access {
                team_domain, aud, ..
            } => {
                assert_eq!(team_domain, "t.cloudflareaccess.com");
                assert_eq!(aud, "a");
            }
            other => panic!("{other:?}"),
        }
        let e = auth(&[], "0.0.0.0:8080").unwrap_err().to_string();
        assert!(e.contains("HQC_ACCESS_TEAM_DOMAIN"), "{e}");
        let dev = [("HQC_DEV", "1"), ("HQC_DEV_USER", "dev@example.com")];
        let e = auth(&dev, "0.0.0.0:8080").unwrap_err().to_string();
        assert!(e.contains("loopback"), "{e}");
        let mut vars = dev.to_vec();
        vars.push(access[1]);
        let e = auth(&vars, "127.0.0.1:8080").unwrap_err().to_string();
        assert!(e.contains("ambiguous"), "{e}");
    }

    #[test]
    fn team_domain_is_normalized() {
        assert_eq!(
            normalize_team_domain("https://acme.cloudflareaccess.com/"),
            "acme.cloudflareaccess.com"
        );
        assert_eq!(
            normalize_team_domain("acme.cloudflareaccess.com"),
            "acme.cloudflareaccess.com"
        );
    }
}
