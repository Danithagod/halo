//! What outlives the window: the session, saved while Halo runs, the shells in the background
//! host, and the output of terminals when the user wants it kept.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use rune::Tx;

use super::{Confirm, PaneKind, QUAKE_ID, State, blocks};
use crate::block::Work;
use crate::host::{self, Kept, Seat};
use crate::palette::Action;
use crate::pipe::Address;
use crate::session::{self, SessionPane};
use crate::terminal::Pane;
use crate::terminal::pty::PaneShared;
use crate::tiling::PaneId;

/// Seconds between two looks at whether the session has changed.
const EVERY: f64 = 3.0;
/// Seconds between two saves of what terminals show.
const OUTPUT_EVERY: f64 = 30.0;
/// The most text saved for one terminal.
const OUTPUT_MAX: usize = 512 << 10;
/// How long a host may take to say what it has. The window waits for it.
const ANSWER: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Keep {
    /// Something happened that the saved session may not have.
    pub touched: bool,
    /// The address file of the background host. `None` when nothing is kept running.
    host: Option<PathBuf>,
    /// What the host had when this window started.
    kept: Vec<Kept>,
    /// The host is from another version. What it runs, until the question about it was asked.
    old: Option<Option<String>>,
    stopping_old: Option<Work<bool>>,
    /// Shells that no saved pane showed.
    adopted: usize,
    /// The number that a pane had in the saved session.
    numbers: BTreeMap<PaneId, PaneId>,
    /// The session as it was last written.
    saved: String,
    due: f64,
    output_due: f64,
    /// How much each terminal had printed when that was last saved.
    printed: BTreeMap<PaneId, u64>,
    /// `save_output` when it was last looked at.
    lines: Option<usize>,
    work: Option<Work<Result<(), String>>>,
    busy: bool,
    /// The last save didn't work, which the user has been told.
    failed: bool,
}

impl State {
    /// See what runs in the background for the windows that use the session at `path`.
    pub(super) fn find_host(&mut self, path: Option<&Path>) {
        let Some(file) = path.map(host::address_file) else {
            return;
        };
        // With administrator rights, no terminal may be in the hands of a program without them, and
        // nothing may stay behind that has those rights.
        if guard::is_elevated() {
            return;
        }
        self.keep.host = Some(file.clone());
        let (send, answer) = mpsc::channel();
        let asked = std::thread::Builder::new()
            .name("halo-ask".into())
            .spawn(move || send.send(host::list(&file)));
        let listing = match asked.map(|_| answer.recv_timeout(ANSWER)) {
            Ok(Ok(Ok(listing))) => listing,
            Ok(Ok(Err(host::Problem::Gone))) => return,
            // It hangs or can't be understood, so nothing should depend on it.
            _ => {
                self.keep.host = None;
                return;
            }
        };
        if listing.other_version {
            let running = listing.kept.iter().map(|k| match &k.command {
                Some(command) => command.clone(),
                None => format!("a shell in {}", k.cwd),
            });
            self.keep.old = Some(Some(running.collect::<Vec<_>>().join("\n")));
            return;
        }
        // Running shells know the number of their pane, so those stay as they are.
        let highest = listing.kept.iter().map(|k| k.pane.0).max().unwrap_or(0);
        self.next_id = self.next_id.max(highest.saturating_add(1));
        self.keep.kept = listing.kept;
    }

    /// The host's name for the shell of a saved pane, if that still runs.
    pub(super) fn kept_host(&self, saved: &SessionPane) -> Option<String> {
        let id = saved.host.as_ref()?;
        self.keep
            .kept
            .iter()
            .any(|k| k.id == *id)
            .then(|| id.clone())
    }

    /// A pane as it was saved. It has no shell before `setup`.
    pub(super) fn restored(&mut self, saved: &SessionPane) -> Pane {
        let attach = self.kept_host(saved);
        let kept = self
            .keep
            .kept
            .iter()
            .find(|k| Some(&k.id) == attach.as_ref())
            .map(|k| k.pane);
        let id = match kept {
            Some(id) if id != QUAKE_ID && self.pane(id).is_none() => id,
            _ => self.alloc(),
        };
        let mut pane = self.new_pane_as(id, 32, 110, PaneKind::Live(None));
        self.keep.numbers.insert(id, saved.id);
        pane.attach = attach;
        if !saved.cwd.trim().is_empty() {
            pane.cwd.clone_from(&saved.cwd);
        }
        pane.name.clone_from(&saved.name);
        if let Some((kind, saved)) = &saved.block
            && let Some(held) = blocks::waiting(kind, saved)
        {
            pane.block = Some(held);
            pane.shell.clone_from(kind);
        }
        pane
    }

