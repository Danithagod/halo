//! The branch in a terminal's header. Read when a pane comes to a folder, when a command ends in
//! it and when the window gets the keys back. Never on a timer.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use rune::Tx;

use super::State;
use crate::block::repo::{self, Branch};
use crate::block::{Work, paths, trust};
use crate::terminal::Pane;
use crate::theme::TabsShow;

/// Longer than this and the folder's branch is given up.
const LIMIT: Duration = Duration::from_secs(2);
/// The least time between two readings of a folder, in seconds, and how much longer than the
/// last reading it is.
const PAUSE: f64 = 0.5;
const SHARE: f64 = 10.0;

struct Answer {
    folder: String,
    branch: Option<Branch>,
    took: Duration,
}

#[derive(Default)]
struct Seen {
    branch: Option<Branch>,
    stale: bool,
    busy: bool,
    slow: bool,
    /// Not to be read again before this time.
    due: f64,
}

#[derive(Default)]
pub struct Branches {
    work: Option<Work<Answer>>,
    folders: HashMap<String, Seen>,
}

pub fn folder_of(pane: &Pane) -> &str {
    pane.view
        .cwd
        .as_deref()
        .filter(|c| !c.is_empty())
        .unwrap_or(&pane.cwd)
}

/// A folder on another computer would send the user's credentials to whoever printed its name.
pub(super) fn is_local(folder: &str) -> bool {
    !folder.is_empty() && !paths::is_remote(folder)
}

fn read(folder: String) -> Answer {
    let start = Instant::now();
    let root = trust::root(Path::new(&folder));
    let branch = root.and_then(|root| repo::branch(&root, LIMIT));
    Answer {
        folder,
        branch,
        took: start.elapsed(),
    }
}

impl State {
    /// The branch to show for a pane.
    pub fn branch_of(&self, pane: &Pane) -> Option<&Branch> {
        if pane.block.is_some() || !self.config.git_branch {
            return None;
        }
        self.branches.folders.get(folder_of(pane))?.branch.as_ref()
    }

    /// Something may have changed in `folder`, or anywhere.
    pub(super) fn branch_changed(&mut self, folder: Option<&str>) {
        for (name, seen) in &mut self.branches.folders {
            seen.stale |= folder.is_none_or(|f| f == name);
        }
    }

    pub(super) fn poll_branches(&mut self, tx: &mut Tx) -> bool {
        if !self.config.git_branch {
            return false;
        }
        let mut changed = false;
        while let Some(a) = self.branches.work.as_ref().and_then(Work::next) {
            let Some(seen) = self.branches.folders.get_mut(&a.folder) else {
                continue;
            };
            let took = a.took.as_secs_f64();
            seen.busy = false;
            seen.slow = a.took >= LIMIT;
            seen.due = self.now + PAUSE.max(took * SHARE);
            changed |= seen.branch != a.branch;
            seen.branch = a.branch;
        }
        let shown = self
            .shown_panes()
            .filter(|p| p.shared.is_live() && p.block.is_none());
        // Vertical tabs name the branches of the other workspaces too.
        let tabs = self.chrome.side_tabs() && self.chrome.tabs_show == TabsShow::Details;
        let others = self.workspaces.iter().filter(|_| tabs);
        let others = others.filter_map(|w| w.panes.get(&w.active?));
        let shown = shown.chain(others.filter(|p| p.shared.is_live() && p.block.is_none()));
        let folders = shown.map(folder_of).filter(|f| is_local(f));
        // Nearly always nothing is to be done, so nothing is copied.
        let known = &self.branches.folders;
        let wanted = |f: &&str| known.get(*f).is_none_or(|s| s.stale && !s.busy && !s.slow);
        let mut wanted: Vec<String> = folders.filter(wanted).map(String::from).collect();
        wanted.sort_unstable();
        wanted.dedup();
        for folder in wanted {
            if !self.branches.folders.contains_key(&folder) {
                let used: Vec<String> = self.every_pane().map(|p| folder_of(p).into()).collect();
                self.branches
                    .folders
                    .retain(|f, s| s.busy || used.contains(f));
            }
            let seen = self.branches.folders.entry(folder.clone()).or_default();
            if seen.due > self.now {
                tx.wake_after(Duration::from_secs_f64((seen.due - self.now).max(0.01)));
                continue;
            }
            (seen.stale, seen.busy) = (false, true);
            let waker = &self.waker;
            let work = self
                .branches
                .work
                .get_or_insert_with(|| Work::new(waker.clone()));
            work.run(move |send| send(read(folder)));
        }
        if changed {
            tx.instant();
        }
        changed
    }

    /// Show a branch in the panes, for scenes.
    pub(super) fn demo_branch(&mut self) {
        let branch = Branch {
            name: "main".into(),
            changed: true,
            ahead: 2,
            ..Branch::default()
        };
        let folders: Vec<String> = self.every_pane().map(|p| folder_of(p).into()).collect();
        for folder in folders {
            let branch = Some(branch.clone());
            self.branches.folders.insert(
                folder,
                Seen {
                    branch,
                    ..Seen::default()
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::project::git;
    use crate::block::repo::tests::committed;

    #[test]
    fn the_branch_is_read_again_only_when_something_may_have_changed() {
        let p = committed("branch");
        let mut s = State::demo_quad();
        let pane = s.active_pane().unwrap().id;
        s.pane_mut(pane).unwrap().view.cwd = Some(p.0.join("src").to_string_lossy().into());
        s.pane_mut(pane).unwrap().shared = crate::terminal::pty::PaneShared::mock_live(24, 80);
        let tx = &mut Tx::default();
        let name = |s: &State| {
            s.branch_of(s.pane(pane).unwrap())
                .map(|b| (b.name.clone(), b.changed))
        };
        s.now = 1.0;
        s.poll_branches(tx);
        assert!(s.poll_branches(tx));
        assert_eq!(name(&s), Some(("trunk".into(), false)));

        std::fs::write(p.0.join("README.md"), "x").unwrap();
        s.now = 100.0;
        assert!(!s.poll_branches(tx) && !s.poll_branches(tx));
        s.branch_changed(None);
        s.poll_branches(tx);
        assert!(s.poll_branches(tx));
        assert_eq!(name(&s), Some(("trunk".into(), true)));
        // Not twice in a row.
        s.branch_changed(None);
        s.poll_branches(tx);
        assert!(s.branches.folders.values().all(|f| f.stale));

        // A repository that brings programs of its own is only asked for its branch.
        let set = ["config", "filter.x.clean", "touch ran; cat"];
        assert!(git(&p.0).args(set).status().unwrap().success());
        std::fs::write(p.0.join(".gitattributes"), "* filter=x\n").unwrap();
        s.branches.folders.clear();
        s.poll_branches(tx);
        s.poll_branches(tx);
        assert_eq!(name(&s), Some(("trunk".into(), false)));
        assert!(!p.0.join("ran").exists());
        s.config.git_branch = false;
        assert_eq!(name(&s), None);
    }

    #[test]
    fn network_folders_are_left_alone() {
        assert!(is_local("C:\\x") && is_local("/home/x") && is_local("/"));
        assert!(!is_local("\\\\host\\share") && !is_local("//host/share") && !is_local(""));
    }
}
