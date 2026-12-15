//! What publishing, framing and ending an artifact do. The routes (`api::routes::artifacts`) check who calls; this checks
//! the file, talks to lavish through the adapter, keeps the row and the Brief pin, and tells the workspace's open pages to
//! show what was published.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use overlord_core::Error;
use overlord_core::http::encode_uri_component;
use overlord_core::levels::Level;
use overlord_db::Db;

use super::adapter;
use super::capability::Grant;
use super::runtime::Endpoint;
use super::shows::Shown;
use super::store::{self, Artifact, ArtifactState, NewArtifact};
use crate::api::{ApiDeps, ApiError};
use crate::pins::{KeptAction, PinInput, Store as Pins, fit_title};
use crate::store::tickets::open_of_session;

/// The session that publishes, in its workspace.
#[derive(Debug, Clone)]
pub struct Author {
    pub workspace: String,
    pub session: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    pub id: String,
    pub title: String,
    pub url: String,
    /// An Overlord page of the workspace was open and was told to show it.
    pub shown: bool,
}

/// The web app's link to the artifact: the author's chat with the panel open.
pub fn app_url(deps: &ApiDeps, session: &str, id: &str) -> String {
    let origin = deps.web.as_ref().map_or_else(
        || crate::bind::overlord_url(&deps.env),
        |web| web.origin.clone(),
    );
    format!(
        "{}/sessions/{}?artifact={id}",
        origin.trim_end_matches('/'),
        encode_uri_component(session)
    )
}

fn is_html(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
}

/// The ticket the author works (its head) and the folder its artifacts live in: that ticket's worktree, else the
/// session's working directory.
async fn home_of(deps: &ApiDeps, author: &Author) -> Result<(Option<String>, PathBuf), ApiError> {
    let tickets = open_of_session(&deps.db(), &author.workspace, &author.session)?;
    let slug = tickets.first().map(|t| t.slug.clone());
    if let Some(worktree) = tickets.first().and_then(|t| t.worktree.clone()) {
        return Ok((slug, PathBuf::from(worktree)));
    }
    let cwd = deps
        .rpc
        .status(&author.session)
        .await?
        .status
        .and_then(|s| s.cwd);
    match cwd {
        Some(cwd) => Ok((slug, PathBuf::from(cwd))),
        None => Err(Error::refused(format!(
            "{} has no worktree or working directory to publish from: an artifact lives inside one",
            author.session
        ))
        .into()),
    }
}

/// The canonical path of a file reached through a link can be bytes that are not text, which lavish's JSON cannot carry.
fn require_utf8(canonical: &Path) -> Result<(), Error> {
    match canonical.to_str() {
        Some(_) => Ok(()),
        None => Err(Error::refused(format!(
            "{} is not valid UTF-8, and lavish takes its paths as text: rename the file or a folder above it",
            canonical.display()
        ))),
    }
}

/// `file` canonical, when it is an existing HTML file inside `home` once links are resolved.
fn checked(file: &str, home: &Path) -> Result<PathBuf, Error> {
    let path = Path::new(file);
    if !path.is_absolute() {
        return Err(Error::refused(format!("{file} is not an absolute path")));
    }
    if !is_html(path) {
        return Err(Error::refused(format!(
            "{file} is not an HTML file: lavish serves .html and .htm files"
        )));
    }
    let canonical = std::fs::canonicalize(path).map_err(|e| {
        Error::refused(format!(
            "{file}: {}",
            if e.kind() == std::io::ErrorKind::NotFound {
                "No such file".to_owned()
            } else {
                e.to_string()
            }
        ))
    })?;
    require_utf8(&canonical)?;
    let inside = std::fs::canonicalize(home)
        .map_err(|e| Error::refused(format!("{}: {e}", home.display())))?;
    if !canonical.starts_with(&inside) || !canonical.is_file() || !is_html(&canonical) {
        return Err(Error::refused(format!(
            "{} is outside {}, or not an HTML file: keep the artifact in its own folder inside your worktree (.lavish/<name>/index.html), since lavish serves the file's whole directory tree",
            canonical.display(),
            inside.display()
        )));
    }
    Ok(canonical)
}

