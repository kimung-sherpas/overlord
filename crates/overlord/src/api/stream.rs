//! `GET /stream`'s engine. One tick, shared by every open stream, takes each topic's fingerprint
//! ([`super::topics`]) for the host and for each workspace a stream watches, and broadcasts the topics whose fingerprint
//! moved. The tick runs only while a stream is open; a topic's first fingerprint is its baseline, never a change.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse as _, Response};
use futures_util::future::join_all;
use overlord_core::json::stringify;
use serde::Serialize;
use tokio::sync::{broadcast, mpsc};
use tokio::time::{Instant, MissedTickBehavior, interval, interval_at};

use super::events::{Alive, Pipe, data_of};
use super::routes::panel::Processes;
use super::schema::{StreamArtifact, StreamChanged};
use super::topics::{backstop, host_prints, is_artifact_topic, is_session_topic, workspace_prints};
use super::{ApiError, Shared};
use crate::lavish::shows::{Shown, ShowsSubscription};

/// How often the fingerprints are taken while a stream is open.
pub const TICK: Duration = Duration::from_secs(1);
/// Events a stream may leave unsent before it is ended.
const BACKLOG: usize = 64;
/// Ticks the broadcast keeps for a stream that has not taken them yet; one further behind is ended.
const LAG: usize = 16;

/// A read's fingerprint: its JSON answer hashed, or its failure (status and words) hashed, so a read that starts or
/// stops failing moves it too.
pub fn fingerprint<T: Serialize>(read: &Result<T, ApiError>) -> u64 {
    let mut h = DefaultHasher::new();
    match read {
        Ok(value) => match serde_json::to_value(value) {
            Ok(value) => stringify(&value).hash(&mut h),
            Err(e) => format!("unserializable {e}").hash(&mut h),
        },
        Err(e) => format!("{} {e}", e.status()).hash(&mut h),
    }
    h.finish()
}

/// Files' bytes hashed in order; a file that cannot be read hashes as empty.
pub fn files_fingerprint(files: &[PathBuf]) -> u64 {
    let mut h = DefaultHasher::new();
    for file in files {
        std::fs::read(file).unwrap_or_default().hash(&mut h);
    }
    h.finish()
}

/// What one tick found changed: the host's topics, and each watched workspace's.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Changes {
    pub host: Vec<String>,
    pub workspaces: BTreeMap<String, Vec<String>>,
}

impl Changes {
    /// The topics a stream of workspace `project` is sent: the host's, then its workspace's.
    pub fn for_project(&self, project: &str) -> Vec<String> {
        let mut topics = self.host.clone();
        topics.extend(self.workspaces.get(project).into_iter().flatten().cloned());
        topics
    }

    fn is_empty(&self) -> bool {
        self.host.is_empty() && self.workspaces.values().all(Vec::is_empty)
    }
}

/// The last fingerprint of each topic, the host's under `None`.
#[derive(Debug, Default)]
struct Fingerprints(HashMap<(Option<String>, String), u64>);

impl Fingerprints {
    /// Records `print` for `topic`; whether that is a change (a first print is a baseline).
    fn changed(&mut self, project: Option<&str>, topic: &str, print: u64) -> bool {
        self.0
            .insert((project.map(str::to_owned), topic.to_owned()), print)
            .is_some_and(|before| before != print)
    }

    /// Forgets `project`'s session topics (`status:<session>`, `titles:<session>`) that `found`, a tick's prints of
    /// that workspace, lacks: a session that left the roster keeps no print, and one that comes back starts from a new
    /// baseline. A tick that found no session topic could not read the roster: nothing is forgotten.
    fn keep_sessions(&mut self, project: &str, found: &[(String, u64)]) {
        let produced: HashSet<&str> = found
            .iter()
            .map(|(topic, _)| topic.as_str())
            .filter(|topic| is_session_topic(topic))
            .collect();
        if produced.is_empty() {
            return;
        }
        self.0.retain(|(owner, topic), _| {
            owner.as_deref() != Some(project)
                || !is_session_topic(topic)
                || produced.contains(topic.as_str())
        });
    }

