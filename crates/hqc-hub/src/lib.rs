//! hqc hub core (SPEC §2, §5, §6, §10.1, §16, §17, §20; docs/ITERATION-1.md T2).
//!
//! - `/api/*` — people, authenticated by Cloudflare Access or an OIDC bearer token (or
//!   `HQC_DEV=1`);
//! - `/worker/*` — workers: enrollment and the `/worker/ws` WebSocket with a bearer token;
//! - everything else — the web client from `HQC_CLIENT_DIR`, if set.

use std::sync::Arc;

use axum::{
    routing::{get, post, put},
    Router,
};
use sqlx::PgPool;

pub mod agent_api;
pub mod agent_reactions;
pub mod api;
pub mod apns;
pub mod app;
pub mod approver;
pub mod artifacts;
pub mod auth;
pub mod cards;
pub mod claude_login;
pub mod client_files;
pub mod client_ws;
pub mod config;
pub mod db;
pub mod delivery;
pub mod error;
pub mod events;
pub mod fcm;
pub mod files;
pub mod fork;
pub mod icons;
pub mod leftovers;
pub mod mcp;
pub mod mcp_servers;
pub mod mirror;
pub mod moves;
pub mod native;
pub mod pause;
pub mod peers;
pub mod prepared;
pub mod prices;
pub mod providers;
pub mod publish;
pub mod push;
pub mod requests;
pub mod rooms;
pub mod rules;
pub mod schedules;
pub mod search;
pub mod secrets;
pub mod security;
pub mod side;
pub mod skills;
pub mod spawn;
pub mod state;
pub mod titles;
pub mod transfers;
pub mod triggers;
pub mod usage;
pub mod voice;
pub mod watchdog;
pub mod worker_ws;
pub mod workspaces;

pub use app::AppState;
pub use config::Config;

