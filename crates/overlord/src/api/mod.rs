//! overlordd's JSON API as one axum router under `/api` (CORS, who the
//! caller is, the session's mutation guard and the action audit, the routes of `routes/*`, the API's own status map),
//! plus what lives outside `/api`: `/healthz` and the SPA bundle.
//!
//! The pieces: [`http`] (answers, failures, the caller), [`gate`] (CORS, the principal gate, each route's body cap and
//! audit), [`extract`] (typed bodies, queries and paths), [`schema`] (the types the document declares), the auth core
//! ([`token`], [`session_reads`], [`session_auth`], [`auth`], [`web`]), [`static_files`] and [`openapi`].

pub mod actions;
pub mod auth;
pub mod dismissals;
pub mod events;
pub mod extract;
pub mod files;
pub mod gate;
pub mod http;
pub mod openapi;
pub mod reads;
pub mod routes;
pub mod schema;
pub mod session_auth;
pub mod session_reads;
pub mod session_tree;
pub mod setup;
pub mod static_files;
pub mod stream;
pub mod system_prompt;
pub mod token;
pub mod topics;
pub mod transcript;
pub mod verbs;
pub mod web;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request};
use axum::http::{StatusCode, header};
use axum::middleware;
use axum::routing::{any, get};
use overlord_core::{Clock, Env, Error};
use overlord_db::Db;
use serde_json::Value;

use crate::lavish::Lavish;
use crate::rpc::backend::Backend;
use crate::swarm::Swarm;

pub use self::http::{ApiError, Call, Principal, Reply, Shared, Target, ok};
pub use self::session_auth::WebGuards;
pub use self::verbs::{ChildVerbs, Ran, Verbs};
pub use self::web::WebDeps;

/// The largest body a route takes but the secrets': 64 KiB.
pub const BODY_MAX: usize = 64 * 1024;
/// A secret's body: its value, up to 64 KiB, with the JSON escaping and framing around it.
pub const SECRET_BODY_MAX: usize = 128 * 1024;
/// A prompt's or a steer's body, images included: the agent's 1 MiB rpc frame less 64 KiB for the envelope.
pub const PROMPT_BODY_MAX: usize = 960 * 1024;
/// A default prompt's override (`/settings/prompt.<id>`): its text, up to `prompts::TEXT_MAX`, with JSON escaping at its
/// worst (`\u00XX`, six bytes for one) and the framing around it.
pub const PROMPT_SETTING_BODY_MAX: usize = 6 * crate::prompts::TEXT_MAX + 1024;
/// A source's icon (`/sources/{source}/icon`): `routes::sources::ICON_MAX` bytes as base64 (4/3 of it) with the framing
/// around it.
pub const ICON_BODY_MAX: usize = 768 * 1024;
/// A verb run for a client (`POST /api/verb`): its stdin and the files its options name ride in the body, base64.
pub const VERB_BODY_MAX: usize = 8 * 1024 * 1024;
/// A file attached to a prompt (`/sessions/{id}/uploads`), raw bytes: stored on the host, the agent gets its path. A
/// prompt's images ride the 1 MiB rpc frame; a video or any other file cannot, so it goes to disk instead.
pub const UPLOAD_BODY_MAX: usize = 100 * 1024 * 1024;

/// What each route group may be handed instead of its production default (TS's optional `ApiDeps` seams: `readUsage`,
/// `fetchCatalog`, `upgrade`, `readChats`, …). `Default` is production, except `health`, which `daemon_app` installs.
#[derive(Debug, Default, Clone)]
pub struct Seams {
    pub reads: routes::reads::ReadsSeams,
    pub panel: routes::panel::PanelSeams,
    pub settings: routes::settings::SettingsSeams,
    pub setup: routes::setup::SetupSeams,
    pub skills: routes::skills::SkillsSeams,
    pub plugins: routes::plugins::PluginsSeams,
    pub upgrade: routes::upgrade::UpgradeSeams,
    pub titles: routes::titles::TitlesSeams,
    pub stream: routes::stream::StreamSeams,
    /// Whether sessions can run, as `/healthz` reports it.
    pub health: HealthCheck,
}

/// What `/healthz` asks on each request: `Err` names why sessions cannot run (overlordd's: [`crate::omp::ready`]).
/// `Default` answers `Ok`.
#[derive(Clone)]
pub struct HealthCheck(pub Arc<dyn Fn() -> Result<(), String> + Send + Sync>);