    /// Forgets `project`'s artifact topics that `found`, a tick's prints of that workspace, lacks: an artifact no viewer
    /// frames now keeps no print, and one framed again starts from a new baseline, which its fresh frame already shows.
    fn keep_artifacts(&mut self, project: &str, found: &[(String, u64)]) {
        let produced: HashSet<&str> = found
            .iter()
            .map(|(topic, _)| topic.as_str())
            .filter(|topic| is_artifact_topic(topic))
            .collect();
        self.0.retain(|(owner, topic), _| {
            owner.as_deref() != Some(project)
                || !is_artifact_topic(topic)
                || produced.contains(topic.as_str())
        });
    }

    /// Forgets the workspaces no stream watches now: a stream that comes back starts from a new baseline.
    fn keep(&mut self, projects: &[String]) {
        self.0
            .retain(|(project, _), _| project.as_ref().is_none_or(|p| projects.contains(p)));
    }
}

/// The open streams per workspace, and whether the tick runs.
#[derive(Debug, Default)]
struct Watched {
    projects: HashMap<String, usize>,
    ticking: bool,
}

#[derive(Debug)]
struct Inner {
    watched: Mutex<Watched>,
    tx: broadcast::Sender<Arc<Changes>>,
    tick: Duration,
}

/// The streams' shared tick and what it finds; clones share one.
#[derive(Debug, Clone)]
pub struct ChangeHub(Arc<Inner>);

impl ChangeHub {
    pub fn new(tick: Duration) -> ChangeHub {
        let (tx, _) = broadcast::channel(LAG);
        ChangeHub(Arc::new(Inner {
            watched: Mutex::default(),
            tx,
            tick,
        }))
    }

    fn watched(&self) -> MutexGuard<'_, Watched> {
        self.0
            .watched
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the tick runs now.
    pub fn ticking(&self) -> bool {
        self.watched().ticking
    }

    /// A stream of workspace `project`: what each tick finds from now on; the tick starts if it was not running.
    pub fn subscribe(&self, deps: &Shared, project: &str) -> Subscription {
        let rx = self.0.tx.subscribe();
        let mut watched = self.watched();
        *watched.projects.entry(project.to_owned()).or_default() += 1;
        if !watched.ticking {
            watched.ticking = true;
            tokio::spawn(run(self.clone(), Arc::clone(deps)));
        }
        Subscription {
            hub: self.clone(),
            project: project.to_owned(),
            rx,
        }
    }
}

/// One open stream's place in the hub; dropped, its workspace is watched by one stream fewer.
#[derive(Debug)]
pub struct Subscription {
    hub: ChangeHub,
    pub project: String,
    pub rx: broadcast::Receiver<Arc<Changes>>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut watched = self.hub.watched();
        if let Some(count) = watched.projects.get_mut(&self.project) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                watched.projects.remove(&self.project);
            }
        }
    }
}

/// The running tick's claim on `ticking`: released when the tick ends however it ends, a panic or a cancel included, so
/// the next stream starts it again.
struct Ticking(Option<ChangeHub>);

impl Ticking {
    /// The tick ends in order: `ticking` cleared under `watched`, the lock a new stream takes to start it again.
    fn end(mut self, watched: &mut Watched) {
        watched.ticking = false;
        self.0 = None;
    }
}

impl Drop for Ticking {
    fn drop(&mut self) {
        if let Some(hub) = self.0.take() {
            hub.watched().ticking = false;
        }
    }
}