    /// Park the shells that no pane of the saved session shows, so that none is lost.
    pub(super) fn adopt_kept(&mut self) {
        let shown: Vec<String> = self.every_pane().filter_map(|p| p.attach.clone()).collect();
        let lost: Vec<Kept> = (self.keep.kept.iter())
            .filter(|k| !k.taken && !shown.contains(&k.id))
            .cloned()
            .collect();
        self.keep.adopted = lost.len();
        for kept in lost {
            let id = match kept.pane {
                id if id != QUAKE_ID && self.pane(id).is_none() => id,
                _ => self.alloc(),
            };
            let mut pane = self.new_pane_as(id, 32, 110, PaneKind::Live(None));
            pane.cwd = kept.cwd;
            pane.attach = Some(kept.id);
            self.parked.push(pane);
        }
    }

    /// How the running shells reach the command line of a window.
    pub(super) fn old_address(&self) -> Option<Address> {
        let free = self.keep.kept.iter().filter(|k| !k.taken);
        free.filter_map(|k| k.control.clone()).next()
    }

    /// Where the background host keeps the shell of the pane `id`. `None` when it runs in here.
    pub(super) fn seat(&self, id: PaneId, attach: Option<String>) -> Option<Seat> {
        let file = self.keep.host.clone()?;
        let wanted = self.config.keep_running && self.config.persist_sessions;
        if self.keep.old.is_some() || !(wanted || attach.is_some()) {
            return None;
        }
        let control = self.control.as_ref().map(|c| c.address.clone());
        Some(Seat {
            file,
            attach,
            pane: id,
            control,
        })
    }

    /// The host's name for the shell of `pane`, if that goes on without this window.
    fn kept_id(&self, pane: &Pane) -> Option<String> {
        let wanted = self.config.keep_running && self.config.persist_sessions && !self.stopping;
        if !wanted || !pane.shared.is_hosted() || pane.shared.exit_code().is_some() {
            return None;
        }
        pane.shared.host_id().or_else(|| pane.attach.clone())
    }

    /// Whether what runs in `pane` goes on without this window.
    pub(super) fn keeps(&self, pane: &Pane) -> bool {
        self.kept_id(pane).is_some()
    }

    pub(super) fn session_pane(&self, pane: &Pane) -> SessionPane {
        SessionPane {
            id: pane.id,
            cwd: pane.current_dir(),
            name: pane.name.clone(),
            block: (pane.block.as_ref()).map(|h| (h.block.kind().to_string(), h.block.saved())),
            host: self.kept_id(pane),
        }
    }

    // ── Another version's host ──────────────────────────────────────────────

    pub(super) fn stop_old_host(&mut self) {
        if let Some(file) = self.keep.host.clone() {
            let work = Work::new(self.waker.clone());
            work.run(move |send| send(host::stop(&file)));
            self.keep.stopping_old = Some(work);
        }
    }

    fn poll_old_host(&mut self, tx: &mut Tx) {
        if self.confirm.is_none()
            && let Some(text) = self.keep.old.as_mut().and_then(Option::take)
        {
            // With nothing left in it, there is nothing to ask about.
            if text.is_empty() {
                self.stop_old_host();
            } else {
                self.ask(Confirm::OldHost { text }, tx);
            }
        }
        if let Some(stopped) = self.keep.stopping_old.as_ref().and_then(Work::next) {
            self.keep.stopping_old = None;
            if stopped {
                self.keep.old = None;
                self.set_toast("stopped: new panes keep running in the background");
            } else {
                self.set_toast("the other version didn't answer");
            }
            tx.instant();
        }
    }

    // ── Saving ──────────────────────────────────────────────────────────────