impl Default for HealthCheck {
    fn default() -> Self {
        HealthCheck(Arc::new(|| Ok(())))
    }
}

impl std::fmt::Debug for HealthCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HealthCheck")
    }
}

/// TS `ApiDeps`: what the API reads and acts through. Built over one [`Swarm`], whose db, env and clock it shares.
pub struct ApiDeps {
    /// The swarm's own db handle: never hold its guard across an await.
    pub db: Arc<Mutex<Db>>,
    pub env: Env,
    /// Every read of time (TS `deps.now`).
    pub clock: Arc<dyn Clock>,
    /// overlordd's rpc children: the socket's verbs, and what only the API does to them.
    pub rpc: Arc<dyn Backend>,
    /// The swarm context the panel's reads and actions run in (TS `swarmed()`).
    pub swarm: Arc<Swarm>,
    /// The bearer token; an empty one authorizes nothing.
    pub token: String,
    /// The passkey sessions and their auth routes; without it only the bearer (and a client token) authorizes.
    pub web: Option<WebDeps>,
    /// The browser buckets and the origins CORS and the guards accept (TS `webGuards(deps)`).
    pub guards: WebGuards,
    /// The SPA bundle to serve outside `/api`; only overlordd passes it.
    pub web_dist: Option<PathBuf>,
    /// Runs an `overlord` verb for the user's session (TS `ownVerb`, and the verbs the panel calls).
    pub verbs: Arc<dyn Verbs>,
    /// The lavish server artifacts are served by, started on demand (`lavish`).
    pub lavish: Arc<Lavish>,
    /// The artifacts a viewer framed lately, whose files the change stream watches (`lavish::watch`).
    pub artifact_watch: Arc<crate::lavish::watch::Watch>,
    /// The pages that open an artifact as it is published (`lavish::shows`).
    pub artifact_shows: Arc<crate::lavish::shows::Shows>,
    /// The capabilities plugin frames load their files under (`plugins::frame`).
    pub plugins: Arc<crate::plugins::Plugins>,
    /// Each route group's test doubles.
    pub seams: Seams,
    /// Vigie's change counter as its webhooks and the stream's backstop announced it (while Vigie is on).
    pub generation: crate::vigie::events::Generation,
    /// omp's last answer on each HTTP MCP server: `GET /mcp-servers` serves it without waiting on omp.
    pub mcp_probes: Arc<crate::mcp_auth::McpProbes>,
    /// The MCP logins omp runs now and each server's last failed one (`POST /mcp-auth/login`).
    pub mcp_logins: Arc<crate::mcp_auth::McpLogins>,
    /// When this overlordd's API was built (epoch seconds): a restarted overlordd answers a later one (`GET /api/restart`).
    pub started_ts: f64,
    /// Where `/api/mcp` reports each tool call (`telemetry::mcp_analytics`); none: nothing is reported.
    pub mcp_analytics: Option<Arc<posthog::mcp::McpAnalytics>>,
    /// The user's open terminals (`api::routes::terminals`); overlordd ends them as it stops.
    pub terminals: Arc<crate::terminal::Terminals>,
    /// The nodes' uplinks (`/node/v1/uplink`, distributed Overlord): who is connected, and what they last said.
    pub nodes: Arc<crate::node::link::Links>,
    /// Where `POST /api/github/token` gets a session's GitHub token (`github_broker::source_for_daemon`).
    pub github_tokens: Arc<dyn crate::github_broker::GithubTokenSource>,
}

impl std::fmt::Debug for ApiDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiDeps")
            .field("web", &self.web)
            .field("web_dist", &self.web_dist)
            .field("seams", &self.seams)
            .finish_non_exhaustive()
    }
}

