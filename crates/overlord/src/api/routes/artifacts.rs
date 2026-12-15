//! `POST /artifacts`, `GET /artifacts`, `POST /artifacts/{id}/frame` and `POST /artifacts/{id}/end`: the HTML artifacts
//! agents publish with `overlord lavish` and the user views in the web app. Who may do what is decided here (a session's token
//! publishes, lists its own and ends its own; the user's web session frames, lists and ends); what each does is
//! [`crate::lavish::service`]'s.

use axum::http::{Method, StatusCode};
use overlord_core::Error;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::api::extract::{self, ANY, Json, Path, Query};
use crate::api::gate::{audited, read};
use crate::api::http::{ApiError, Call, Principal, Reply, Shared, Target, ok};
use crate::api::schema::{self, MaybeProject};
use crate::lavish::service::{self, Author, Ender, Scheme};
use crate::lavish::store::{self, Artifact, ArtifactState};

/// What a session's token may do to artifacts besides run verbs: publish, list its own, end its own (the handlers check
/// ownership). Paths as sent, `/api` included.
pub fn child_may(method: &Method, path: &str) -> bool {
    match *method {
        Method::POST | Method::GET if path == "/api/artifacts" => true,
        Method::POST => path
            .strip_prefix("/api/artifacts/")
            .and_then(|rest| rest.strip_suffix("/end"))
            .is_some_and(|id| !id.is_empty() && !id.contains('/')),
        _ => false,
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct PublishBody {
    /// The HTML file: absolute, inside the session's worktree (or working directory), `.html` or `.htm`.
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub file: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PublishedView {
    pub id: String,
    pub title: String,
    /// The web app's link to the author's chat with the artifact's panel open.
    pub url: String,
    /// An Overlord page of the workspace was open and now shows the artifact: the link need not be opened.
    pub shown: bool,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum StateView {
    Open,
    Ended,
    Archived,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactView {
    pub id: String,
    pub session: String,
    pub slug: Option<String>,
    pub title: String,
    pub state: StateView,
    pub file: String,
    pub created_ts: f64,
    pub updated_ts: f64,
    pub ended_ts: Option<f64>,
}

fn state_view(state: ArtifactState) -> StateView {
    match state {
        ArtifactState::Open => StateView::Open,
        ArtifactState::Ended => StateView::Ended,
        ArtifactState::Archived => StateView::Archived,
    }
}

fn view(a: Artifact) -> ArtifactView {
    ArtifactView {
        id: a.id,
        session: a.session,
        slug: a.slug,
        title: a.title,
        state: state_view(a.state),
        file: a.file.to_string_lossy().into_owned(),
        created_ts: a.created_ts,
        updated_ts: a.updated_ts,
        ended_ts: a.ended_ts,
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SchemeBody {
    Light,
    Dark,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct FrameBody {
    pub scheme: SchemeBody,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ArtifactFrame {
    /// The iframe's `src`, under a capability: `/lavish/v/<cap>/artifact/<key>/index.html?…`.
    pub src: String,
    pub revision: u64,
    pub title: String,
    pub state: StateView,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct ListQuery {
    #[serde(default, deserialize_with = "extract::opt_text::<_, 1, ANY>")]
    #[param(min_length = 1, nullable = false)]
    project: Option<String>,
    #[serde(default, deserialize_with = "extract::opt_text::<_, 1, ANY>")]
    #[param(min_length = 1, nullable = false)]
    session: Option<String>,
    #[serde(default, deserialize_with = "extract::opt_text::<_, 1, ANY>")]
    #[param(min_length = 1, nullable = false)]
    slug: Option<String>,
}

/// The workspace the call acts in: a session's token its own (naming another is refused), anyone else's the `project`
/// they name.
fn workspace_of(call: &Call, project: Option<&str>) -> Result<String, ApiError> {
    match &call.principal {
        Some(Principal::Child { workspace, .. }) => {
            if project.is_some_and(|p| p != workspace) {
                return Err(ApiError::http(
                    StatusCode::FORBIDDEN,
                    "a session acts in its own workspace",
                ));
            }
            Ok(workspace.clone())
        }
        _ => project
            .map(str::to_owned)
            .ok_or_else(|| ApiError::Invalid("project is required".to_owned())),
    }
}

#[utoipa::path(
    post,
    path = "/artifacts",
    tag = "artifacts",
    params(MaybeProject),
    request_body(content = PublishBody),
    responses(
        (status = 200, description = "Published: the artifact's id, title and the web app's link to it", body = PublishedView),
        (status = 400, description = "The body does not fit", body = schema::Error),
        (status = 401, description = "Missing or wrong bearer token, and no session", body = schema::Error),
        (status = 403, description = "The query names another workspace than the session's", body = schema::Error),
        (status = 409, description = "The caller is not a session, or the file is not an HTML file inside its worktree or working directory", body = schema::Error),
        (status = 413, description = "The body is larger than this route's cap", body = schema::Error),
        (status = 503, description = "Lavish could not be started: its install is missing or it keeps failing", body = schema::Error)
    )
)]
async fn publish(
    call: Call,
    Query(MaybeProject { project }): Query<MaybeProject>,
    Json(body): Json<PublishBody>,
) -> Result<Reply, ApiError> {
    let Some(Principal::Child { session, workspace }) = call.principal.clone() else {
        return Err(Error::refused(
            "only a session publishes: an artifact has an authoring session",
        )
        .into());
    };
    workspace_of(&call, project.as_deref())?;
    let published =
        service::publish(&call.deps, &Author { workspace, session }, &body.file).await?;
    Ok(ok(PublishedView {
        id: published.id.clone(),
        title: published.title,
        url: published.url,
        shown: published.shown,
    })?
    .detail(published.id))
}

#[utoipa::path(
    get,
    path = "/artifacts",
    tag = "artifacts",
    params(ListQuery),
    responses(
        (status = 200, description = "The workspace's artifacts, newest first, narrowed to a session and/or a ticket; a session's token sees its own session's alone", body = Vec<ArtifactView>),
        (status = 400, description = "The query does not fit, or names no project", body = schema::Error),
        (status = 401, description = "Missing or wrong bearer token, and no session", body = schema::Error),
        (status = 403, description = "The query names another workspace than the session's", body = schema::Error)
    )
)]
async fn list(call: Call, Query(q): Query<ListQuery>) -> Result<Reply, ApiError> {
    let workspace = workspace_of(&call, q.project.as_deref())?;
    let session = match &call.principal {
        Some(Principal::Child { session, .. }) => Some(session.clone()),
        _ => q.session,
    };
    let rows = store::list(
        &call.deps.db(),
        &workspace,
        session.as_deref(),
        q.slug.as_deref(),
    )?;
    ok(rows.into_iter().map(view).collect::<Vec<_>>())
}

#[utoipa::path(
    post,
    path = "/artifacts/{id}/frame",
    tag = "artifacts",
    params(("id" = String, Path), schema::Project),
    request_body(content = FrameBody),
    responses(
        (status = 200, description = "A frame of the artifact: lavish started if it was not running, the load handed over, the iframe's `src` under a fresh capability", body = ArtifactFrame),
        (status = 400, description = "The body or the query does not fit", body = schema::Error),
        (status = 401, description = "Missing or wrong bearer token, and no session", body = schema::Error),
        (status = 403, description = "A session's mutation without a listed Origin or its x-overlord-csrf, or a session's token", body = schema::Error),
        (status = 404, description = "No such artifact", body = schema::Error),
        (status = 409, description = "The caller is not the user's web session, or the artifact's file is gone", body = schema::Error),
        (status = 413, description = "The body is larger than this route's cap", body = schema::Error),
        (status = 429, description = "A session's mutation past its address's or its session's action bucket", body = schema::Error),
        (status = 503, description = "Lavish could not be started or did not answer", body = schema::Error)
    )
)]
async fn frame(
    call: Call,
    Query(schema::Project { project }): Query<schema::Project>,
    Path(id): Path<String>,
    Json(body): Json<FrameBody>,
) -> Result<Reply, ApiError> {
    call.user_only("only the user's web session views an artifact")?;
    let Some(Principal::Session { session_id, .. }) = &call.principal else {
        return Err(Error::refused("only the user's web session views an artifact").into());
    };
    let scheme = match body.scheme {
        SchemeBody::Light => Scheme::Light,
        SchemeBody::Dark => Scheme::Dark,
    };
    let framed = service::frame(&call.deps, &project, &id, scheme, session_id).await?;
    // The change stream watches this artifact's file while a viewer holds a frame (`lavish::watch`).
    call.deps
        .artifact_watch
        .touch(&project, &id, call.deps.now());
    ok(ArtifactFrame {
        src: framed.src,
        revision: framed.revision,
        title: framed.title,
        state: state_view(framed.state),
    })
}

#[utoipa::path(
    post,
    path = "/artifacts/{id}/end",
    tag = "artifacts",
    params(("id" = String, Path), MaybeProject),
    responses(
        (status = 200, description = "The artifact, ended (an artifact that was not open is answered as it is)", body = ArtifactView),
        (status = 400, description = "The query names no project", body = schema::Error),
        (status = 401, description = "Missing or wrong bearer token, and no session", body = schema::Error),
        (status = 403, description = "Not its author, or a session's mutation without a listed Origin or its x-overlord-csrf", body = schema::Error),
        (status = 404, description = "No such artifact", body = schema::Error),
        (status = 409, description = "The caller is neither its author's token nor the user's web session", body = schema::Error),
        (status = 429, description = "A session's mutation past its address's or its session's action bucket", body = schema::Error)
    )
)]
async fn end(
    call: Call,
    Query(MaybeProject { project }): Query<MaybeProject>,
    Path(id): Path<String>,
) -> Result<Reply, ApiError> {
    let workspace = workspace_of(&call, project.as_deref())?;
    let ended = match &call.principal {
        Some(Principal::Child { session, .. }) => {
            service::end(&call.deps, &workspace, &id, Ender::Author(session)).await?
        }
        _ if call.from_web_session() => {
            service::end(&call.deps, &workspace, &id, Ender::User).await?
        }
        _ => {
            return Err(Error::refused(
                "only its author or the user's web session ends an artifact",
            )
            .into());
        }
    };
    Ok(ok(view(ended))?.detail(id))
}

pub fn router() -> OpenApiRouter<Shared> {
    OpenApiRouter::new()
        .routes(audited("artifact.publish", Target::Fixed("artifact")).on(routes!(publish)))
        .routes(read().on(routes!(list)))
        .routes(read().on(routes!(frame)))
        .routes(audited("artifact.end", Target::Param("id")).on(routes!(end)))
}

#[cfg(test)]
mod tests {
    use axum::http::Method;

    use super::child_may;

    #[test]
    fn a_sessions_token_may_publish_list_and_end_and_nothing_else_of_artifacts() {
        assert!(child_may(&Method::POST, "/api/artifacts"));
        assert!(child_may(&Method::GET, "/api/artifacts"));
        assert!(child_may(&Method::POST, "/api/artifacts/art-k3j9x2qd/end"));
        assert!(!child_may(
            &Method::POST,
            "/api/artifacts/art-k3j9x2qd/frame"
        ));
        assert!(!child_may(&Method::DELETE, "/api/artifacts"));
        assert!(!child_may(&Method::POST, "/api/artifacts//end"));
        assert!(!child_may(&Method::POST, "/api/artifacts/a/b/end"));
        assert!(!child_may(&Method::GET, "/api/artifacts/art-k3j9x2qd"));
    }
}
