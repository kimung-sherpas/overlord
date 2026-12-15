//! `GET /api/stream`: one front's change stream, through the router with the fake session host and a short tick; and
//! the hub's tick, which runs only while a stream is open.

use crate::tests::api_support;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use crate::api::Shared;
use crate::api::openapi::document;
use crate::api::stream::ChangeHub;
use crate::lavish::watch::{WATCH_FOR, Watch};
use api_support::{As, Fixture, KEY, T0, TOKEN, app, get, running, send};
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt as _;

#[tokio::test]
async fn the_tick_runs_only_while_a_stream_is_open() {
    let f = Fixture::new();
    let deps: Shared = Arc::new(f.deps());
    let hub = ChangeHub::new(Duration::from_millis(10));
    assert!(!hub.ticking(), "no stream, no tick");
    let one = hub.subscribe(&deps, KEY);
    let two = hub.subscribe(&deps, KEY);
    assert!(hub.ticking());
    drop(one);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(hub.ticking(), "one stream is still open");
    drop(two);
    for _ in 0..100 {
        if !hub.ticking() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the tick outlived its last stream");
}

const STREAM: &str = "/api/stream?project=%2Ftest%2Fworkspace";

/// An open stream as the client reads it: its body, and what arrived of the next message.
pub(crate) struct Wire {
    body: Body,
    text: String,
}

impl Wire {
    pub(crate) async fn open(api: &Router) -> Wire {
        Wire::open_at(api, STREAM).await
    }

    /// A stream at `uri`, a `/api/stream?…` with its own query.
    pub(crate) async fn open_at(api: &Router, uri: &str) -> Wire {
        let mut req = Request::builder()
            .uri(uri)
            .header("authorization", format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 50_000))));
        let res = api.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["content-type"], "text/event-stream");
        Wire {
            body: res.into_body(),
            text: String::new(),
        }
    }

    /// The next message (its event, its data) within `wait`; `None` when none came.
    async fn next(&mut self, wait: Duration) -> Option<(String, Value)> {
        use axum::body::HttpBody as _;
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            if let Some(end) = self.text.find("\n\n") {
                let block: String = self.text.drain(..end + 2).collect();
                if block.starts_with(':') {
                    continue;
                }
                let field = |name: &str| {
                    block
                        .lines()
                        .find_map(|l| l.strip_prefix(name)?.strip_prefix(": ").map(str::to_owned))
                };
                let data = field("data").unwrap_or_default();
                return Some((
                    field("event").unwrap_or_default(),
                    serde_json::from_str(&data).unwrap(),
                ));
            }
            let read = std::future::poll_fn(|cx| std::pin::Pin::new(&mut self.body).poll_frame(cx));
            let frame = tokio::time::timeout_at(deadline, read).await.ok()??;
            if let Ok(data) = frame.unwrap().into_data() {
                self.text.push_str(std::str::from_utf8(&data).unwrap());
            }
        }
    }

    /// The data of the next `artifact` event within `wait`, other events skipped; `None` when none came.
    pub(crate) async fn artifact(&mut self, wait: Duration) -> Option<Value> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let (event, data) = self.next(left).await?;
            if event == "artifact" {
                return Some(data);
            }
        }
    }

    /// The topics of the next `changed` event within `wait`, pings skipped; `None` when none came.
    pub(crate) async fn changed(&mut self, wait: Duration) -> Option<Vec<String>> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let (event, data) = self.next(left).await?;
            if event == "changed" {
                return Some(serde_json::from_value(data["topics"].clone()).unwrap());
            }
        }
    }
}

/// The API over `f` with a 20 ms tick.
fn api(f: &Fixture) -> Router {
    let mut deps = f.deps();
    deps.seams.stream.tick = Some(Duration::from_millis(20));
    app(deps)
}