impl ApiDeps {
    /// The API over `swarm` (its db, env and clock), `rpc`, the bearer `token` and the node `nodes` the uplink route
    /// links into (the very `Links` the backend reads): no web app, no SPA, child verbs against the swarm's state dir,
    /// every seam at its production default.
    pub fn new(
        swarm: Swarm,
        rpc: Arc<dyn Backend>,
        token: impl Into<String>,
        nodes: Arc<crate::node::link::Links>,
    ) -> ApiDeps {
        let verbs: Arc<dyn Verbs> = Arc::new(ChildVerbs::of(&swarm.env, Arc::clone(&rpc)));
        let lavish = Arc::new(Lavish::new(&swarm.env, Arc::clone(&swarm.clock)));
        let started_ts = swarm.clock.now();
        let mcp_probes = Arc::new(crate::mcp_auth::McpProbes::new(
            Arc::new(overlord_core::RealExec::new(swarm.env.clone())),
            Arc::clone(&swarm.clock),
        ));
        let mcp_logins = Arc::new(crate::mcp_auth::McpLogins::new(
            Arc::new(crate::mcp_auth::OmpLogin),
            Arc::clone(&swarm.clock),
        ));
        // Both capability holders read `lavish.capability-ttl-seconds` once, at start: the lavish runtime's and the
        // plugin frames', so a plugin link opens for the same time a lavish artifact link does.
        let plugins = Arc::new(crate::plugins::Plugins::of_env(&swarm.env));
        let terminals = Arc::new(crate::terminal::Terminals::new(
            Arc::new(crate::terminal::pty::RealPty),
            Arc::clone(&swarm.db),
            Arc::clone(&swarm.clock),
            crate::terminal::orphans::Ledger::new(
                crate::guard::session::state_dir(&swarm.env).join("terminals"),
                Arc::new(crate::terminal::orphans::HostProcesses::new(Arc::new(
                    overlord_core::RealExec::new(swarm.env.clone()),
                ))),
            ),
        ));
        let github_tokens = crate::github_broker::source_for_daemon(
            &swarm.env,
            Arc::new(overlord_core::RealExec::new(swarm.env.clone())),
        );
        ApiDeps {
            github_tokens,
            terminals,
            started_ts,
            db: Arc::clone(&swarm.db),
            env: swarm.env.clone(),
            clock: Arc::clone(&swarm.clock),
            rpc,
            swarm: Arc::new(swarm),
            token: token.into(),
            web: None,
            guards: WebGuards::default(),
            web_dist: None,
            verbs,
            lavish,
            artifact_watch: Arc::default(),
            artifact_shows: Arc::default(),
            plugins,
            seams: Seams::default(),
            generation: crate::vigie::events::Generation::default(),
            mcp_probes,
            mcp_logins,
            mcp_analytics: None,
            nodes,
        }
    }

    /// The db, locked; never hold the guard across an await.
    pub fn db(&self) -> MutexGuard<'_, Db> {
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Epoch seconds.
    pub fn now(&self) -> f64 {
        self.clock.now()
    }

    /// The origins a browser may call `/api` from (TS `webGuards(deps).origins()`), read once.
    pub fn origins(&self) -> &[String] {
        self.guards.origins(&self.env, self.web.as_ref())
    }

    /// One `overlord` verb run for the user's session, off the async runtime: its last JSON line on stdout.
    pub async fn verb(&self, argv: Vec<String>) -> Result<Value, Error> {
        let verbs = Arc::clone(&self.verbs);
        tokio::task::spawn_blocking(move || verbs.run(&argv))
            .await
            .map_err(Error::internal)?
    }
}

/// `/healthz`'s body and a newline, compact as `JSON.stringify` prints it: `{"commit":<sha or null>,"ok":true}`, or
/// `{"commit":null,"ok":false,"omp":<why>}` while sessions cannot run, so an upgrade waiting for its commit rolls back.
pub fn health_body(commit: Option<&str>, omp: Result<(), &str>) -> String {
    let body = match omp {
        Ok(()) => Health {
            commit,
            ok: true,
            omp: None,
        },
        Err(why) => Health {
            commit: None,
            ok: false,
            omp: Some(why),
        },
    };
    format!("{}\n", serde_json::to_string(&body).unwrap_or_default())
}

/// `/healthz`'s body.
#[derive(serde::Serialize)]
struct Health<'a> {
    commit: Option<&'a str>,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    omp: Option<&'a str>,
}