/// The tick: each period, the host's topics and every watched workspace's, the changed ones broadcast. It ends at the
/// first tick that finds no stream open, under the same lock a new stream takes to start it again.
async fn run(hub: ChangeHub, deps: Shared) {
    let ticking = Ticking(Some(hub.clone()));
    let mut prints = Fingerprints::default();
    let processes = Processes::default();
    let mut every = interval(hub.0.tick);
    every.set_missed_tick_behavior(MissedTickBehavior::Delay);
    for tick in 0_u64.. {
        every.tick().await;
        let projects: Vec<String> = {
            let mut watched = hub.watched();
            if watched.projects.is_empty() {
                ticking.end(&mut watched);
                return;
            }
            watched.projects.keys().cloned().collect()
        };
        prints.keep(&projects);
        backstop(&deps, tick).await;
        let mut changes = Changes::default();
        // The host's topics and the workspaces' at once: a slow Mimic read never holds back a session's status.
        // Every workspace at once too: one session's slow status never holds back another workspace.
        let workspaces = join_all(projects.iter().map(|project| {
            let (deps, processes) = (&deps, &processes);
            async move {
                (
                    project,
                    workspace_prints(deps, processes, project, tick).await,
                )
            }
        }));
        let (host, workspaces) = tokio::join!(host_prints(&deps, tick), workspaces);
        for (topic, print) in host {
            if prints.changed(None, &topic, print) {
                changes.host.push(topic);
            }
        }
        for (project, found) in workspaces {
            prints.keep_sessions(project, &found);
            prints.keep_artifacts(project, &found);
            for (topic, print) in found {
                if prints.changed(Some(project), &topic, print) {
                    changes
                        .workspaces
                        .entry(project.clone())
                        .or_default()
                        .push(topic);
                }
            }
        }
        if !changes.is_empty() {
            let _ = hub.0.tx.send(Arc::new(changes));
        }
    }
}

/// A `changed` event: the topics, as `{"topics": [...]}` (`schema::StreamChanged`).
fn changed_event(topics: &[String]) -> Event {
    Event::default()
        .event("changed")
        .data(data_of(&StreamChanged {
            topics: topics.to_vec(),
        }))
}

/// An `artifact` event: what was published, as `{"id", "session"}` (`schema::StreamArtifact`).
fn artifact_event(shown: &Shown) -> Event {
    Event::default()
        .event("artifact")
        .data(data_of(&StreamArtifact {
            id: shown.id.clone(),
            session: shown.session.clone(),
        }))
}

/// The next artifact `shows` hears; never, for a page that does not open them.
async fn next_shown(shows: &mut Option<ShowsSubscription>) -> Option<Arc<Shown>> {
    match shows {
        Some(shows) => shows.next().await,
        None => std::future::pending().await,
    }
}

