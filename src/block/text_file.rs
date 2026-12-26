//! A small text file that Halo writes and others may write too. It is read again when it
//! changes, and never written over a version that hasn't been read.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rune::Waker;
use rune_fs_watch::{RecursiveMode, Watcher};

use super::Work;

/// The largest file to start with, and how large it may get.
const SIZE_MAX: u64 = 1024 * 1024;
const GROWN_MAX: u64 = 64 * SIZE_MAX;
/// How long closing waits for a save that is under way.
const SAVING: Duration = Duration::from_secs(5);

enum Event {
    Read(u64, Result<Option<String>, String>),
    Saved(Result<String, Refused>),
    Watching(Option<Watcher>),
}

enum Refused {
    /// Somebody else has written it. What they wrote.
    Changed(Option<String>),
    Failed(String),
}

/// What there is to know about the file.
#[derive(Debug, PartialEq)]
pub enum News {
    /// Its text, first read or changed by somebody else. Empty when there is no file.
    Loaded(String),
    /// It couldn't be saved, as somebody else had changed it to this.
    Conflict(String),
    /// Somebody else deleted it.
    Gone,
    /// It couldn't be saved.
    Unsaved(String),
    /// It couldn't be read.
    Trouble(String),
}

pub struct TextFile {
    pub path: PathBuf,
    /// What the file holds as far as is known, once it has been read.
    disk: Option<Option<String>>,
    work: Work<Event>,
    reading: bool,
    saving: bool,
    next: Option<String>,
    /// Counts the saves, so that a reading from before one is told apart.
    turn: u64,
    changed: Arc<AtomicBool>,
    watcher: Option<Watcher>,
    /// What was put aside last, so that closing doesn't do it again.
    aside: Option<String>,
    /// It was deleted, and nothing was saved since.
    gone: bool,
    /// Halo's own folder, for a text that can't be put beside its file.
    rescue: Option<PathBuf>,
}

fn read(path: &Path, most: u64) -> Result<Option<String>, String> {
    use std::io::Read as _;
    let why = |e: std::io::Error| format!("can't be read: {e}");
    if super::paths::is_away(path) {
        return Err("is a link to another computer".into());
    }
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => {}
        Ok(m) if m.is_dir() => return Err("can't be read: it is a folder".into()),
        Ok(_) => return Err("can't be read: it is a device".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(why(e)),
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).map_err(why)?;
    file.take(most + 1).read_to_end(&mut bytes).map_err(why)?;
    if bytes.len() as u64 > most {
        return Err("is too big to edit here".into());
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "isn't UTF-8 text".into())
}

fn write(path: &Path, known: Option<&str>, text: &str) -> Result<(), Refused> {
    crate::session::may_change(path).map_err(Refused::Failed)?;
    let now = read(path, GROWN_MAX).map_err(Refused::Failed)?;
    if now.as_deref() == Some(text) {
        return Ok(());
    }
    // One that was deleted has nothing in it to lose.
    if now.is_some() && now.as_deref() != known {
        return Err(Refused::Changed(now));
    }
    let put = || {
        #[cfg(unix)]
        let private = crate::session::own_folder().is_some_and(|own| path.starts_with(&own))
            || crate::session::default_path()
                .and_then(|p| p.parent().map(|d| d.join("notes")))
                .is_some_and(|notes| path.starts_with(&notes));
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
            #[cfg(unix)]
            if private {
                let _ = guard::make_private(folder);
            }
        }
        // Written over in place: the file keeps its rights, and a link stays one.
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(false);
        #[cfg(unix)]
        if private {
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        }
        let mut file = options.open(path)?;
        file.write_all(text.as_bytes())?;
        file.set_len(text.len() as u64)
    };
    put().map_err(|e: std::io::Error| Refused::Failed(format!("can't be saved: {e}")))
}

impl TextFile {
    pub fn new(path: PathBuf, waker: Option<Waker>) -> Self {
        let mut file = Self {
            path,
            disk: None,
            work: Work::new(waker),
            reading: false,
            saving: false,
            next: None,
            turn: 0,
            changed: Arc::default(),
            watcher: None,
            aside: None,
            gone: false,
            rescue: (crate::session::default_path())
                .filter(|_| !cfg!(test))
                .map(|p| p.with_file_name("kept")),
        };
        file.watch();
        file.reload();
        file
    }

    pub fn is_read(&self) -> bool {
        self.disk.is_some()
    }

    pub fn exists(&self) -> bool {
        matches!(self.disk, Some(Some(_)))
    }

    pub fn is_gone(&self) -> bool {
        self.gone
    }

    /// What was read last is not what the pane shows: don't write over it.
    pub fn unsettle(&mut self) {
        self.disk = Some(None);
    }