    /// Save the session a little after it changed. `heard` says that a terminal printed something.
    pub(super) fn poll_keep(&mut self, heard: bool, tx: &mut Tx) {
        self.poll_old_host(tx);
        if self.keep.adopted > 0 {
            let n = std::mem::take(&mut self.keep.adopted);
            let s = if n == 1 { "" } else { "s" };
            let text = format!("{n} running shell{s} parked");
            self.set_toast_with(text, Action::FindPane, "find them");
            tx.instant();
        }
        if let Some(saved) = self.keep.work.as_ref().and_then(Work::next) {
            self.keep.busy = false;
            self.tell_saved(saved);
        }
        let lines = Some(self.output_lines());
        self.keep.touched |= heard || lines != self.keep.lines;
        // One save at a time. The end of this one wakes the window.
        if self.state_path.is_none() || !self.keep.touched || self.keep.busy {
            return;
        }
        let wait = self.keep.due - self.now;
        if wait > 0.0 {
            tx.wake_after(Duration::from_secs_f64(wait));
            return;
        }
        self.keep.touched = false;
        self.keep.due = self.now + EVERY;
        if let Some(job) = self.changes(false) {
            let work = Work::new(self.waker.clone());
            work.run(move |done| {
                done(job.write());
            });
            self.keep.work = Some(work);
            self.keep.busy = true;
        }
        if self.keep.touched {
            tx.wake_after(Duration::from_secs_f64(EVERY));
        }
    }

    /// Say it once when the session can't be saved. It is tried again with the next change.
    fn tell_saved(&mut self, saved: Result<(), String>) {
        let failed = saved.is_err();
        if let Err(problem) = saved {
            self.keep.saved.clear();
            if !self.keep.failed {
                self.set_toast(format!("can't save the session: {problem}"));
            }
        }
        self.keep.failed = failed;
    }

    /// Lines of each terminal's output to save.
    fn output_lines(&self) -> usize {
        if self.config.persist_sessions {
            self.config.save_output
        } else {
            0
        }
    }

    /// What has changed since the last save. With `all`, also output that isn't due yet.
    fn changes(&mut self, all: bool) -> Option<Job> {
        let path = self.state_path.clone()?;
        let mut job = Job {
            folder: output_folder(&path),
            path,
            session: None,
            lines: self.output_lines(),
            print: Vec::new(),
            panes: None,
        };
        if self.config.persist_sessions
            && let Some(text) = self.to_session().map(|s| s.to_text())
            && text != self.keep.saved
        {
            self.keep.saved.clone_from(&text);
            job.session = Some(text);
        }
        let switched = self.keep.lines != Some(job.lines);
        self.keep.lines = Some(job.lines);
        let changed: Vec<_> = (self.every_pane())
            .filter(|p| job.lines > 0 && p.block.is_none() && p.id != QUAKE_ID)
            .filter(|p| switched || self.keep.printed.get(&p.id) != Some(&p.shared.output_count()))
            .map(|p| (p.id, Arc::clone(&p.shared)))
            .collect();
        if switched || all || self.now >= self.keep.output_due {
            if switched || !changed.is_empty() {
                self.keep.output_due = self.now + OUTPUT_EVERY;
                job.panes = Some(self.every_pane().map(|p| p.id).collect());
            }
            for (id, shared) in &changed {
                self.keep.printed.insert(*id, shared.output_count());
            }
            job.print = changed;
        } else if !changed.is_empty() {
            self.keep.touched = true;
        }
        (job.session.is_some() || job.panes.is_some()).then_some(job)
    }

    /// What the pane showed when it was last saved.
    pub(super) fn saved_output(&self, id: PaneId) -> Option<String> {
        let (path, number) = (self.state_path.as_ref()?, self.keep.numbers.get(&id)?);
        if self.output_lines() == 0 {
            return None;
        }
        let text = std::fs::read_to_string(output_file(&output_folder(path), *number)).ok()?;
        (!text.trim().is_empty() && text.len() <= OUTPUT_MAX).then_some(text)
    }

    /// The window is going away: save, let go of the shells that go on, and end the others.
    pub(super) fn keep_or_stop(&mut self) {
        if self.keep.busy
            && let Some(work) = &self.keep.work
        {
            // An older save must not land on top of this one.
            work.wait(ANSWER);
        }
        self.save_session();
        if let Some(job) = self.changes(true) {
            // There is no window left to say it in.
            let _ = job.write();
        }
        for pane in self.every_pane().filter(|p| p.shared.is_hosted()) {
            if self.keeps(pane) {
                pane.shared.line().let_go();
            } else {
                pane.shared.shutdown();
            }
        }
        // A closed pane doesn't come back in the next window.
        self.end_closed();
    }
}

