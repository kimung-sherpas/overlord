//! `GET /stream`: one front's change stream ([`crate::api::stream`]): `changed` events naming the topics whose reads
//! moved, for its workspace and the host, an `artifact` event for each artifact published in it, and a `ping` every
//! heartbeat, for as long as its caller may read.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::Extension;
use utoipa_axum::router::{OpenApiRouter, UtoipaMethodRouterExt};
use utoipa_axum::routes;

use super::events::session_alive;
use crate::api::events::HEARTBEAT;
use crate::api::extract::Query;
use crate::api::gate::read;
use crate::api::schema::{self, StreamQuery};
use crate::api::stream::{ChangeHub, TICK, changes_response};
use crate::api::{ApiDeps, ApiError, Call, Reply, Shared};

/// What this group may be handed instead of its production default: a shorter tick and heartbeat.
#[derive(Debug, Default, Clone)]
pub struct StreamSeams {
    /// [`TICK`] by default.
    pub tick: Option<Duration>,
    /// [`HEARTBEAT`] by default.
    pub heartbeat: Option<Duration>,
}

/// The app's one hub, built on the first stream from the deps it reads with.
#[derive(Debug, Clone, Default)]
struct Hub(Arc<OnceLock<ChangeHub>>);

impl Hub {
    fn get(&self, deps: &ApiDeps) -> &ChangeHub {
        self.0
            .get_or_init(|| ChangeHub::new(deps.seams.stream.tick.unwrap_or(TICK)))
    }
}

pub fn router() -> OpenApiRouter<Shared> {
    OpenApiRouter::new().routes(read().on(routes!(stream).layer(Extension(Hub::default()))))
}

#[utoipa::path(
    get,
    path = "/stream",
    tag = "events",
    params(StreamQuery),
    responses(
        (status = 200, description = "The reads of the workspace and of the host that changed, as `changed` events naming their topics (`snapshot`, `sessions`, `todos`, `processes`, `usage`, `upgrade`, `preflight`, `mcp-auth`, `skills`, `mimic`, `artifacts`, `node-approvals`, `approvals`, per plugin `plugin:<id>` and `plugin-files:<id>`, per session `status:<session>` and `titles:<session>`, and per framed open artifact `artifact:<id>`); unless `opens_artifacts=false`, an `artifact` event (`StreamArtifact`) for each artifact a session of the workspace publishes, for the page to show; and a `ping` event every 15 s", body = schema::StreamChanged, content_type = "text/event-stream"),
        (status = 400, description = "The query does not fit", body = schema::Error),
        (status = 401, description = "Missing or wrong bearer token, and no session", body = schema::Error)
    )
)]
async fn stream(
    call: Call,
    Extension(hub): Extension<Hub>,
    Query(StreamQuery {
        project,
        opens_artifacts,
    }): Query<StreamQuery>,
) -> Result<Reply, ApiError> {
    let subscription = hub.get(&call.deps).subscribe(&call.deps, &project);
    let shows = opens_artifacts
        .unwrap_or(true)
        .then(|| call.deps.artifact_shows.subscribe(&project));
    let heartbeat = call.deps.seams.stream.heartbeat.unwrap_or(HEARTBEAT);
    let alive = session_alive(&call.deps, call.principal.as_ref());
    Ok(Reply::raw(changes_response(
        subscription,
        shows,
        heartbeat,
        alive,
    )))
}
