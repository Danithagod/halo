//! The directory explorer: one folder as a list, with what a file manager does to it. The window
//! draws it (`crate::ui::browse`); this is what it shows and what its keys and buttons do.

pub mod disk;
pub mod search;

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as Memory};
use std::time::Duration;

use rune::{Key, TextEdit, Waker};
use rune_fs_watch::{RecursiveMode, Watcher};
use rune_kit::natural_cmp;

use super::{Ask, Block, Canvas, Move, Page, Press, Work};
use crate::hints::{Hints, key};
use crate::terminal::short_cwd;
use disk::{Done, Item, Place};
use search::Query;

/// How long to wait for more changes before reading again.
const SETTLE: Duration = Duration::from_millis(250);
/// How long to wait for the next letter before looking through other folders.
const TYPING: Duration = Duration::from_millis(90);

/// Files the system may open by itself, as they can't run anything.
const OTHERS: [&str; 24] = [
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "avif", "tif", "tiff", "pdf", "mp4", "mkv",
    "mov", "webm", "avi", "mp3", "wav", "flac", "ogg", "m4a", "zip", "7z", "rar",
];

/// More of them, which are opened only when that is asked for.
const HARMLESS: [&str; 24] = [
    "txt", "md", "log", "json", "toml", "yaml", "yml", "csv", "tsv", "xml", "ini", "cfg", "html",
    "htm", "svg", "docx", "xlsx", "pptx", "odt", "ods", "odp", "rtf", "epub", "gz",
];

/// Whether opening a file outside Halo surely doesn't run it.
pub fn is_no_program(path: &Path) -> bool {
    let end = path.extension().and_then(|e| e.to_str());
    end.is_some_and(|e| {
        let e = e.to_ascii_lowercase();
        OTHERS.contains(&e.as_str()) || HARMLESS.contains(&e.as_str())
    })
}

/// What the list is sorted by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Sort {
    #[default]
    Name,
    Size,
    Modified,
}

/// A question for a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Naming {
    Folder,
    File,
    Rename,
    GoTo,
}

/// What can be done here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Do {
    Open,
    Preview,
    System,
    Reveal,
    Back,
    Forward,
    Up,
    Hidden,
    /// Type what to look for.
    Search,
    /// End the search.
    Clear,
    /// Go to the folder of something that was found.
    Locate,
    Refresh,
    All,
    Copy,
    Cut,
    Paste,
    CopyPath,
    TypePath,
    Terminal,
    TerminalBeside,
    Workspace,
    Name(Naming),
    Delete,
    Sort(Sort),
}

/// What was copied or cut here, for any other browser.
#[derive(Clone, Debug, Default, PartialEq)]
struct Clip {
    paths: Vec<PathBuf>,
    cut: bool,
}

thread_local! {
    static CLIP: RefCell<Clip> = RefCell::default();
}

enum Read {
    /// The folder as it was read, for the visit with this number.
    Folder(u64, Result<Vec<Item>, String>),
    Places(Vec<Place>),
    Did(Result<Done, String>),
    /// What the search with this number found in other folders.
    Found(u64, Vec<Item>),
    /// That search is over, and may have found more than fits.
    Searched(u64, bool),
    Watching(u64, Option<Watcher>),
}

pub struct Browse {
    folder: PathBuf,
    /// Counts the folders shown, so that a slow answer for the last one is told apart.
    visit: u64,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    items: Vec<Item>,
    /// What was found in the folders below, named by its path from here.
    found: Vec<Item>,
    /// The items on show, in order. Those after `items` are in `found`.
    shown: Vec<usize>,
    /// Another number whenever other rows are on show.
    pub version: u64,
    sort: Sort,
    down: bool,
    hidden: bool,
    /// What is looked for, as it is typed.
    pub text: TextEdit,
    query: Query,
    /// The keys go into the search.
    pub typing: bool,
    /// Counts the searches. The search that is on ends when `searcher` is dropped.
    search: u64,
    searcher: Option<Arc<()>>,
    /// The last search that ended with everything there is.
    complete: Option<Query>,
    /// There was more than fits.
    more: bool,
    /// The best match is first. Otherwise the list has its usual order.
    ranked: bool,
    /// The selection isn't just the first match.
    moved: bool,
    picked: BTreeSet<String>,
    cursor: usize,
    /// Where a selection with Shift started.
    anchor: usize,
    /// To be selected once they are read.
    awaited: Vec<String>,
    /// What a new name is being typed for. The selection can move meanwhile.
    renaming: Option<PathBuf>,
    places: Vec<Place>,
    trouble: Option<String>,
    message: String,
    reading: bool,
    busy: usize,
    height: usize,
    work: Work<Read>,
    changed: Arc<AtomicBool>,
    watcher: Option<Watcher>,
}