/// The JSON API under `/api`: the routes behind CORS and the gate ([`gate`]), each with its body cap and audit,
/// `GET /api/openapi.json` (the generated document, open to anyone), and a 404 for anything else.
pub fn router(deps: Shared) -> Router {
    let (api, _) = routes::router().split_for_parts();
    let api = api
        .route(
            "/openapi.json",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "application/json")],
                    openapi::text(),
                )
            }),
        )
        .fallback(gate::no_route)
        .method_not_allowed_fallback(gate::no_route)
        .layer(middleware::from_fn_with_state(
            Arc::clone(&deps),
            gate::gate,
        ))
        .layer(DefaultBodyLimit::disable())
        .layer(gate::cors(&deps));
    // `/api/` itself: the nested fallback's catch-all needs a character past the slash, so it is routed here, behind
    // the same gate.
    let root = Router::new()
        .route("/api/", any(gate::no_route))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&deps),
            gate::gate,
        ))
        .layer(gate::cors(&deps));
    Router::new().nest("/api", api).merge(root).with_state(deps)
}

/// TS `serveApp`: the API under `/api`, the unauthenticated `/healthz`, the lavish proxy (`/lavish/v/`) and the plugin frames' files (`/plugins/v/`), each authorized by its
/// capabilities, and the SPA bundle when `deps.web_dist` names
/// one. `commit` is the pin read once at boot: `current` may already name the next version while this process still
/// answers, and the upgrade's health check must not take this answer for the new one. `/healthz` asks
/// `deps.seams.health` on each request, and answers 200 either way.
pub fn serve_app(deps: ApiDeps, commit: Option<&str>) -> Router {
    let deps = Arc::new(deps);
    let commit = commit.map(str::to_owned);
    let check = deps.seams.health.clone();
    let health = get(move || {
        let omp = (check.0)();
        let body = health_body(
            commit.as_deref(),
            omp.as_ref().copied().map_err(String::as_str),
        );
        async move {
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/json")],
                body,
            )
        }
    });
    Router::new()
        .route("/healthz", health)
        .merge(crate::lavish::proxy::router(Arc::clone(&deps)))
        .merge(crate::plugins::frame::router(Arc::clone(&deps)))
        .merge(crate::node::http::router(Arc::clone(&deps)))
        .merge(router(Arc::clone(&deps)))
        .fallback(move |req: Request| async move { static_files::serve(&deps, req).await })
}

/// What overlordd serves: the bearer token (created on first start), its own host's client
/// file (enrolled when that home has none), the web app over `db`, the SPA bundle when one is installed, the
/// footprint runner's running analyses, the MCP analytics `/api/mcp` reports to, and `/healthz` reading omp's last
/// readiness ([`crate::omp::ready`]).
pub fn daemon_app(
    swarm: Swarm,
    rpc: Arc<dyn Backend>,
    commit: Option<&str>,
    footprint_running: Option<routes::panel::FootprintRunning>,
    lavish: Arc<Lavish>,
    mcp_analytics: Option<Arc<posthog::mcp::McpAnalytics>>,
    nodes: Arc<crate::node::link::Links>,
) -> Result<(Router, Arc<crate::terminal::Terminals>), Error> {
    let dir = overlord_core::state::StateDir::resolve(&swarm.env)?;
    let api_token = token::ensure_api_token(&dir)?;
    crate::cli::enroll::enroll_host(&swarm.db(), &swarm.env, swarm.clock.now())?;
    let web = web::web_deps(&swarm.db(), &swarm.env)?;
    let web_dist = static_files::web_dist(&swarm.env);
    let mut deps = ApiDeps::new(swarm, rpc, api_token, nodes);
    deps.web = Some(web);
    deps.web_dist = web_dist;
    deps.lavish = lavish;
    deps.mcp_analytics = mcp_analytics;
    deps.seams.panel.footprint_running = footprint_running;
    deps.seams.health = HealthCheck(Arc::new(crate::omp::ready));
    let terminals = Arc::clone(&deps.terminals);
    Ok((serve_app(deps, commit), terminals))
}

#[cfg(test)]
mod tests {
    use super::health_body;

    #[test]
    fn healthz_names_the_commit_or_null_and_no_commit_while_omp_is_unusable() {
        assert_eq!(
            health_body(Some("abc"), Ok(())),
            "{\"commit\":\"abc\",\"ok\":true}\n"
        );
        assert_eq!(health_body(None, Ok(())), "{\"commit\":null,\"ok\":true}\n");
        assert_eq!(
            health_body(Some("abc"), Err("no omp")),
            "{\"commit\":null,\"ok\":false,\"omp\":\"no omp\"}\n"
        );
    }
}