    fn watch(&self) {
        let Some(waker) = self.work.waker() else {
            return;
        };
        let (path, changed) = (self.path.clone(), self.changed.clone());
        self.work.run(move |send| {
            let Some(folder) = path.parent().map(Path::to_path_buf) else {
                return;
            };
            let mut watcher = Watcher::new(move |event| {
                let Ok(event) = event else { return };
                let ours = event.need_rescan() || event.paths.contains(&path);
                if ours && !changed.swap(true, Ordering::AcqRel) {
                    waker();
                }
            })
            .ok();
            if watcher
                .as_mut()
                .is_some_and(|w| w.watch(&folder, RecursiveMode::NonRecursive).is_err())
            {
                watcher = None;
            }
            send(Event::Watching(watcher));
        });
    }

    pub fn reload(&mut self) {
        self.reading = true;
        let (path, turn, changed) = (self.path.clone(), self.turn, self.changed.clone());
        let most = if self.is_read() { GROWN_MAX } else { SIZE_MAX };
        self.work.run(move |send| {
            changed.store(false, Ordering::Release);
            send(Event::Read(turn, read(&path, most)));
        });
    }

    pub fn save(&mut self, text: String) {
        // Before it was read, saving could wipe out what is there.
        let Some(known) = self.disk.clone() else {
            return;
        };
        self.gone = false;
        if self.saving {
            self.next = Some(text);
            return;
        }
        self.saving = true;
        self.turn += 1;
        let path = self.path.clone();
        self.work.run(move |send| {
            send(Event::Saved(
                write(&path, known.as_deref(), &text).map(|()| text),
            ));
        });
    }

    /// Save now, without the help of another thread, as there is no later.
    pub fn finish(&mut self, text: &str) {
        self.next = None;
        while self.saving {
            // Two at once could mix.
            match self.work.wait(SAVING) {
                Some(Event::Saved(done)) => {
                    self.saving = false;
                    if let Ok(text) = done {
                        self.disk = Some(Some(text));
                    }
                }
                Some(Event::Watching(watcher)) => self.watcher = watcher,
                Some(Event::Read(..)) => {
                    self.reading = false;
                    self.changed.store(true, Ordering::Release);
                }
                None => break,
            }
        }
        let Some(known) = &self.disk else { return };
        if known.as_deref().unwrap_or_default() == text {
            return;
        }
        match write(&self.path, known.as_deref(), text) {
            Ok(()) => self.disk = Some(Some(text.into())),
            Err(_) if self.aside.as_deref() == Some(text) => {}
            Err(_) => drop(self.keep_aside(text)),
        }
    }

    /// Put a text that can't go into the file beside it, or into Halo's own folder. Returns its
    /// name.
    pub fn keep_aside(&mut self, text: &str) -> Option<String> {
        let kept = self
            .put_aside(self.path.parent()?, text)
            .or_else(|| self.put_aside(self.rescue.as_deref()?, text))?;
        self.aside = Some(text.into());
        let beside = kept.parent() == self.path.parent();
        let kept = if beside {
            Path::new(kept.file_name()?)
        } else {
            &kept
        };
        Some(kept.to_string_lossy().into_owned())
    }