impl Browse {
    pub fn new(folder: &str, waker: Option<Waker>) -> Self {
        let folder = match folder {
            "" => std::env::current_dir().unwrap_or_default(),
            folder => super::paths::clean(Path::new(folder)),
        };
        let mut b = Self {
            folder: PathBuf::new(),
            visit: 0,
            back: Vec::new(),
            forward: Vec::new(),
            items: Vec::new(),
            found: Vec::new(),
            shown: Vec::new(),
            version: 0,
            sort: Sort::Name,
            down: false,
            hidden: false,
            text: TextEdit::new(""),
            query: Query::default(),
            typing: false,
            search: 0,
            searcher: None,
            complete: None,
            more: false,
            ranked: false,
            moved: false,
            picked: BTreeSet::new(),
            cursor: 0,
            anchor: 0,
            awaited: Vec::new(),
            renaming: None,
            places: Vec::new(),
            trouble: None,
            message: String::new(),
            reading: false,
            busy: 0,
            height: 10,
            work: Work::new(waker),
            changed: Arc::default(),
            watcher: None,
        };
        b.enter(folder);
        b.work.run(|send| {
            let own = disk::places();
            send(Read::Places(own.clone()));
            send(Read::Places([own, disk::drives()].concat()));
        });
        b
    }

    // ── What the window draws ───────────────────────────────────────────────

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn len(&self) -> usize {
        self.shown.len()
    }

    pub fn item(&self, row: usize) -> Option<&Item> {
        let i = *self.shown.get(row)?;
        // What is shown was put in order before the last change.
        let found = || self.found.get(i.checked_sub(self.items.len())?);
        self.items.get(i).or_else(found)
    }

    fn at(&self, i: usize) -> &Item {
        let own = self.items.len();
        self.items.get(i).unwrap_or_else(|| &self.found[i - own])
    }

    pub fn row_key(&self, row: usize) -> String {
        row_key(self.item(row).map_or("", |i| &i.name))
    }

    pub fn is_picked(&self, name: &str) -> bool {
        self.picked.contains(name)
    }

    pub fn picked(&self) -> usize {
        self.picked.len()
    }