/// The first 64 KiB of the file as text, enough for its `<title>`.
fn head_of(file: &Path) -> String {
    let mut bytes = Vec::new();
    if let Ok(opened) = std::fs::File::open(file) {
        let _ = opened.take(64 * 1024).read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn title_of(file: &Path) -> String {
    adapter::html_title(&head_of(file)).unwrap_or_else(|| {
        file.file_name().map_or_else(
            || "artifact".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        )
    })
}

fn pin_source(id: &str) -> String {
    format!("artifact:{id}")
}

/// Mark the artifact's Brief pin done; nothing happens when it holds none.
pub fn drop_pin(db: &Db, workspace: &str, id: &str, now: f64) -> Result<(), Error> {
    Pins::new(db, workspace).keep_source_pin(&pin_source(id), now, None)?;
    Ok(())
}

/// The user sent `session` a message citing its artifacts (`[cite · artifact <id> · …]`): each open one it published is
/// answered, so its Brief pin leaves Keep in mind. The artifact stays open; publishing it again brings the pin back.
pub fn feedback_sent(db: &Db, session: &str, message: &str, now: f64) -> Result<(), Error> {
    for (at, _) in message.match_indices("[cite · artifact ") {
        let Some(id) = message
            .get(at + "[cite · artifact ".len()..)
            .and_then(|rest| rest.split(' ').next())
        else {
            continue;
        };
        if let Some(artifact) = store::open_of_author(db, id, session)? {
            drop_pin(db, &artifact.workspace, &artifact.id, now)?;
        }
    }
    Ok(())
}

/// The artifact's pin in the Brief, under "Keep in mind": held open while the artifact is `open` (titled with its title,
/// linking to its panel), closed otherwise. A pin the user dismissed comes back when the artifact is published again.
pub fn keep_pin(deps: &ApiDeps, artifact: &Artifact, open: bool) -> Result<(), Error> {
    let db = deps.db();
    let now = deps.now();
    if !open {
        return drop_pin(&db, &artifact.workspace, &artifact.id, now);
    }
    let pins = Pins::new(&db, &artifact.workspace);
    let source = pin_source(&artifact.id);
    let want = PinInput {
        title: fit_title(&artifact.title, "Artifact"),
        text: String::new(),
        links: vec![app_url(deps, &artifact.session, &artifact.id)],
        cmd: None,
        level: Level::None,
        until: None,
        expires_in: None,
        doc: None,
    };
    let kept = pins.keep_source_pin(&source, now, Some(&want))?;
    if kept.action == KeptAction::Dismissed
        && let Some(id) = kept.id
    {
        pins.undone(&id, now)?;
    }
    Ok(())
}

/// Publish `file` as `author`: the same artifact when the file is open already, a reopened one when it had ended.
pub async fn publish(deps: &ApiDeps, author: &Author, file: &str) -> Result<Published, ApiError> {
    let (slug, home) = home_of(deps, author).await?;
    let file = {
        let file = file.to_owned();
        tokio::task::spawn_blocking(move || checked(&file, &home))
            .await
            .map_err(Error::internal)??
    };
    let title = {
        let file = file.clone();
        tokio::task::spawn_blocking(move || title_of(&file))
            .await
            .map_err(Error::internal)?
    };
    let endpoint = deps.lavish.ensure().await?;
    let key = match adapter::open(deps.lavish.http(), endpoint.port, &file).await {
        Err(e) if adapter::gone(&e) => {
            let again = relaunched(deps, &endpoint, &e).await?;
            adapter::open(deps.lavish.http(), again.port, &file).await?
        }
        opened => opened?,
    };
    let (artifact, _how) = store::publish(
        &deps.db(),
        &author.workspace,
        &NewArtifact {
            session: &author.session,
            slug: slug.as_deref(),
            file: &file,
            title: &title,
            lavish_key: &key,
        },
        deps.now(),
    )?;
    keep_pin(deps, &artifact, true)?;
    let shown = deps.artifact_shows.show(Shown {
        workspace: artifact.workspace.clone(),
        session: artifact.session.clone(),
        id: artifact.id.clone(),
    });
    Ok(Published {
        url: app_url(deps, &artifact.session, &artifact.id),
        title: artifact.title,
        id: artifact.id,
        shown,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Light,
    Dark,
}

impl Scheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Scheme::Light => "light",
            Scheme::Dark => "dark",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Framed {
    pub src: String,
    pub revision: u64,
    pub title: String,
    pub state: ArtifactState,
}

/// A frame of `id` for the user's web session `web_session`: lavish is started when it is not running, told of the file again
/// (so a reset state costs nothing), a load handed over, and a capability minted for its path.
pub async fn frame(
    deps: &ApiDeps,
    workspace: &str,
    id: &str,
    scheme: Scheme,
    web_session: &str,
) -> Result<Framed, ApiError> {
    let artifact = store::get(&deps.db(), workspace, id)?
        .ok_or_else(|| Error::NotFound(format!("no artifact {id}")))?;
    let present = {
        let file = artifact.file.clone();
        tokio::task::spawn_blocking(move || file.is_file())
            .await
            .map_err(Error::internal)?
    };
    if !present {
        return Err(Error::refused(format!(
            "the artifact's file is gone: {}",
            artifact.file.display()
        ))
        .into());
    }
    let endpoint = deps.lavish.ensure().await?;
    let (key, load) = match frame_load(deps, &endpoint, &artifact.file).await {
        Err(e) if adapter::gone(&e) => {
            let again = relaunched(deps, &endpoint, &e).await?;
            frame_load(deps, &again, &artifact.file).await?
        }
        loaded => loaded?,
    };
    let title = {
        let file = artifact.file.clone();
        tokio::task::spawn_blocking(move || title_of(&file))
            .await
            .map_err(Error::internal)?
    };
    let now = deps.now();
    {
        let db = deps.db();
        if key != artifact.lavish_key {
            store::set_key(&db, workspace, id, &key, now)?;
        }
        if title != artifact.title {
            store::set_title(&db, workspace, id, &title, now)?;
        }
    }
    if title != artifact.title && artifact.state == ArtifactState::Open {
        keep_pin(
            deps,
            &Artifact {
                title: title.clone(),
                ..artifact.clone()
            },
            true,
        )?;
    }
    let cap = deps.lavish.capabilities.mint(
        Grant {
            workspace: workspace.to_owned(),
            id: id.to_owned(),
            key: key.clone(),
        },
        web_session,
        now,
    )?;
    Ok(Framed {
        src: adapter::artifact_src(&cap, &key, &load, scheme.as_str()),
        revision: load.artifact_revision,
        title,
        state: artifact.state,
    })
}

/// Who ends an artifact.
#[derive(Debug, Clone, Copy)]
pub enum Ender<'a> {
    /// The session that published it.
    Author(&'a str),
    /// The user, from the viewer.
    User,
}

/// End `id`: lavish is told when it runs (never started for this, but for the one retry when it exited in the gap), the
/// row is `ended`, the Brief pin closes. Ending an artifact that is not open changes nothing.
pub async fn end(
    deps: &ApiDeps,
    workspace: &str,
    id: &str,
    ender: Ender<'_>,
) -> Result<Artifact, ApiError> {
    let artifact = store::get(&deps.db(), workspace, id)?
        .ok_or_else(|| Error::NotFound(format!("no artifact {id}")))?;
    if let Ender::Author(session) = ender
        && artifact.session != session
    {
        return Err(ApiError::http(
            StatusCode::FORBIDDEN,
            "only its author or the user ends an artifact",
        ));
    }
    if artifact.state != ArtifactState::Open {
        return Ok(artifact);
    }
    if let Some(endpoint) = deps.lavish.running() {
        let http = deps.lavish.http();
        let told = match adapter::end(http, endpoint.port, &artifact.file).await {
            // Lavish exited in the gap: started again to hear the end, which it acts on (and exits a second later when
            // that was its last session).
            Err(e) if adapter::gone(&e) => match relaunched(deps, &endpoint, &e).await {
                Ok(again) => adapter::end(http, again.port, &artifact.file).await,
                Err(e) => Err(e),
            },
            told => told,
        };
        if let Err(e) = told {
            tracing::info!("lavish: the end of {id} was not passed on: {}", e.message());
        }
    }
    store::set_ended(&deps.db(), workspace, id, deps.now())?;
    keep_pin(deps, &artifact, false)?;
    Ok(store::get(&deps.db(), workspace, id)?.unwrap_or(artifact))
}

/// The lavish part of a frame: the file registered again (its key), then the handoff and its load, in `key`'s turn
/// ([`Lavish::handoff`](super::runtime::Lavish::handoff)) so a concurrent frame of the same artifact waits instead of
/// superseding this one mid-handshake.
async fn frame_load(
    deps: &ApiDeps,
    endpoint: &Endpoint,
    file: &Path,
) -> Result<(String, adapter::Load), Error> {
    let http = deps.lavish.http();
    let key = adapter::open(http, endpoint.port, file).await?;
    let _turn = deps.lavish.handoff(&key).await;
    let load = adapter::handshake(http, endpoint.port, &key).await?;
    Ok((key, load))
}

/// A call to `endpoint` found lavish gone ([`adapter::gone`]): that server is let go (`Lavish::lost`, which leaves alone
/// a newer one another caller started meanwhile) and the one `ensure` gives now is answered, for the one retry
/// `publish`, `frame` and `end` make. The proxy never retries: the viewer frames again.
async fn relaunched(deps: &ApiDeps, endpoint: &Endpoint, gone: &Error) -> Result<Endpoint, Error> {
    tracing::info!("lavish: {}; starting it again", gone.message());
    deps.lavish.lost(endpoint).await;
    deps.lavish.ensure().await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::os::unix::ffi::OsStrExt as _;

    use super::*;

    #[test]
    fn a_path_that_is_not_text_is_refused_with_its_name() {
        let path = Path::new(std::ffi::OsStr::from_bytes(b"/work/caf\xe9/index.html"));
        let refused = require_utf8(path).unwrap_err().to_string();
        assert!(
            refused.contains("not valid UTF-8") && refused.contains("caf"),
            "{refused}"
        );
        assert!(require_utf8(Path::new("/work/café/index.html")).is_ok());
    }
}