#[tokio::test]
async fn needs_a_caller_and_a_workspace() {
    let f = Fixture::new();
    let api = api(&f);
    let anonymous = send(&api, Method::GET, STREAM, &As::Nobody, None).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        get(&api, "/api/stream").await.status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn names_a_topic_once_its_read_changes_and_only_then() {
    let f = Fixture::new();
    let api = api(&f);
    let mut wire = Wire::open(&api).await;
    // The first tick is the baseline; ticks that find nothing moved send nothing.
    assert_eq!(wire.changed(Duration::from_millis(300)).await, None);
    f.rpc
        .0
        .lock()
        .unwrap()
        .children
        .insert("Ann".into(), Some(running("/s/ann.jsonl")));
    let topics = wire
        .changed(Duration::from_secs(5))
        .await
        .expect("Ann's start is named");
    assert!(topics.contains(&"status:Ann".to_owned()), "{topics:?}");
    assert!(topics.contains(&"sessions".to_owned()), "{topics:?}");
    for unmoved in ["status:Bob", "titles:Ann", "todos", "upgrade", "mcp-auth"] {
        assert!(
            !topics.contains(&unmoved.to_owned()),
            "{unmoved} in {topics:?}"
        );
    }
    assert_eq!(wire.changed(Duration::from_millis(300)).await, None);
}

#[tokio::test]
async fn a_tick_asks_for_every_sessions_status_at_once() {
    let f = Fixture::new();
    f.rpc.0.lock().unwrap().status_delay = Duration::from_millis(40);
    let deps: Shared = Arc::new(f.deps());
    let hub = ChangeHub::new(Duration::from_millis(10));
    let _stream = hub.subscribe(&deps, KEY);
    for _ in 0..300 {
        // Lead, Ann and Bob.
        if f.rpc.0.lock().unwrap().status_peak >= 3 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the statuses were asked for one after the other");
}

#[tokio::test]
async fn pings_every_heartbeat() {
    let f = Fixture::new();
    let mut deps = f.deps();
    deps.seams.stream.heartbeat = Some(Duration::from_millis(30));
    let api = app(deps);
    let mut wire = Wire::open(&api).await;
    assert_eq!(
        wire.next(Duration::from_secs(2)).await,
        Some(("ping".to_owned(), json!({})))
    );
}

#[test]
fn the_document_names_the_changed_event() {
    assert_eq!(
        document()["paths"]["/api/stream"]["get"]["responses"]["200"]["content"]["text/event-stream"]
            ["schema"],
        json!({ "$ref": "#/components/schemas/StreamChanged" })
    );
}

#[tokio::test]
async fn the_sessions_summary_asks_for_every_status_at_once() {
    let f = Fixture::new();
    f.rpc.0.lock().unwrap().status_delay = Duration::from_millis(40);
    let deps = f.deps();
    let summaries = crate::api::reads::session_summaries(&deps, KEY, api_support::T0)
        .await
        .unwrap();
    assert_eq!(summaries.0.len(), 3, "Lead, Ann and Bob");
    assert_eq!(
        f.rpc.0.lock().unwrap().status_peak,
        3,
        "the statuses were asked for one after the other"
    );
}

#[tokio::test]
async fn a_tick_reads_every_watched_workspace_at_once() {
    const OTHER: &str = "/test/other";
    let f = Fixture::new();
    {
        let db = f.open_db();
        crate::store::workspaces::init_workspace(
            &db,
            OTHER,
            "Chief",
            api_support::T0,
            &crate::store::workspaces::WorkspaceFields::default(),
        )
        .unwrap();
    }
    f.rpc.0.lock().unwrap().status_delay = Duration::from_millis(200);
    let deps: Shared = Arc::new(f.deps());
    let hub = ChangeHub::new(Duration::from_millis(10));
    let _streams = (hub.subscribe(&deps, KEY), hub.subscribe(&deps, OTHER));
    for _ in 0..300 {
        // Lead, Ann and Bob of the first workspace, Chief of the other.
        if f.rpc.0.lock().unwrap().status_peak >= 4 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the workspaces were read one after the other");
}

#[test]
fn a_framed_artifact_stays_watched_for_two_minutes_then_drops() {
    let watch = Watch::default();
    watch.touch(KEY, "art-bbbbbbbb", 1000.0);
    watch.touch(KEY, "art-aaaaaaaa", 1000.0);
    watch.touch("/other", "art-cccccccc", 1000.0);
    assert_eq!(
        watch.live(KEY, 1000.0 + WATCH_FOR),
        ["art-aaaaaaaa", "art-bbbbbbbb"]
    );
    watch.touch(KEY, "art-aaaaaaaa", 1100.0);
    assert_eq!(watch.live(KEY, 1000.0 + WATCH_FOR + 1.0), ["art-aaaaaaaa"]);
    assert_eq!(
        watch.live(KEY, 1100.0 + WATCH_FOR + 1.0),
        Vec::<String>::new()
    );
}

/// An artifact of Ann's whose file lives in the world's state dir: its row, as publish leaves it.
fn seed_artifact(f: &Fixture, id: &str, state: &str) -> std::path::PathBuf {
    let dir = f.world.state_dir().join("art").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("index.html");
    std::fs::write(&file, "<title>One</title>").unwrap();
    f.open_db()
        .conn()
        .execute(
            "INSERT INTO artifacts (workspace, id, session, slug, file, title, lavish_key, state, created_ts, \
             updated_ts, ended_ts) VALUES (?1, ?2, 'Ann', 't1', ?3, 'One', 'k1', ?4, ?5, ?5, NULL)",
            rusqlite::params![KEY, id, file.to_str().unwrap(), state, T0],
        )
        .unwrap();
    file
}

#[tokio::test]
async fn names_a_framed_artifact_once_its_file_changes() {
    let f = Fixture::new();
    let file = seed_artifact(&f, "art-aaaaaaaa", "open");
    let unframed = seed_artifact(&f, "art-bbbbbbbb", "open");
    let mut deps = f.deps();
    deps.seams.stream.tick = Some(Duration::from_millis(20));
    deps.artifact_watch.touch(KEY, "art-aaaaaaaa", deps.now());
    let api = app(deps);
    let mut wire = Wire::open(&api).await;
    assert_eq!(wire.changed(Duration::from_millis(300)).await, None);
    std::fs::write(&unframed, "<title>Two, longer</title>").unwrap();
    assert_eq!(
        wire.changed(Duration::from_millis(300)).await,
        None,
        "an artifact no viewer framed is not watched"
    );
    std::fs::write(&file, "<title>Two, longer</title>").unwrap();
    let topics = wire
        .changed(Duration::from_secs(5))
        .await
        .expect("the edit is named");
    assert_eq!(topics, ["artifact:art-aaaaaaaa"]);
}

#[tokio::test]
async fn an_ended_artifact_is_not_watched() {
    let f = Fixture::new();
    let file = seed_artifact(&f, "art-aaaaaaaa", "ended");
    let mut deps = f.deps();
    deps.seams.stream.tick = Some(Duration::from_millis(20));
    deps.artifact_watch.touch(KEY, "art-aaaaaaaa", deps.now());
    let api = app(deps);
    let mut wire = Wire::open(&api).await;
    assert_eq!(wire.changed(Duration::from_millis(300)).await, None);
    std::fs::write(&file, "<title>Two, longer</title>").unwrap();
    assert_eq!(wire.changed(Duration::from_millis(500)).await, None);
}