    fn put_aside(&self, folder: &Path, text: &str) -> Option<PathBuf> {
        crate::session::may_change(folder).ok()?;
        std::fs::create_dir_all(folder).ok()?;
        #[cfg(unix)]
        let private = self.rescue.as_deref() == Some(folder)
            || crate::session::own_folder().is_some_and(|own| folder.starts_with(&own))
            || crate::session::default_path()
                .and_then(|p| p.parent().map(|d| d.join("notes")))
                .is_some_and(|notes| folder.starts_with(&notes));
        #[cfg(unix)]
        if private {
            let _ = guard::make_private(folder);
        }
        let stem = self.path.file_stem()?.to_string_lossy().into_owned();
        let ext = self
            .path
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()));
        (1..1000).find_map(|n| {
            let name = format!("{stem}-kept-{n}{}", ext.as_deref().unwrap_or_default());
            let path = folder.join(name);
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            if private {
                std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            }
            let mut file = options.open(&path).ok()?;
            file.write_all(text.as_bytes()).ok().map(|()| path)
        })
    }

    pub fn poll(&mut self) -> Option<News> {
        while let Some(event) = self.work.next() {
            match event {
                Event::Read(turn, read) => {
                    self.reading = false;
                    if turn != self.turn {
                        self.changed.store(true, Ordering::Release);
                        continue;
                    }
                    match read {
                        Ok(text) if self.disk.as_ref() == Some(&text) => {}
                        Ok(None) if self.exists() => {
                            self.disk = Some(None);
                            self.gone = true;
                            return Some(News::Gone);
                        }
                        Ok(text) => {
                            self.disk = Some(text.clone());
                            self.gone = false;
                            return Some(News::Loaded(text.unwrap_or_default()));
                        }
                        Err(why) => return Some(News::Trouble(why)),
                    }
                }
                Event::Saved(done) => {
                    self.saving = false;
                    match done {
                        Ok(text) => {
                            self.disk = Some(Some(text));
                            if let Some(next) = self.next.take() {
                                self.save(next);
                            }
                        }
                        Err(Refused::Changed(now)) => {
                            self.next = None;
                            self.disk = Some(now.clone());
                            return Some(News::Conflict(now.unwrap_or_default()));
                        }
                        Err(Refused::Failed(why)) => {
                            self.next = None;
                            return Some(News::Unsaved(why));
                        }
                    }
                }
                Event::Watching(watcher) => self.watcher = watcher,
            }
        }
        if !self.reading && !self.saving && self.changed.load(Ordering::Acquire) {
            self.reload();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::super::project::tests::Sample;
    use super::*;

    #[test]
    fn a_version_that_was_not_read_is_never_written_over() {
        let p = Sample::new("textfile");
        let path = p.0.join("notes/a.md");
        let mut f = TextFile::new(path.clone(), None);
        // Nothing is known yet.
        f.save("early".into());
        assert_eq!(f.poll(), Some(News::Loaded(String::new())));
        assert!(!f.exists());
        f.save("a much longer text\n".into());
        f.save("one\n".into());
        assert_eq!(f.poll(), None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\n");
        std::fs::write(&path, "theirs\n").unwrap();
        f.save("two\n".into());
        assert_eq!(f.poll(), Some(News::Conflict("theirs\n".into())));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs\n");
        f.finish("two\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two\n");
        std::fs::write(&path, "theirs\n").unwrap();
        f.disk = Some(Some("two\n".into()));
        f.finish("three\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs\n");
        assert_eq!(
            std::fs::read_to_string(path.with_file_name("a-kept-1.md")).unwrap(),
            "three\n"
        );
        std::fs::write(&path, b"\xff\xfe").unwrap();
        f.reload();
        assert!(matches!(f.poll(), Some(News::Trouble(_))));
    }

    #[test]
    fn nothing_is_lost_when_a_text_cant_go_where_it_should() {
        let p = Sample::new("textaside");
        let path = p.0.join("notes/a.md");
        let mut f = TextFile::new(path.clone(), None);
        f.poll();
        f.save("one\n".into());
        f.poll();
        // A folder is where the file was.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        f.finish("two\n");
        f.finish("two\n");
        let kept = |n: usize| path.with_file_name(format!("a-kept-{n}.md"));
        assert_eq!(std::fs::read_to_string(kept(1)).unwrap(), "two\n");
        assert!(!kept(2).exists(), "only once");
        // Nor can anything be put beside it.
        std::fs::remove_dir_all(p.0.join("notes")).unwrap();
        std::fs::write(p.0.join("notes"), "a file").unwrap();
        f.rescue = Some(p.0.join("kept"));
        f.finish("three\n");
        let kept = p.0.join("kept/a-kept-1.md");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "three\n");
        assert_eq!(
            f.keep_aside("x"),
            Some(
                p.0.join("kept")
                    .join("a-kept-2.md")
                    .to_string_lossy()
                    .into()
            )
        );
    }

    #[test]
    fn a_file_that_was_deleted_comes_back_and_a_grown_one_is_saved() {
        let p = Sample::new("textgone");
        let path = p.0.join("a.md");
        std::fs::write(&path, "one").unwrap();
        let mut f = TextFile::new(path.clone(), None);
        f.poll();
        std::fs::remove_file(&path).unwrap();
        f.reload();
        assert_eq!(f.poll(), Some(News::Gone));
        f.save("two".into());
        assert_eq!(f.poll(), None);
        let big = "x".repeat(SIZE_MAX as usize + 10);
        f.save(big.clone());
        f.save(big.clone() + "y");
        f.reload();
        assert_eq!(f.poll(), None);
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            big.len() as u64 + 1
        );
        // As the first thing it would be too much.
        assert!(matches!(
            TextFile::new(path, None).poll(),
            Some(News::Trouble(_))
        ));
    }

    #[test]
    fn closing_waits_for_the_save_that_is_under_way() {
        let p = Sample::new("textrace");
        let path = p.0.join("a.md");
        let mut f = TextFile::new(path.clone(), Some(Arc::new(|| {})));
        while !f.is_read() {
            f.poll();
        }
        for i in 0..20 {
            f.save(format!("{i}").repeat(50_000));
            f.finish(&format!("end {i}"));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("end {i}"));
        }
        assert_eq!(
            std::fs::read_dir(&p.0)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().contains("kept"))
                .count(),
            0
        );
    }

    #[test]
    fn only_files_of_a_fitting_size_are_read() {
        let p = Sample::new("textread");
        let file = p.0.join("README.md");
        std::fs::write(&file, "12345").unwrap();
        assert_eq!(read(&file, 5), Ok(Some("12345".into())));
        assert!(read(&file, 4).unwrap_err().contains("too big"));
        assert!(read(&p.0, 5).unwrap_err().contains("is a folder"));
        assert_eq!(read(&p.0.join("none"), 5), Ok(None));
    }
}
