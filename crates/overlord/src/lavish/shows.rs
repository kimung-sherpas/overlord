//! The pages that open an artifact the moment it is published: each open change stream of a workspace's Overlord shell
//! holds a [`ShowsSubscription`] (`GET /stream`, unless it says `opens_artifacts=false`), and publishing tells them
//! through [`Shows::show`], which says whether any page of that workspace heard it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::broadcast;

/// Publishes a page may still have to take before it is told it fell behind (a missed one is in the Brief anyway).
const LAG: usize = 16;

/// An artifact published by `session` of `workspace`, for its pages to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub workspace: String,
    pub session: String,
    pub id: String,
}

/// The broadcast of publishes, and how many pages of each workspace listen.
#[derive(Debug)]
pub struct Shows {
    tx: broadcast::Sender<Arc<Shown>>,
    pages: Mutex<HashMap<String, usize>>,
}

impl Default for Shows {
    fn default() -> Shows {
        let (tx, _) = broadcast::channel(LAG);
        Shows {
            tx,
            pages: Mutex::default(),
        }
    }
}

impl Shows {
    fn pages(&self) -> MutexGuard<'_, HashMap<String, usize>> {
        self.pages.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A page of `workspace` that opens what is published from now on.
    pub fn subscribe(self: &Arc<Self>, workspace: &str) -> ShowsSubscription {
        let rx = self.tx.subscribe();
        *self.pages().entry(workspace.to_owned()).or_default() += 1;
        ShowsSubscription {
            shows: Arc::clone(self),
            workspace: workspace.to_owned(),
            rx,
        }
    }

    /// Tells the pages of `shown.workspace` to open it: whether one was listening.
    pub fn show(&self, shown: Shown) -> bool {
        let listening = self.pages().get(&shown.workspace).is_some_and(|n| *n > 0);
        if listening {
            let _ = self.tx.send(Arc::new(shown));
        }
        listening
    }
}

/// One page's place among the listeners; dropped, its workspace has one page fewer.
#[derive(Debug)]
pub struct ShowsSubscription {
    shows: Arc<Shows>,
    pub workspace: String,
    pub rx: broadcast::Receiver<Arc<Shown>>,
}

impl ShowsSubscription {
    /// The next artifact published in this page's workspace; `None` once the broadcast is gone. A page that fell behind
    /// skips what it missed.
    pub async fn next(&mut self) -> Option<Arc<Shown>> {
        loop {
            match self.rx.recv().await {
                Ok(shown) if shown.workspace == self.workspace => return Some(shown),
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}

impl Drop for ShowsSubscription {
    fn drop(&mut self) {
        let mut pages = self.shows.pages();
        if let Some(count) = pages.get_mut(&self.workspace) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                pages.remove(&self.workspace);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn shown(workspace: &str, id: &str) -> Shown {
        Shown {
            workspace: workspace.to_owned(),
            session: "Ann".to_owned(),
            id: id.to_owned(),
        }
    }

    #[tokio::test]
    async fn a_publish_reaches_the_pages_of_its_workspace_only() {
        let shows = Arc::new(Shows::default());
        let mut a = shows.subscribe("/a");
        let _b = shows.subscribe("/b");
        assert!(shows.show(shown("/b", "art-other")));
        assert!(shows.show(shown("/a", "art-mine")));
        assert_eq!(a.next().await.unwrap().id, "art-mine");
    }

    #[test]
    fn a_publish_with_no_page_of_its_workspace_open_says_nobody_heard() {
        let shows = Arc::new(Shows::default());
        assert!(!shows.show(shown("/a", "art-1")));
        let page = shows.subscribe("/a");
        assert!(
            !shows.show(shown("/b", "art-2")),
            "another workspace's page"
        );
        drop(page);
        assert!(!shows.show(shown("/a", "art-3")), "the page closed");
    }
}