fn output_folder(session: &Path) -> PathBuf {
    let name = session.file_name().unwrap_or_default().to_string_lossy();
    session.with_file_name(format!("{name}.output"))
}

fn output_file(folder: &Path, pane: PaneId) -> PathBuf {
    folder.join(format!("{pane}.txt"))
}

/// Files to write.
struct Job {
    path: PathBuf,
    session: Option<String>,
    folder: PathBuf,
    /// How many lines to save of each terminal. With none, what was saved is deleted.
    lines: usize,
    print: Vec<(PaneId, Arc<PaneShared>)>,
    /// Every pane there is. The output of others is deleted.
    panes: Option<Vec<PaneId>>,
}

impl Job {
    /// What a terminal printed is only nice to have. That the session is saved matters.
    fn write(self) -> Result<(), String> {
        let saved = match &self.session {
            Some(text) => session::write(&self.path, text),
            None => Ok(()),
        };
        for (id, shared) in &self.print {
            let text = shared.with_parser(|p| p.screen().replay_lines(self.lines));
            let _ = session::write(&output_file(&self.folder, *id), last_part(text.trim_end()));
        }
        let Some(panes) = self.panes else {
            return saved;
        };
        for entry in std::fs::read_dir(&self.folder)
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = entry.path();
            // Only what Halo wrote.
            let stem = path.file_stem().and_then(|s| s.to_str());
            let ours = path.extension().is_some_and(|e| e == "txt");
            let Some(id) = stem.filter(|_| ours).and_then(|s| s.parse().ok()) else {
                continue;
            };
            if self.lines == 0 || !panes.contains(&id) {
                let _ = std::fs::remove_file(path);
            }
        }
        if self.lines == 0 {
            // Fails when something else is in it.
            let _ = std::fs::remove_dir(&self.folder);
        }
        saved
    }
}