/// `subscription` as an SSE answer: a `changed` event for each tick that found its workspace's or the host's topics
/// moved, an `artifact` event for each artifact `shows` hears published, and a `ping` event every `heartbeat` (an event,
/// not a comment: the page takes silence for a dropped stream), until the client goes or stops reading, the stream falls
/// behind the tick, or a heartbeat finds `alive` false.
pub fn changes_response(
    mut subscription: Subscription,
    mut shows: Option<ShowsSubscription>,
    heartbeat: Duration,
    mut alive: Option<Alive>,
) -> Response {
    let (tx, rx) = mpsc::channel(BACKLOG);
    tokio::spawn(async move {
        let mut beat = interval_at(Instant::now() + heartbeat, heartbeat);
        beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let event = tokio::select! {
                biased;
                () = tx.closed() => break,
                found = subscription.rx.recv() => match found {
                    Ok(changes) => {
                        let topics = changes.for_project(&subscription.project);
                        if topics.is_empty() {
                            continue;
                        }
                        changed_event(&topics)
                    }
                    // Behind the tick: the stream ends, and the page's reconnect reads everything again.
                    Err(_) => break,
                },
                published = next_shown(&mut shows) => {
                    let Some(published) = published else {
                        shows = None;
                        continue;
                    };
                    artifact_event(&published)
                },
                _ = beat.tick() => {
                    // Logged out or expired since it opened: the stream ends, and a reconnect meets the gate's 401.
                    if alive.as_mut().is_some_and(|alive| !alive()) {
                        break;
                    }
                    Event::default().event("ping").data("{}")
                }
            };
            if tx.try_send(event).is_err() {
                break;
            }
        }
        drop(subscription);
        drop(shows);
    });
    Sse::new(Pipe(rx)).into_response()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use overlord_core::Error;
    use serde_json::Value;

    use super::*;

    #[test]
    fn a_tick_that_unwinds_lets_the_next_stream_start_it_again() {
        let hub = ChangeHub::new(Duration::from_millis(10));
        hub.watched().ticking = true;
        let ticking = Ticking(Some(hub.clone()));
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _ticking = ticking;
            std::panic::resume_unwind(Box::new("a read failed"));
        }));
        assert!(unwound.is_err());
        assert!(!hub.ticking());
    }

    #[test]
    fn a_stream_is_sent_the_hosts_topics_then_its_workspaces_only() {
        let changes = Changes {
            host: vec!["upgrade".into()],
            workspaces: BTreeMap::from([
                ("/a".to_owned(), vec!["snapshot".to_owned()]),
                ("/b".to_owned(), vec!["todos".to_owned()]),
            ]),
        };
        assert_eq!(changes.for_project("/a"), ["upgrade", "snapshot"]);
        assert_eq!(changes.for_project("/c"), ["upgrade"]);
    }

    #[test]
    fn a_topics_first_print_is_its_baseline_and_only_a_new_print_is_a_change() {
        let mut prints = Fingerprints::default();
        assert!(!prints.changed(Some("/a"), "todos", 1));
        assert!(!prints.changed(Some("/a"), "todos", 1));
        assert!(prints.changed(Some("/a"), "todos", 2));
        assert!(
            !prints.changed(None, "todos", 2),
            "the host's topics are apart from a workspace's"
        );
        prints.keep(&[]);
        assert!(
            !prints.changed(Some("/a"), "todos", 3),
            "an unwatched workspace starts from a new baseline"
        );
        assert!(
            prints.changed(None, "todos", 3),
            "the host's prints are kept"
        );
    }

    #[test]
    fn a_session_that_left_the_roster_loses_its_prints_and_comes_back_from_a_baseline() {
        let found = |sessions: &[&str]| -> Vec<(String, u64)> {
            let mut found = vec![("todos".to_owned(), 1)];
            for s in sessions {
                found.push((format!("status:{s}"), 1));
                found.push((format!("titles:{s}"), 1));
            }
            found
        };
        let mut prints = Fingerprints::default();
        for (topic, print) in found(&["Ann", "Bob"]) {
            prints.changed(Some("/a"), &topic, print);
        }
        prints.changed(None, "status:Ann", 1);
        prints.keep_sessions("/a", &found(&["Bob"]));
        let mut left: Vec<_> = prints.0.keys().cloned().collect();
        left.sort();
        let key = |p: Option<&str>, t: &str| (p.map(str::to_owned), t.to_owned());
        assert_eq!(
            left,
            [
                key(None, "status:Ann"),
                key(Some("/a"), "status:Bob"),
                key(Some("/a"), "titles:Bob"),
                key(Some("/a"), "todos"),
            ],
            "Ann's two prints are gone; the other topics and the host's stay"
        );
        assert!(
            !prints.changed(Some("/a"), "status:Ann", 2),
            "a session that comes back starts from a new baseline"
        );
        // A tick that could not read the roster found no session topic: nothing is forgotten.
        prints.keep_sessions("/a", &[("todos".to_owned(), 1)]);
        assert!(prints.changed(Some("/a"), "status:Ann", 3));
    }

    #[test]
    fn a_print_follows_the_answer_and_its_failure() {
        let ok = |v: Value| fingerprint(&Ok(v));
        assert_eq!(
            ok(serde_json::json!({ "a": 1 })),
            ok(serde_json::json!({ "a": 1 }))
        );
        assert_ne!(
            ok(serde_json::json!({ "a": 1 })),
            ok(serde_json::json!({ "a": 2 }))
        );
        let gone = || {
            fingerprint::<Value>(&Err(ApiError::from(Error::NotFound(
                "no child for Ann".into(),
            ))))
        };
        assert_eq!(gone(), gone());
        assert_ne!(gone(), ok(Value::Null));
    }
}
