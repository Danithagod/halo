//! `halo.toml` on disk: read again when it changes, and changed a line at a time.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rune::Waker;
use rune_fs_watch::{RecursiveMode, Watcher};

use super::edit::{self, Edit};
use crate::block::Work;

/// Editors may write a file in several steps. Wait for the last.
const SETTLE: Duration = Duration::from_millis(60);
/// How long quitting waits for changes to be written.
const PATIENCE: Duration = Duration::from_secs(2);

enum Event {
    Read(Result<String, String>),
    Watching(Watcher),
}

pub struct Store {
    pub path: PathBuf,
    work: Work<Event>,
    busy: bool,
    edits: Vec<Edit>,
    changed: Arc<AtomicBool>,
    watcher: Option<Watcher>,
    /// The text that was given out last.
    known: Option<String>,
}

fn read(path: &Path) -> Result<String, String> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|_| "isn't UTF-8 text".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("can't be read: {e}")),
    }
}

/// `known` says that there was something in the file.
fn change(path: &Path, edits: &[Edit], known: bool) -> Result<String, String> {
    let mut old = read(path)?;
    // An editor that saves can empty or replace it first: don't take that for the whole of it.
    for _ in 0..4 {
        if !known || !old.is_empty() {
            break;
        }
        std::thread::sleep(SETTLE);
        old = read(path)?;
    }
    let new = edits
        .iter()
        .fold(old.clone(), |text, edit| edit::apply(&text, edit));
    if new != old {
        let put = || {
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            // Written over in place: the file keeps its rights, and a link stays one.
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            file.write_all(new.as_bytes())?;
            file.set_len(new.len() as u64)
        };
        put().map_err(|e: std::io::Error| format!("can't be saved: {e}"))?;
    }
    Ok(new)
}

impl Store {
    pub fn open(path: PathBuf, waker: Option<Waker>) -> Self {
        let path = std::path::absolute(&path).unwrap_or(path);
        let mut store = Self {
            work: Work::new(waker),
            busy: false,
            edits: Vec::new(),
            changed: Arc::default(),
            watcher: None,
            known: read(&path).ok(),
            path,
        };
        store.watch();
        store
    }

    fn watch(&mut self) {
        let Some(waker) = self.work.waker() else {
            return;
        };
        let (path, changed) = (self.path.clone(), self.changed.clone());
        self.work.run(move |send| {
            // Without the folder there is nothing to watch. Saving a change makes it.
            let Some(folder) = path.parent().filter(|f| f.is_dir()).map(Path::to_path_buf) else {
                return;
            };
            let watcher = Watcher::new(move |event| {
                let Ok(event) = event else { return };
                let ours = event.need_rescan()
                    || event
                        .paths
                        .iter()
                        .any(|p| p.file_name() == path.file_name());
                if ours && !changed.swap(true, Ordering::AcqRel) {
                    waker();
                }
            });
            if let Ok(mut watcher) = watcher
                && watcher.watch(&folder, RecursiveMode::NonRecursive).is_ok()
            {
                send(Event::Watching(watcher));
            }
        });
    }

    pub fn edit(&mut self, edit: Edit) {
        self.edits.retain(|e| !e.same_key(&edit));
        self.edits.push(edit);
        self.start();
    }

    fn start(&mut self) {
        if self.busy {
            return;
        }
        self.busy = true;
        let edits = std::mem::take(&mut self.edits);
        let (path, changed) = (self.path.clone(), self.changed.clone());
        let wait = self.work.waker().is_some();
        let known = self.known.as_ref().is_some_and(|k| !k.is_empty());
        self.work.run(move |send| {
            if wait {
                std::thread::sleep(SETTLE);
            }
            changed.store(false, Ordering::Release);
            send(Event::Read(change(&path, &edits, known)));
        });
    }

    /// The text of the file when it isn't what it was, or what went wrong.
    pub fn poll(&mut self) -> Option<Result<String, String>> {
        let mut news = None;
        while let Some(event) = self.work.next() {
            match event {
                Event::Watching(watcher) => self.watcher = Some(watcher),
                Event::Read(read) => {
                    self.busy = false;
                    if self.watcher.is_none() {
                        self.watch();
                    }
                    match read {
                        // Changes are still on their way into the file.
                        Ok(_) if !self.edits.is_empty() => {}
                        Ok(text) if self.known.as_ref() == Some(&text) => {}
                        Ok(text) => {
                            self.known = Some(text.clone());
                            news = Some(Ok(text));
                        }
                        Err(why) => news = Some(Err(why)),
                    }
                }
            }
        }
        if !self.edits.is_empty() || self.changed.load(Ordering::Acquire) {
            self.start();
        }
        news
    }

    /// Write what is left to write, as there is no later.
    pub fn finish(&mut self) {
        if self.busy {
            while let Some(event) = self.work.wait(PATIENCE) {
                if matches!(event, Event::Read(_)) {
                    break;
                }
            }
        }
        let edits = std::mem::take(&mut self.edits);
        if !edits.is_empty() {
            let known = self.known.as_ref().is_some_and(|k| !k.is_empty());
            let _ = change(&self.path, &edits, known);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::project::tests::Sample;

    #[test]
    fn a_file_an_editor_has_just_emptied_is_waited_for() {
        let p = Sample::new("storerace");
        let path = p.0.join("halo.toml");
        std::fs::write(&path, "").unwrap();
        let later = path.clone();
        let editor = std::thread::spawn(move || {
            std::thread::sleep(SETTLE);
            std::fs::write(later, "scrollback = 9\n").unwrap();
        });
        let edit = Edit {
            table: "",
            key: "bell".into(),
            value: Some("false".into()),
        };
        let new = change(&path, &[edit], true).unwrap();
        editor.join().unwrap();
        assert_eq!(new, "scrollback = 9\nbell = false\n");
    }
}