/// The end of `text`, from the start of a line.
fn last_part(text: &str) -> &str {
    let Some(from) = text.len().checked_sub(OUTPUT_MAX) else {
        return text;
    };
    let line = text.as_bytes()[from..].iter().position(|b| *b == b'\n');
    line.map_or("", |at| &text[from + at + 1..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_that_cannot_be_saved_is_told_once() {
        let mut s = State::demo_quad();
        let toast = |s: &mut State| s.toast.take().map(|t| t.text).unwrap_or_default();
        s.keep.saved = "old".into();
        s.toast = None;
        s.tell_saved(Err("the disk is full".into()));
        assert!(toast(&mut s).contains("the disk is full"));
        // So that the next change is written whatever it is.
        assert!(s.keep.saved.is_empty());
        s.tell_saved(Err("the disk is full".into()));
        assert_eq!(toast(&mut s), "");
        s.tell_saved(Ok(()));
        assert_eq!(toast(&mut s), "");
        s.tell_saved(Err("the disk is full".into()));
        assert_ne!(toast(&mut s), "");
    }
    use crate::app::confirm::Closing;

    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn folder(name: &str) -> Folder {
        let folder = std::env::temp_dir().join(format!("halo-keep-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Folder(folder)
    }

    fn poll(s: &mut State, now: f64) {
        s.now = now;
        s.poll_keep(false, &mut Tx::default());
    }

    #[test]
    fn the_session_is_saved_while_halo_runs() {
        let folder = folder("saves");
        let path = folder.0.join("session");
        let mut s = State::demo_quad();
        s.state_path = Some(path.clone());
        s.commit_layout(&mut Tx::default());
        poll(&mut s, 10.0);
        let count = || session::load_from(&path).unwrap().workspaces[0].panes.len();
        let before = count();
        s.split_active(crate::tiling::SplitDir::Right);
        s.commit_layout(&mut Tx::default());
        poll(&mut s, 11.0);
        assert_eq!(count(), before, "not with every change");
        poll(&mut s, 13.5);
        assert_eq!(count(), before + 1);
        // Nothing new, so nothing is written.
        std::fs::remove_file(&path).unwrap();
        s.commit_layout(&mut Tx::default());
        poll(&mut s, 20.0);
        poll(&mut s, 24.0);
        assert!(!path.exists());
    }

    #[test]
    fn output_is_saved_and_forgotten_as_the_setting_says() {
        let folder = folder("output");
        let path = folder.0.join("session");
        let output = output_folder(&path);
        let mut s = State::demo_quad();
        s.state_path = Some(path.clone());
        let id = s.active_pane().unwrap().id;
        s.pane(id)
            .unwrap()
            .shared
            .feed(b"\r\n\x1b[32mkeep me\x1b[m\r\n");
        poll(&mut s, 10.0);
        assert!(!output.exists(), "off by default");

        s.config.save_output = 100;
        poll(&mut s, 20.0);
        let read = || std::fs::read_to_string(output_file(&output, id)).unwrap();
        assert!(read().contains("keep me"));
        s.pane(id).unwrap().shared.feed(b"and me\r\n");
        s.keep.touched = true;
        poll(&mut s, 30.0);
        assert!(!read().contains("and me"), "not so often");
        poll(&mut s, 60.0);
        assert!(read().contains("and me"));

        // The next window has it, whatever number the pane gets there.
        s.save_session();
        let mut next = State::demo_quad();
        next.config.save_output = 100;
        next.state_path = Some(path.clone());
        assert!(next.restore_session(&session::load_from(&path).unwrap()));
        let here = |s: &State, n: PaneId| s.keep.numbers.get(&n) == Some(&id);
        let new = next.every_pane().map(|p| p.id).find(|n| here(&next, *n));
        assert!(next.saved_output(new.unwrap()).unwrap().contains("and me"));

        // Files of someone else stay.
        std::fs::write(output.join("notes.txt"), "mine").unwrap();
        s.config.save_output = 0;
        poll(&mut s, 70.0);
        assert!(!output_file(&output, id).exists() && output.join("notes.txt").exists());
    }

    #[test]
    fn long_output_is_cut_at_a_line() {
        let text = format!("{}\nlast", "é".repeat(OUTPUT_MAX));
        assert_eq!(last_part(&text), "last");
        assert_eq!(last_part("a\nb"), "a\nb");
    }

    fn address() -> Option<Address> {
        let address = Address::read("a-pipe", &"1".repeat(64));
        assert!(address.is_some());
        address
    }

    fn kept(id: &str, pane: PaneId) -> Kept {
        Kept {
            id: id.into(),
            process: None,
            pane,
            cwd: "/work".into(),
            command: None,
            taken: false,
            control: address(),
        }
    }

    #[test]
    fn running_shells_find_their_panes_and_none_is_lost() {
        let mut saved = State::demo_quad().to_session().unwrap();
        let panes = &mut saved.workspaces[0].panes;
        panes[0].host = Some("aa".into());
        panes[1].host = Some("gone".into());
        let mut s = State::demo_quad();
        s.next_id = 50;
        s.keep.kept = vec![kept("aa", PaneId(41)), kept("bb", PaneId(42))];
        assert!(s.restore_session(&saved));
        s.adopt_kept();
        assert_eq!(s.pane(PaneId(41)).unwrap().attach.as_deref(), Some("aa"));
        let attached = s.every_pane().filter(|p| p.attach.is_some()).count();
        assert_eq!(attached, 2, "a shell that has ended isn't looked for");
        assert_eq!((s.parked.len(), s.parked[0].id), (1, PaneId(42)));
        assert_eq!(s.parked[0].cwd, "/work");
        assert_eq!(s.old_address(), address());
        assert!(s.alloc() >= PaneId(50));
    }

    #[test]
    fn only_the_host_keeps_shells() {
        let mut s = State::demo_quad();
        assert!(s.seat(PaneId(1), None).is_none(), "there is no host to use");
        s.keep.host = Some("x.host".into());
        assert!(s.seat(PaneId(1), None).is_some());
        s.config.keep_running = false;
        assert!(s.seat(PaneId(1), None).is_none());
        assert!(
            s.seat(PaneId(1), Some("aa".into())).is_some(),
            "it runs already"
        );
        s.config.keep_running = true;
        s.keep.old = Some(None);
        assert!(s.seat(PaneId(1), None).is_none());
        // A shell in this window ends with it, so closing asks.
        s.active_pane().unwrap().shared.feed(b"\x1b]133;C;make\x07");
        assert_eq!(s.running_in(Closing::App).as_deref(), Some("make"));
    }
}
