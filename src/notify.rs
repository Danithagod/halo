//! Desktop notifications, sent from a thread of their own so that a slow notification service
//! never holds up a frame.

use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use rune::Waker;
use rune_notify::{Identity, Notification};

use crate::tiling::PaneId;

/// Who Halo is to Windows: its shortcut, its notifications and its entry in the list of apps.
pub const ID: &str = "Halo.Terminal";
pub const NAME: &str = "Halo";

/// Panes whose notification was clicked, until the app reads them.
static CLICKED: Mutex<Vec<PaneId>> = Mutex::new(Vec::new());

enum Job {
    Post {
        pane: PaneId,
        title: String,
        body: String,
    },
    Remove(PaneId),
    /// Say when everything before this is done.
    Finish(Sender<()>),
}

/// Take Halo's identity, which Windows wants before it shows a notification. Call it before a
/// window opens. It writes the name under `HKCU\Software\Classes\AppUserModelId`.
pub fn register() {
    // Without it there are no desktop notifications, and everything else works.
    let _ = rune_notify::register(&Identity::new(ID, NAME));
}

fn jobs(waker: &Waker) -> &'static Sender<Job> {
    static JOBS: OnceLock<Sender<Job>> = OnceLock::new();
    JOBS.get_or_init(|| {
        let waker = waker.clone();
        rune_notify::on_click(move |click| {
            if let Some(pane) = click.get("pane").and_then(|p| p.parse().ok()) {
                CLICKED
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(pane);
                waker();
            }
        });
        let (send, receive) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("notify".into())
            .spawn(move || {
                for job in receive {
                    match job {
                        Job::Post { pane, title, body } => {
                            let id = format!("pane-{pane}");
                            let n = Notification::new(id, title).body(body);
                            rune_notify::post(&n.info("pane", pane.to_string()));
                        }
                        Job::Remove(pane) => rune_notify::remove(&[&format!("pane-{pane}")]),
                        Job::Finish(done) => drop(done),
                    }
                }
            });
        send
    })
}

/// Notify about `pane`. It replaces the pane's last notification.
pub fn post(waker: &Waker, pane: PaneId, title: String, body: String) {
    let _ = jobs(waker).send(Job::Post { pane, title, body });
}

pub fn remove(waker: &Waker, pane: PaneId) {
    let _ = jobs(waker).send(Job::Remove(pane));
}

/// Halo is closing: take its notifications away, as nothing would answer a click on them.
pub fn finish(waker: &Waker, panes: impl Iterator<Item = PaneId>) {
    let (done, wait) = mpsc::channel();
    panes.for_each(|pane| remove(waker, pane));
    let _ = jobs(waker).send(Job::Finish(done));
    let _ = wait.recv_timeout(Duration::from_millis(500));
}

/// The pane whose notification was clicked last.
pub fn clicked() -> Option<PaneId> {
    std::mem::take(&mut *CLICKED.lock().unwrap_or_else(PoisonError::into_inner)).pop()
}