    /// Whether files are being copied, moved or deleted.
    pub fn is_busy(&self) -> bool {
        self.busy > 0
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Whether it was cut, and leaves when it is pasted.
    pub fn is_cut(&self, name: &str) -> bool {
        CLIP.with_borrow(|c| c.cut && c.paths.contains(&self.folder.join(name)))
    }

    pub fn places(&self) -> &[Place] {
        &self.places
    }

    /// The column the list goes by, if it does, and whether that is from the last to the first.
    pub fn sorted(&self) -> (Option<Sort>, bool) {
        ((!self.ranked).then_some(self.sort), self.down)
    }

    pub fn shows_hidden(&self) -> bool {
        self.hidden
    }

    pub fn query(&self) -> &Query {
        &self.query
    }

    pub fn can(&self, what: Do) -> bool {
        match what {
            Do::Back => !self.back.is_empty(),
            Do::Forward => !self.forward.is_empty(),
            Do::Up => self.folder.parent().is_some(),
            Do::Paste => CLIP.with_borrow(|c| !c.paths.is_empty()),
            _ => true,
        }
    }

    /// The folders on the way here, from the top.
    pub fn crumbs(&self) -> Vec<(String, PathBuf)> {
        let mut out: Vec<(String, PathBuf)> = (self.folder.ancestors())
            .map(|p| {
                let name = p.file_name().map_or_else(
                    || p.to_string_lossy().into_owned(),
                    |n| n.to_string_lossy().into_owned(),
                );
                (name, p.to_path_buf())
            })
            .filter(|(name, _)| !name.is_empty())
            .collect();
        out.reverse();
        out
    }

    /// Why there is no list, or nothing in it.
    pub fn empty(&self) -> Option<String> {
        match &self.trouble {
            Some(why) => Some(format!("This folder can't be read: {why}")),
            None if self.reading || !self.shown.is_empty() => None,
            None if self.searcher.is_some() => Some("Looking in the folders below…".into()),
            None if !self.query.is_empty() => Some(format!(
                "Nothing here or in the folders below is called “{}”",
                self.text.text.trim()
            )),
            None if self.items.is_empty() => Some("This folder is empty".into()),
            None => Some("Only hidden files here".into()),
        }
    }

    /// The line at the foot.
    pub fn status(&self) -> String {
        if self.busy > 0 {
            return "working…".into();
        }
        if !self.message.is_empty() {
            return self.message.clone();
        }
        let shown = || self.shown.iter().map(|i| self.at(*i));
        let mut out = if self.picked.len() > 1 {
            let picked = shown().filter(|i| self.is_picked(&i.name));
            let size: u64 = picked.filter(|i| !i.folder).map(|i| i.size).sum();
            let n = self.picked.len();
            format!("{n} selected, {}", disk::size_label(size))
        } else if !self.query.is_empty() {
            let n = self.shown.len();
            return match (self.searcher.is_some(), self.more) {
                (true, _) => format!("{n} found, still looking…"),
                (_, true) => format!("{n} found, and there is more. Type another letter"),
                _ => format!("{n} found, subfolders included"),
            };
        } else {
            let folders = shown().filter(|i| i.folder).count();
            let files = self.shown.len() - folders;
            let s = |n| if n == 1 { "" } else { "s" };
            format!("{folders} folder{}, {files} file{}", s(folders), s(files))
        };
        let hidden = self.items.iter().filter(|i| i.hidden).count();
        if hidden > 0 && !self.hidden {
            out += &format!(", {hidden} hidden");
        }
        if self.items.len() >= disk::ENTRIES_MAX {
            out += ". There is more than fits here";
        }
        out
    }

    // ── Going places ────────────────────────────────────────────────────────

    fn enter(&mut self, folder: PathBuf) {
        let from = std::mem::replace(&mut self.folder, folder);
        // Coming out of a folder, stay on it.
        if from.parent() == Some(&self.folder)
            && let Some(name) = from.file_name()
        {
            self.awaited = vec![name.to_string_lossy().into_owned()];
        }
        self.visit += 1;
        self.items.clear();
        self.picked.clear();
        (self.cursor, self.anchor) = (0, 0);
        self.forget_search();
        self.message.clear();
        self.trouble = None;
        self.watcher = None;
        self.arrange();
        self.read(None);
        self.watch();
    }

    pub fn go(&mut self, folder: PathBuf) {
        if folder != self.folder {
            self.back.push(self.folder.clone());
            self.forward.clear();
            self.enter(folder);
        }
    }

    fn read(&mut self, settle: Option<Duration>) {
        self.reading = true;
        let (visit, folder) = (self.visit, self.folder.clone());
        self.work.run(move |send| {
            if let Some(settle) = settle {
                std::thread::sleep(settle);
            }
            send(Read::Folder(visit, disk::read(&folder)));
        });
    }

    fn watch(&mut self) {
        // Without a window nothing waits for changes.
        let Some(waker) = self.work.waker() else {
            return;
        };
        self.changed = Arc::default();
        let (visit, folder, changed) = (self.visit, self.folder.clone(), self.changed.clone());
        self.work.run(move |send| {
            let mut watcher = Watcher::new(move |event| {
                if event.is_ok() && !changed.swap(true, Memory::AcqRel) {
                    waker();
                }
            })
            .ok();
            watcher.take_if(|w| w.watch(&folder, RecursiveMode::NonRecursive).is_err());
            send(Read::Watching(visit, watcher));
        });
    }

    /// Put the items in order, and leave out what isn't to be seen.
    fn arrange(&mut self) {
        let at = self.item(self.cursor).map(|i| i.name.clone());
        let sort = self.sort;
        let all = 0..self.items.len() + self.found.len();
        let ranks: Vec<Option<usize>> = (all.clone())
            .map(|i| self.at(i))
            .map(|i| {
                self.query
                    .rank(&i.name)
                    .filter(|_| self.hidden || !i.hidden)
            })
            .collect();
        let mut shown: Vec<usize> = if self.query.is_empty() {
            all.filter(|i| self.hidden || !self.at(*i).hidden).collect()
        } else {
            all.filter(|i| ranks[*i].is_some()).collect()
        };
        shown.sort_by(|a, b| {
            let (ranks, a, b) = ((ranks[*a], ranks[*b]), self.at(*a), self.at(*b));
            if self.ranked {
                // What is here comes first, and stays there while more is found.
                let (deep, name) = (search::depth, &a.name);
                let below = |n: &str| deep(n) > 0;
                return (below(name).cmp(&below(&b.name)))
                    .then(ranks.0.cmp(&ranks.1))
                    .then(deep(name).cmp(&deep(&b.name)))
                    .then(b.folder.cmp(&a.folder))
                    .then_with(|| natural_cmp(name, &b.name));
            }
            let by = match sort {
                Sort::Name => Ordering::Equal,
                // The size of a folder isn't known.
                Sort::Size if a.folder => Ordering::Equal,
                Sort::Size => a.size.cmp(&b.size),
                Sort::Modified => a.modified.cmp(&b.modified),
            };
            let by = by.then_with(|| natural_cmp(&a.name, &b.name));
            let by = if self.down { by.reverse() } else { by };
            b.folder.cmp(&a.folder).then(by)
        });
        self.shown = shown;
        self.version += 1;
        let awaited = |b: &Self| {
            (0..b.len()).find(|r| b.item(*r).is_some_and(|i| b.awaited.contains(&i.name)))
        };
        if let Some(row) = awaited(self) {
            self.picked = (self.items.iter())
                .map(|i| i.name.clone())
                .filter(|n| self.awaited.contains(n))
                .collect();
            self.awaited.clear();
            (self.cursor, self.anchor) = (row, row);
            return;
        }
        // Nothing that can't be seen is ever acted on.
        let seen: BTreeSet<&str> = (self.shown.iter())
            .map(|i| self.at(*i).name.as_str())
            .collect();
        let picked = self.picked.iter().filter(|n| seen.contains(n.as_str()));
        self.picked = picked.cloned().collect();
        // Enter opens the first match.
        if self.ranked && !self.moved {
            let first = self.item(0).map(|i| i.name.clone());
            self.picked = first.into_iter().collect();
            (self.cursor, self.anchor) = (0, 0);
            return;
        }
        let row =
            at.and_then(|at| (0..self.len()).find(|r| self.item(*r).is_some_and(|i| i.name == at)));
        self.cursor = (row.unwrap_or(self.cursor)).min(self.len().saturating_sub(1));
        self.anchor = self.cursor;
    }

    // ── Selecting ───────────────────────────────────────────────────────────

    /// Select the row at `to`: alone, with all from where the selection started, or as well.
    pub fn pick(&mut self, to: usize, extend: bool, add: bool) {
        let Some(name) = self.item(to).map(|i| i.name.clone()) else {
            return;
        };
        self.message.clear();
        self.moved = true;
        self.cursor = to;
        if extend {
            let (from, to) = (self.anchor.min(to), self.anchor.max(to));
            self.picked = (from..=to)
                .filter_map(|r| self.item(r).map(|i| i.name.clone()))
                .collect();
            return;
        }
        self.anchor = to;
        if !add {
            self.picked = BTreeSet::from([name]);
        } else if !self.picked.remove(&name) {
            self.picked.insert(name);
        }
    }

    /// The row of an item.
    pub fn row_of(&self, name: &str) -> Option<usize> {
        (0..self.len()).find(|r| self.item(*r).is_some_and(|i| i.name == name))
    }

    /// What is acted on: everything selected, or nothing.
    pub fn targets(&self) -> Vec<PathBuf> {
        // Something in a selected folder goes where that goes.
        let within = |n: &str| {
            let above = Path::new(n).ancestors().skip(1);
            above
                .filter_map(Path::to_str)
                .any(|f| self.picked.contains(f))
        };
        (self.shown.iter())
            .map(|i| &self.at(*i).name)
            .filter(|n| self.picked.contains(*n) && !within(n))
            .map(|n| self.folder.join(n))
            .collect()
    }

    /// The one item that is selected and has the cursor.
    fn one(&self) -> Option<&Item> {
        self.item(self.cursor)
            .filter(|i| self.picked.contains(&i.name))
    }

    /// Whether one file is selected.
    pub fn on_file(&self) -> bool {
        self.one().is_some_and(|i| !i.folder)
    }

    /// Whether one thing in another folder is selected, which a search found.
    pub fn on_found(&self) -> bool {
        self.one().is_some_and(|i| search::depth(&i.name) > 0)
    }

    /// The selected folder, or the one on show.
    fn here(&self) -> PathBuf {
        match self.one().filter(|i| i.folder) {
            Some(item) => self.folder.join(&item.name),
            None => self.folder.clone(),
        }
    }

    // ── Doing ───────────────────────────────────────────────────────────────

    fn job(&mut self, job: impl FnOnce() -> Result<Done, String> + Send + 'static) {
        self.busy += 1;
        self.message.clear();
        self.work.run(move |send| send(Read::Did(job())));
    }

    pub fn act(&mut self, what: Do, asks: &mut Vec<Ask>) {
        let one = self.one().cloned();
        let path = one.as_ref().map(|i| self.folder.join(&i.name));
        match what {
            Do::Open => match (one, path) {
                (Some(item), Some(path)) if item.folder => self.go(path),
                (Some(_), Some(path)) if self.for_others(&path) => asks.push(Ask::System(path)),
                (Some(_), Some(path)) => asks.push(Ask::View {
                    path,
                    line: 0,
                    focus: true,
                }),
                _ => {}
            },
            Do::Preview => {
                if let Some(path) = path.filter(|_| one.is_some_and(|i| !i.folder)) {
                    asks.push(Ask::View {
                        path,
                        line: 0,
                        focus: false,
                    });
                }
            }
            Do::System => asks.push(Ask::System(path.unwrap_or_else(|| self.folder.clone()))),
            Do::Reveal => asks.push(Ask::Reveal(path.unwrap_or_else(|| self.folder.clone()))),
            Do::Back => {
                if let Some(to) = self.back.pop() {
                    self.forward.push(self.folder.clone());
                    self.enter(to);
                }
            }
            Do::Forward => {
                if let Some(to) = self.forward.pop() {
                    self.back.push(self.folder.clone());
                    self.enter(to);
                }
            }
            Do::Up => {
                if let Some(up) = self.folder.parent().map(Path::to_path_buf) {
                    self.go(up);
                }
            }
            Do::Hidden => {
                self.hidden = !self.hidden;
                self.look(true);
            }
            Do::Search => {
                self.typing = true;
                self.text.set_selection(0, self.text.text.len());
            }
            Do::Clear => {
                self.text = TextEdit::new("");
                self.typed(asks);
                self.typing = false;
            }
            Do::Locate => {
                if let Some(path) = path
                    && let Some(folder) = path.parent()
                {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
                    if folder == self.folder {
                        self.forget_search();
                        self.awaited.extend(name);
                        self.arrange();
                    } else {
                        self.go(folder.to_path_buf());
                        self.awaited.extend(name);
                    }
                }
            }
            Do::Refresh => {
                self.message.clear();
                self.read(None);
            }
            Do::All => {
                self.picked = (self.shown.iter())
                    .map(|i| self.at(*i).name.clone())
                    .collect();
            }
            Do::Copy | Do::Cut => {
                let paths = self.targets();
                if paths.is_empty() {
                    return;
                }
                let how = if what == Do::Cut { "cut" } else { "copied" };
                self.message = format!("{how} {}. Ctrl+V puts it down", disk::count(paths.len()));
                asks.push(Ask::Clip(lines(&paths)));
                let cut = what == Do::Cut;
                CLIP.set(Clip { paths, cut });
            }
            // Something else may have been copied since, so the clipboard is read first.
            Do::Paste => asks.push(Ask::Paste),
            Do::CopyPath => {
                let paths = self.targets();
                let paths = if paths.is_empty() {
                    vec![self.folder.clone()]
                } else {
                    paths
                };
                asks.push(Ask::Copy(lines(&paths)));
            }
            Do::TypePath => asks.push(Ask::TypePath(path.unwrap_or_else(|| self.folder.clone()))),
            Do::Terminal => asks.push(Ask::Terminal(self.here())),
            Do::TerminalBeside => asks.push(Ask::TerminalBeside(self.here())),
            Do::Workspace => asks.push(Ask::Workspace(self.here())),
            Do::Name(Naming::Rename) => {
                if let Some(item) = one {
                    let name = search::base(&item.name).to_string();
                    self.renaming = path;
                    asks.push(Ask::Name(Naming::Rename, name));
                }
            }
            Do::Name(Naming::GoTo) => {
                let folder = self.folder.to_string_lossy().into_owned();
                asks.push(Ask::Name(Naming::GoTo, folder));
            }
            Do::Name(naming) => asks.push(Ask::Name(naming, String::new())),
            Do::Delete => {
                let paths = self.targets();
                if !paths.is_empty() {
                    asks.push(Ask::Delete(paths));
                }
            }
            Do::Sort(by) => {
                // Large and new first.
                let first = by != Sort::Name;
                self.down = if self.sort == by && !self.ranked {
                    !self.down
                } else {
                    first
                };
                self.sort = by;
                self.ranked = false;
                self.arrange();
            }
        }
        if matches!(
            what,
            Do::Open | Do::Back | Do::Forward | Do::Up | Do::Locate | Do::Sort(_)
        ) {
            self.show_cursor(asks);
        }
    }

    /// Whether this is for another program: a picture, a film.
    fn for_others(&self, path: &Path) -> bool {
        let end = path.extension().and_then(|e| e.to_str());
        end.is_some_and(|e| OTHERS.contains(&e.to_ascii_lowercase().as_str()))
    }

    /// Copy or move files into this folder.
    pub fn put(&mut self, paths: Vec<PathBuf>, moves: bool) {
        let folder = self.folder.clone();
        self.job(move || disk::put(&paths, &folder, moves));
    }

    /// Delete what the user said yes to.
    pub fn delete(&mut self, paths: Vec<PathBuf>) {
        self.job(move || disk::bin(&paths));
    }

    /// The answer to [`Ask::Name`].
    pub fn named(&mut self, naming: Naming, name: &str) {
        let name = name.trim().to_string();
        let renaming = self.renaming.take();
        let folder = self.folder.clone();
        match naming {
            // Explorer copies a path with quotes around it.
            Naming::GoTo => {
                let name = name.trim_matches('"');
                self.go(crate::preset::seen_from(&folder, name));
            }
            Naming::Folder | Naming::File => {
                self.job(move || disk::make(&folder, &name, naming == Naming::Folder));
            }
            Naming::Rename => {
                let same = |p: &PathBuf| p.file_name().is_some_and(|n| *n == *name);
                if let Some(path) = renaming.filter(|p| !same(p)) {
                    self.job(move || disk::rename(&path, &name));
                }
            }
        }
    }

    fn show_cursor(&self, asks: &mut Vec<Ask>) {
        asks.push(Ask::Scroll(if self.shown.is_empty() {
            Move::Start
        } else {
            Move::Show(self.row_key(self.cursor))
        }));
    }

    fn step(&mut self, by: isize, extend: bool, asks: &mut Vec<Ask>) {
        let last = self.len().saturating_sub(1);
        // The first key only selects what has the cursor.
        let to = if self.picked.is_empty() && matches!(by, -1 | 1) {
            self.cursor
        } else {
            self.cursor.saturating_add_signed(by).min(last)
        };
        self.pick(to, extend, false);
        self.show_cursor(asks);
    }

    // ── Searching ───────────────────────────────────────────────────────────

    fn forget_search(&mut self) {
        self.text = TextEdit::new("");
        self.query = Query::default();
        (self.typing, self.ranked, self.moved, self.more) = (false, false, false, false);
        (self.searcher, self.complete) = (None, None);
        self.found.clear();
    }

    /// Look for what is typed now.
    fn typed(&mut self, asks: &mut Vec<Ask>) {
        let query = Query::new(&self.text.text);
        if query == self.query {
            return;
        }
        self.query = query;
        self.message.clear();
        (self.ranked, self.moved) = (!self.query.is_empty(), false);
        if self.query.is_empty() {
            self.found.clear();
            self.picked.clear();
            (self.cursor, self.anchor) = (0, 0);
        }
        if !self.known() {
            // What still fits stays on show until the new search has it again.
            let query = &self.query;
            self.found.retain(|i| query.rank(&i.name).is_some());
            self.complete = None;
        }
        self.arrange();
        self.look(false);
        asks.push(Ask::Scroll(Move::Start));
    }

    /// Whether the last search found everything that this one could.
    fn known(&self) -> bool {
        let known = |c: &Query| self.query == *c || self.query.narrows(c);
        self.complete.as_ref().is_some_and(known)
    }

    /// Look through the folders below, unless what they have is known. With `again`, what was
    /// found may not be there any more.
    fn look(&mut self, again: bool) {
        if again {
            self.found.clear();
            self.complete = None;
            self.arrange();
        }
        self.searcher = None;
        self.search += 1;
        self.more = false;
        if self.query.is_empty() || self.known() {
            return;
        }
        let on = Arc::new(());
        let (still, id) = (Arc::downgrade(&on), self.search);
        self.searcher = Some(on);
        let wait = self.work.waker().is_some();
        let (folder, query, hidden) = (self.folder.clone(), self.query.clone(), self.hidden);
        self.work.run(move |send| {
            let stop = || still.strong_count() == 0;
            if wait {
                std::thread::sleep(TYPING);
            }
            let found = |items: Vec<Item>| {
                if !items.is_empty() {
                    send(Read::Found(id, items));
                }
            };
            let more = search::walk(&folder, &query, hidden, &stop, &found);
            if !stop() {
                send(Read::Searched(id, more));
            }
        });
    }

    /// Keys while the search is typed. `None` leaves them to its field.
    fn search_key(&mut self, press: &Press, asks: &mut Vec<Ask>) -> Option<()> {
        let page = self.rows_a_page();
        match press.key {
            Key::Escape => self.act(Do::Clear, asks),
            Key::Text(t) if press.ctrl && !press.alt && t.eq_ignore_ascii_case("f") => {
                self.text.set_selection(0, self.text.text.len());
            }
            Key::Enter if press.ctrl => self.act(Do::Locate, asks),
            Key::Enter if press.plain() && !self.picked.is_empty() => self.act(Do::Open, asks),
            Key::Enter => {}
            // On to the list, and what its keys do.
            Key::Tab => {
                self.typing = false;
                if self.picked.is_empty() {
                    self.pick(0, false, false);
                }
            }
            Key::Up if press.plain() => self.step(-1, false, asks),
            Key::Down if press.plain() => self.step(1, false, asks),
            Key::PageUp => self.step(-page, false, asks),
            Key::PageDown => self.step(page, false, asks),
            _ => return None,
        }
        Some(())
    }

    /// Rows are a little higher than lines of text, and the bars take some.
    fn rows_a_page(&self) -> isize {
        (self.height * 2 / 3).max(1) as isize
    }
}

pub fn row_key(name: &str) -> String {
    format!("entry-{name}")
}

fn lines(paths: &[PathBuf]) -> String {
    let paths: Vec<_> = paths.iter().map(|p| p.to_string_lossy()).collect();
    paths.join("\n")
}

/// What a key does.
fn meant(press: &Press) -> Option<Do> {
    let (ctrl, alt) = (press.ctrl && !press.alt, press.alt && !press.ctrl);
    Some(match press.key {
        Key::Enter if press.plain() => Do::Open,
        Key::Enter if ctrl => Do::Locate,
        Key::Text(t) if ctrl && t.eq_ignore_ascii_case("f") => Do::Search,
        Key::Left if alt => Do::Back,
        Key::Right if alt => Do::Forward,
        Key::Up if alt => Do::Up,
        Key::Backspace if press.plain() => Do::Up,
        Key::Delete if press.plain() => Do::Delete,
        Key::Function(2) => Do::Name(Naming::Rename),
        Key::Function(5) => Do::Refresh,
        Key::Text(t) if ctrl => match t.to_ascii_lowercase().as_str() {
            "a" => Do::All,
            "c" => Do::Copy,
            "x" => Do::Cut,
            "v" => Do::Paste,
            "l" => Do::Name(Naming::GoTo),
            "r" => Do::Refresh,
            _ => return None,
        },
        _ => match press.typed()? {
            " " => Do::Preview,
            "/" => Do::Search,
            "." => Do::Hidden,
            "o" => Do::System,
            "e" => Do::Reveal,
            "n" => Do::Name(Naming::Folder),
            "N" => Do::Name(Naming::File),
            "r" => Do::Name(Naming::Rename),
            "g" => Do::Name(Naming::GoTo),
            "t" => Do::Terminal,
            "T" => Do::TerminalBeside,
            "w" => Do::Workspace,
            "i" => Do::TypePath,
            "y" => Do::CopyPath,
            "[" => Do::Back,
            "]" => Do::Forward,
            _ => return None,
        },
    })
}

impl Block for Browse {
    fn kind(&self) -> &'static str {
        "browse"
    }