pub fn router(app: AppState) -> Router {
    let routes = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/api/me", get(api::me).patch(api::patch_me))
        .route("/api/me/project_order", put(api::put_project_order))
        .route(
            "/api/projects",
            get(api::projects).post(api::create_project),
        )
        .route(
            "/api/projects/{id}",
            get(api::project)
                .patch(api::patch_project)
                .delete(api::delete_project),
        )
        .route(
            "/api/projects/{id}/favorite",
            put(api::favorite_project).delete(api::unfavorite_project),
        )
        .route("/api/projects/{id}/archive", post(api::archive_project))
        .route("/api/projects/{id}/unarchive", post(api::unarchive_project))
        .route(
            "/api/projects/{id}/icon",
            get(icons::get)
                .put(icons::put)
                .layer(axum::extract::DefaultBodyLimit::max(icons::BODY_LIMIT)),
        )
        .route(
            "/api/workspaces",
            get(api::workspaces).post(api::create_workspace),
        )
        .route(
            "/api/workspaces/{id}",
            axum::routing::patch(api::patch_workspace).delete(api::delete_workspace),
        )
        .route(
            "/api/workspaces/{id}/rules",
            get(rules::list).post(rules::add),
        )
        .route(
            "/api/workspaces/{id}/rules/{rule_id}",
            axum::routing::delete(rules::delete),
        )
        .route("/api/workspaces/{id}/permissions", get(rules::inspect))
        .route("/api/workspaces/{id}/inspect", get(workspaces::inspect))
        .route(
            "/api/projects/{id}/sessions",
            get(api::project_sessions).post(api::create_session),
        )
        .route("/api/projects/{id}/rooms", post(api::create_room))
        .route(
            "/api/projects/{id}/session_order",
            get(api::get_session_order).put(api::put_session_order),
        )
        .route("/api/sessions", get(api::all_sessions))
        .route(
            "/api/sessions/{id}",
            get(api::get_session)
                .patch(api::patch_session)
                .delete(api::delete_session),
        )
        .route("/api/sessions/{id}/events", get(api::session_events))
        .route("/api/sessions/{id}/own_messages", get(api::own_messages))
        .route("/api/search", get(api::search))
        .route("/api/files", get(files::files))
        .route("/api/usage", get(usage::usage))
        .route("/api/sessions/{id}/input", post(api::input))
        .route("/api/sessions/{id}/stop", post(api::stop))
        .route("/api/sessions/{id}/background", post(api::background))
        .route(
            "/api/sessions/{id}/mcp/reconnect",
            post(api::reconnect_agent_mcp),
        )
        .route("/api/cards/{id}/press", post(cards::press))
        .route("/api/cards/{id}/stop", post(cards::stop))
        .route(
            "/api/sessions/{id}/inputs/{event_id}/withdraw",
            post(api::withdraw),
        )
        .route(
            "/api/sessions/{id}/inputs/{event_id}/now",
            post(api::input_now),
        )
        .route(
            "/api/sessions/{id}/side_question",
            post(side::side_question),
        )
        .route("/api/sessions/{id}/restart", post(api::restart))
        .route("/api/sessions/{id}/pause", post(pause::pause))
        .route("/api/sessions/{id}/resume", post(pause::resume))
        .route(
            "/api/mcp/servers",
            get(mcp_servers::list).post(mcp_servers::create),
        )
        .route(
            "/api/mcp/servers/{id}",
            axum::routing::patch(mcp_servers::update).delete(mcp_servers::delete),
        )
        .route("/api/mcp/servers/{id}/test", post(mcp_servers::test))
        .route("/api/mcp/probe", post(mcp_servers::probe))
        .route(
            "/api/mcp/servers/{id}/sign_in",
            post(mcp_servers::sign_in).delete(mcp_servers::sign_out),
        )
        .route("/api/mcp/oauth/callback", get(mcp_servers::oauth_callback))
        .route(
            "/api/skills",
            get(skills::list)
                .post(skills::upload)
                .layer(axum::extract::DefaultBodyLimit::max(skills::BODY_LIMIT)),
        )
        .route("/api/skills/from_artifact", post(skills::from_artifact))
        .route(
            "/api/skills/{id}",
            axum::routing::patch(skills::update).delete(skills::delete),
        )
        .route("/api/skills/{id}/files", get(skills::files))
        .route("/api/providers/probe", post(providers::probe))
        .route(
            "/api/providers",
            get(providers::list).post(providers::create),
        )
        .route(
            "/api/providers/{id}",
            axum::routing::patch(providers::update).delete(providers::delete),
        )
        .route(
            "/api/sessions/{id}/tasks/{task_id}/stop",
            post(api::stop_task),
        )
        .route(
            "/api/sessions/{id}/tasks/{task_id}/long_run_notes",
            post(api::long_run_notes),
        )
        .route(
            "/api/sessions/{id}/subagents/{task_id}/history",
            get(api::subagent_history),
        )
        .route("/api/sessions/{id}/retry", post(api::retry))
        .route(
            "/api/sessions/{id}/trigger",
            axum::routing::delete(triggers::revoke),
        )
        .route("/api/sessions/{id}/trigger/url", post(triggers::new_url))
        .route("/api/sessions/{id}/archive", post(api::archive))
        .route("/api/sessions/{id}/unarchive", post(api::unarchive))
        .route(
            "/api/sessions/{id}/requests/{request_id}",
            post(api::answer_request),
        )
        .route("/api/sessions/{id}/secrets", post(secrets::give))
        .route("/api/sessions/{id}/vault", get(secrets::vault_entries))
        .route(
            "/api/sessions/{id}/secrets/{secret_id}/value",
            post(secrets::shared_value),
        )
        .route("/api/workspaces/{id}/keys", get(secrets::keys))
        .route(
            "/api/workspaces/{id}/keys/{name}",
            axum::routing::delete(secrets::delete_key),
        )
        .route("/api/requests", get(api::open_requests))
        .route("/api/sessions/{id}/read_cursor", put(api::read_cursor))
        .route(
            "/api/sessions/{id}/favorite",
            put(api::favorite_session).delete(api::unfavorite_session),
        )
        .route("/api/sessions/{id}/unread", put(api::mark_unread))
        .route(
            "/api/sessions/{id}/mute",
            put(api::mute_session).delete(api::unmute_session),
        )
        .route("/api/workers", get(api::workers))
        .route("/api/workers/{id}/claude", get(claude_login::status))
        .route("/api/workers/{id}/claude/login", post(claude_login::login))
        .route(
            "/api/workers/{id}/claude/login/{login_id}",
            post(claude_login::code).delete(claude_login::cancel),
        )
        .route("/api/workers/enroll/confirm", post(api::enroll_confirm))
        .route("/api/workers/enroll/{code}", get(api::enroll_info))
        .route(
            "/api/workers/{id}",
            axum::routing::delete(api::delete_worker),
        )
        .route("/api/workers/{id}/dirs", get(api::worker_dirs))
        .route("/api/workers/{id}/candidates", get(api::worker_candidates))
        .route("/api/sessions/{id}/takeover", post(api::takeover))
        .route(
            "/api/sessions/{id}/move",
            post(api::move_session).delete(transfers::clear),
        )
        .route("/api/sessions/{id}/move/size", get(transfers::size))
        .route("/api/sessions/{id}/fork", post(api::fork_session))
        .route("/api/push/vapid", get(api::vapid))
        .route(
            "/api/push/apns",
            get(api::apns_status)
                .post(api::apns_register)
                .delete(api::apns_unregister),
        )
        .route(
            "/api/push/fcm",
            get(api::fcm_status)
                .post(api::fcm_register)
                .delete(api::fcm_unregister),
        )
        .route("/worker/push/relay", post(apns::relay))
        .route(
            "/api/push/subscribe",
            post(api::push_subscribe).delete(api::push_unsubscribe),
        )
        .route(
            "/api/artifacts",
            post(artifacts::upload).layer(axum::extract::DefaultBodyLimit::max(
                artifacts::upload_body_limit(&app.config.artifacts),
            )),
        )
        .route("/api/artifacts/{id}", get(artifacts::meta))
        .route(
            "/api/artifacts/{id}/publication",
            axum::routing::delete(artifacts::unpublish),
        )
        .route("/api/artifacts/{id}/url", get(artifacts::url))
        .route("/artifacts/{id}", get(artifacts::signed))
        .route(
            "/worker/artifacts",
            axum::routing::put(artifacts::from_worker)
                .layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route("/worker/artifacts/{id}", get(artifacts::for_worker))
        .route(
            "/worker/transfers/{transfer_id}/parts/{n}",
            axum::routing::put(transfers::put_part)
                .get(transfers::get_part)
                .layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route("/worker/skills/{sha256}", get(skills::for_worker))
        .route("/worker/hook/{token}", post(triggers::doorbell))
        .route(
            "/api/schedules",
            get(schedules::list).post(schedules::create_api),
        )
        .route(
            "/api/schedules/{id}",
            axum::routing::patch(schedules::patch).delete(schedules::delete),
        )
        .route("/api/ws", get(client_ws::handler))
        .route("/api/voice", get(voice::handler))
        .route("/worker/enroll", post(api::worker_enroll))
        .route("/worker/enroll/poll", post(api::worker_enroll_poll))
        .route("/worker/ws", get(worker_ws::handler));
    // The native client's sign-in hands the front proxy's credential to an app: off unless asked.
    let routes = if app.config.native_sign_in {
        routes
            .route("/api/native/login", get(native::login))
            .route("/worker/native/token", post(native::token))
    } else {
        routes
    };
    routes
        .fallback(client_files::handler)
        .layer(axum::middleware::from_fn_with_state(
            app.clone(),
            security::guard,
        ))
        .with_state(app)
}

/// The router as a service that records the peer address for [`security::ClientIp`].
pub fn service(
    app: AppState,
) -> axum::extract::connect_info::IntoMakeServiceWithConnectInfo<Router, std::net::SocketAddr> {
    router(app).into_make_service_with_connect_info::<std::net::SocketAddr>()
}

/// Build the hub state over a migrated pool and start its background tasks. Before it returns,
/// so before the hub serves anything, it finds the moves and the publications the previous
/// process left ([`moves::left_on_start`], [`publish::left_on_start`]) and removes the parts of
/// the moves it did not finish ([`transfers::clean_on_start`]).
pub async fn start(db: PgPool, config: Config, push: Arc<dyn push::PushSender>) -> AppState {
    run(AppState::new(db, config, push)).await
}

/// As [`start`] with the Apple push sender given (tests record instead of sending).
pub async fn start_with_apns(
    db: PgPool,
    config: Config,
    push: Arc<dyn push::PushSender>,
    apns: Option<Arc<dyn apns::ApnsSender>>,
) -> AppState {
    run(AppState::with_apns(db, config, push, apns)).await
}

/// As [`start_with_apns`] with the FCM sender given too (tests record instead of sending).
pub async fn start_with_senders(
    db: PgPool,
    config: Config,
    push: Arc<dyn push::PushSender>,
    apns: Option<Arc<dyn apns::ApnsSender>>,
    fcm: Option<Arc<dyn fcm::FcmSender>>,
) -> AppState {
    run(AppState::with_senders(db, config, push, apns, fcm)).await
}

async fn run(app: AppState) -> AppState {
    transfers::clean_on_start(&app).await;
    moves::left_on_start(&app).await;
    publish::left_on_start(&app).await;
    cards::left_on_start(&app).await;
    agent_api::left_on_start(&app).await;
    prepared::left_on_start(&app).await;
    tokio::spawn(requests::expiry_loop(app.clone()));
    if let Some(limit) = app.config.timing.turn_watchdog {
        tokio::spawn(watchdog::turn_watchdog_loop(app.clone(), limit));
    }
    tokio::spawn(schedules::cron_loop(app.clone()));
    tokio::spawn(mcp_servers::idle_loop(app.clone()));
    if let Some(keep) = app.config.artifacts.retention {
        tokio::spawn(artifacts::cleanup_loop(app.clone(), keep));
    }
    app
}