    fn title(&self) -> String {
        short_cwd(&self.folder.to_string_lossy())
    }

    fn saved(&self) -> String {
        self.folder.to_string_lossy().into_owned()
    }

    fn hints(&self) -> Hints {
        if self.typing {
            return [
                key("Enter", "open"),
                key("Ctrl+Enter", "go to its folder"),
                key("Esc", "close"),
                key("↑↓", "choose"),
                key("Tab", "to the list"),
            ]
            .into();
        }
        if !self.query.is_empty() {
            return [
                key("Enter", "open"),
                key("Ctrl+Enter", "go to its folder"),
                key("Esc", "clear"),
                key("/", "change the search"),
            ]
            .into();
        }
        [
            key("Enter", "open"),
            key("Space", "preview"),
            key("/", "search"),
            key("Backspace", "folder above"),
            key("n", "new folder"),
            key("r", "rename"),
            key("t", "terminal here"),
            key("T", "terminal in a new pane"),
            key("w", "workspace here"),
            key("Del", "delete"),
            key("Esc", "back to the terminal"),
        ]
        .into()
    }

    fn draw(&mut self, c: &mut Canvas) {
        self.height = c.rows;
    }

    fn page(&self) -> Option<Page<'_>> {
        Some(Page::Folder(self))
    }

    fn browser(&mut self) -> Option<&mut Browse> {
        Some(self)
    }

    fn writes(&self) -> bool {
        self.typing
    }

    fn field(&mut self) -> Option<&mut TextEdit> {
        Some(&mut self.text)
    }

    fn written(&mut self, asks: &mut Vec<Ask>) {
        self.typed(asks);
    }

    fn selected(&self) -> Option<String> {
        let (from, to) = self.text.range();
        let text = self.text.text.get(from..to)?;
        (self.typing && from < to).then(|| text.to_string())
    }

    fn key(&mut self, press: &Press, asks: &mut Vec<Ask>) -> bool {
        if self.typing {
            return self.search_key(press, asks).is_some();
        }
        if let Some(what) = meant(press) {
            self.act(what, asks);
            return true;
        }
        let page = self.rows_a_page();
        let extend = press.shift;
        match press.key {
            Key::Up => self.step(-1, extend, asks),
            Key::Down => self.step(1, extend, asks),
            Key::PageUp => self.step(-page, extend, asks),
            Key::PageDown => self.step(page, extend, asks),
            Key::Home => self.step(isize::MIN, extend, asks),
            Key::End => self.step(isize::MAX, extend, asks),
            Key::Escape if !self.query.is_empty() => self.act(Do::Clear, asks),
            Key::Escape => asks.push(Ask::Leave),
            _ => match press.typed() {
                Some("k") => self.step(-1, false, asks),
                Some("j") => self.step(1, false, asks),
                Some("q") => asks.push(Ask::Close),
                _ => return false,
            },
        }
        true
    }

    fn text(&mut self, text: &str) {
        if self.typing {
            let line: String = text.chars().filter(|c| !c.is_control()).collect();
            self.text.insert(&line);
            self.typed(&mut Vec::new());
            return;
        }
        let clip = CLIP.with_borrow(Clip::clone);
        // Whether the clipboard still has what was copied here.
        if clip.paths.is_empty() || !lines(&clip.paths).lines().eq(text.lines()) {
            self.message = "No files from here are in the clipboard".into();
            return;
        }
        if clip.cut {
            CLIP.take();
        }
        self.put(clip.paths, clip.cut);
    }

    fn scroll(&mut self, _: isize) {}

    fn poll(&mut self, shown: bool) -> bool {
        let mut any = false;
        while let Some(read) = self.work.next() {
            any = true;
            match read {
                Read::Folder(visit, _) | Read::Watching(visit, _) if visit != self.visit => {}
                Read::Folder(_, Ok(items)) => {
                    (self.reading, self.trouble) = (false, None);
                    self.items = items;
                    self.arrange();
                }
                Read::Folder(_, Err(why)) => {
                    (self.reading, self.trouble) = (false, Some(why));
                    self.items.clear();
                    self.arrange();
                }
                Read::Watching(_, watcher) => self.watcher = watcher,
                Read::Places(places) => self.places = places,
                Read::Did(did) => {
                    self.busy = self.busy.saturating_sub(1);
                    match did {
                        Ok(done) => (self.message, self.awaited) = (done.say, done.made),
                        Err(why) => self.message = why,
                    }
                    self.read(None);
                    self.look(true);
                }
                Read::Found(id, _) | Read::Searched(id, _) if id != self.search => {}
                Read::Found(_, items) => {
                    let known: HashSet<&str> = self.found.iter().map(|i| i.name.as_str()).collect();
                    let new: Vec<Item> = (items.into_iter())
                        .filter(|i| !known.contains(i.name.as_str()))
                        .collect();
                    self.found.extend(new);
                    self.arrange();
                }
                Read::Searched(_, more) => {
                    self.more = more;
                    self.complete = (!more).then(|| self.query.clone());
                    self.searcher = None;
                }
            }
        }
        if shown && self.changed.swap(false, Memory::AcqRel) {
            self.read(Some(SETTLE));
        }
        any
    }

    fn show(&mut self, path: &Path, _: usize) -> bool {
        self.go(path.to_path_buf());
        true
    }
}

#[cfg(test)]
mod tests;
