//! The files pane: a tree that follows the terminal used last, or stays where it is pinned.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::{Key, Waker};
use rune_fs_watch::{RecursiveMode, Watcher};

use super::project::{self, Entry, Listing};
use super::{Ask, Block, Canvas, Move, Page, Press, Work, paths};
use crate::hints::{Hints, key};
use crate::terminal::short_cwd;

/// Files shown for a filter.
const FILTER_MAX: usize = 500;
/// How long to wait for more changes before reading again.
const SETTLE: Duration = Duration::from_millis(250);

enum Read {
    Folder(PathBuf, Vec<Entry>),
    Project(Listing),
    Watching(PathBuf, Option<Watcher>),
}

/// A line of the tree.
pub struct Row {
    pub path: PathBuf,
    /// Its way from the folder shown when it was searched for.
    pub name: String,
    pub depth: usize,
    pub folder: bool,
    pub open: bool,
    pub ignored: bool,
}

/// What the watcher's thread shares with the pane.
#[derive(Default)]
struct Watched {
    /// Folders on show: a change anywhere else is none of our business.
    folders: Mutex<BTreeSet<PathBuf>>,
    changed: AtomicBool,
}

pub struct Files {
    root: PathBuf,
    pinned: bool,
    open: BTreeSet<PathBuf>,
    read: HashMap<PathBuf, Vec<Entry>>,
    asked: BTreeSet<PathBuf>,
    rows: Vec<Row>,
    selected: usize,
    height: usize,
    /// Counts what changes the rows, or how they look.
    version: u64,
    /// The selected row, or the first one, has to come into view.
    lost: bool,
    filter: Option<String>,
    project: Option<Listing>,
    work: Work<Read>,
    watched: Arc<Watched>,
    watcher: Option<Watcher>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Files {
    pub fn new(root: PathBuf, pinned: bool, waker: Option<Waker>) -> Self {
        let mut files = Self {
            root: PathBuf::new(),
            pinned,
            open: BTreeSet::new(),
            read: HashMap::new(),
            asked: BTreeSet::new(),
            rows: Vec::new(),
            selected: 0,
            height: 1,
            version: 0,
            lost: false,
            filter: None,
            project: None,
            work: Work::new(waker),
            watched: Arc::default(),
            watcher: None,
        };
        files.go(root);
        files
    }

    /// From what [`Block::saved`] wrote.
    pub fn restore(saved: &str, waker: Option<Waker>) -> Self {
        let root = if saved.is_empty() {
            std::env::current_dir().unwrap_or_default()
        } else {
            PathBuf::from(saved)
        };
        Self::new(root, !saved.is_empty(), waker)
    }

    /// Show another folder.
    fn go(&mut self, root: PathBuf) {
        if root == self.root {
            return;
        }
        let from = std::mem::replace(&mut self.root, root);
        (self.selected, self.filter, self.project) = (0, None, None);
        self.lost = true;
        self.read.clear();
        self.asked.clear();
        self.open.retain(|p| p.starts_with(&self.root));
        self.watcher = None;
        self.ask_for(self.root.clone());
        for folder in self.open.clone() {
            self.ask_for(folder);
        }
        self.refresh();
        // Coming from a folder inside this one, stay on it.
        if let Some(i) = self.rows.iter().position(|r| from.starts_with(&r.path)) {
            self.selected = i;
        }
        self.watch();
    }

    fn watch(&mut self) {
        // Without a window nothing waits for changes.
        let Some(waker) = self.work.waker() else {
            return;
        };
        let (root, shared) = (self.root.clone(), self.watched.clone());
        self.work.run(move |send| {
            let mut watcher = Watcher::new(move |event| {
                let Ok(event) = event else { return };
                let seen = event.need_rescan() || {
                    let folders = lock(&shared.folders);
                    event
                        .paths
                        .iter()
                        .any(|p| p.parent().is_some_and(|f| folders.contains(f)))
                };
                if seen && !shared.changed.swap(true, Ordering::AcqRel) {
                    waker();
                }
            })
            .ok();
            if watcher
                .as_mut()
                .is_some_and(|w| w.watch(&root, RecursiveMode::Recursive).is_err())
            {
                watcher = None;
            }
            send(Read::Watching(root, watcher));
        });
    }

    fn ask_for(&mut self, folder: PathBuf) {
        if !self.asked.insert(folder.clone()) {
            return;
        }
        // After a change, wait for the rest of them.
        let settle = self.read.contains_key(&folder).then_some(SETTLE);
        self.work.run(move |send| {
            if let Some(settle) = settle {
                std::thread::sleep(settle);
            }
            let mut entries = project::read_folder(&folder).unwrap_or_default();
            // The first time, don't wait for git.
            if settle.is_none() {
                send(Read::Folder(folder.clone(), entries.clone()));
            }
            if project::mark_ignored(&folder, &mut entries) || settle.is_some() {
                send(Read::Folder(folder, entries));
            }
        });
    }

    /// Build the lines again.
    fn refresh(&mut self) {
        self.version += 1;
        let at = self.rows.get(self.selected).map(|r| r.path.clone());
        self.rows.clear();
        let filter = self.filter.as_deref().unwrap_or_default();
        if let Some(project) = self.project.as_ref().filter(|_| !filter.is_empty()) {
            let files = project::rank(&project.files, filter, FILTER_MAX);
            self.rows.extend(files.into_iter().map(|f| Row {
                path: project.root.join(f),
                name: f.to_string(),
                depth: 0,
                folder: false,
                open: false,
                ignored: false,
            }));
        } else {
            let mut shown = BTreeSet::new();
            self.add_rows(&self.root.clone(), 0, false, &mut shown);
            *lock(&self.watched.folders) = shown;
        }
        if let Some(i) = at.and_then(|at| self.rows.iter().position(|r| r.path == at)) {
            self.selected = i;
        }
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
    }

    fn add_rows(
        &mut self,
        folder: &Path,
        depth: usize,
        ignored: bool,
        shown: &mut BTreeSet<PathBuf>,
    ) {
        shown.insert(folder.to_path_buf());
        let Some(entries) = self.read.get(folder).cloned() else {
            return;
        };
        for e in entries {
            let path = folder.join(&e.name);
            let open = e.folder && self.open.contains(&path);
            // Inside an ignored folder git has nothing to say.
            let ignored = ignored || e.ignored;
            let row = Row {
                path: path.clone(),
                name: e.name,
                depth,
                folder: e.folder,
                open,
                ignored,
            };
            self.rows.push(row);
            if open {
                self.add_rows(&path, depth + 1, ignored, shown);
            }
        }
    }

    fn toggle(&mut self, open: Option<bool>) {
        let Some(row) = self.rows.get(self.selected).filter(|r| r.folder) else {
            return;
        };
        let path = row.path.clone();
        if open.unwrap_or(!row.open) {
            self.open.insert(path.clone());
            self.ask_for(path);
        } else {
            self.open.remove(&path);
        }
        self.refresh();
    }

    /// Open the selected folder, or show the selected file.
    fn enter(&mut self, focus: bool, asks: &mut Vec<Ask>) {
        match self.rows.get(self.selected) {
            Some(r) if r.folder => self.toggle(None),
            Some(r) => asks.push(Ask::View {
                path: r.path.clone(),
                line: 0,
                focus,
            }),
            None => {}
        }
    }

    fn step(&mut self, by: isize) {
        let last = self.rows.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(by).min(last);
    }

    fn filter_changed(&mut self) {
        if self.project.is_none() {
            let root = self.root.clone();
            self.project = Some(Listing {
                root: root.clone(),
                files: Vec::new(),
            });
            self.work
                .run(move |send| send(Read::Project(project::list(&root))));
        }
        self.refresh();
        // Enter opens the best match.
        (self.selected, self.lost) = (0, true);
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn row(&self, i: usize) -> Option<&Row> {
        self.rows.get(i)
    }

    pub fn row_of(&self, path: &Path) -> Option<usize> {
        self.rows.iter().position(|r| r.path == path)
    }

    pub fn row_key(&self, i: usize) -> String {
        let path = self.rows.get(i).map(|r| r.path.to_string_lossy());
        format!("file-{}", path.unwrap_or_default())
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// What is searched for, while that is typed.
    pub fn query(&self) -> Option<&str> {
        self.filter.as_deref()
    }

    /// Whether the rows are what was found, and not the tree.
    pub fn is_searched(&self) -> bool {
        self.query().is_some_and(|q| !q.is_empty())
    }

    /// Why there are no rows.
    pub fn empty(&self) -> Option<&'static str> {
        self.rows.is_empty().then(|| {
            if self.is_searched() {
                "Nothing found"
            } else if self.read.contains_key(&self.root) {
                "This folder is empty"
            } else {
                "Reading…"
            }
        })
    }

    fn in_view(&self) -> Move {
        if self.selected == 0 {
            Move::Start
        } else {
            Move::Show(self.row_key(self.selected))
        }
    }

    /// Keys while the filter is being typed. `None` lets the tree have it.
    fn filter_key(&mut self, press: &Press) -> Option<()> {
        let filter = self.filter.as_mut()?;
        match press.key {
            Key::Escape => {
                self.filter = None;
                self.refresh();
            }
            Key::Backspace if press.plain() => {
                if filter.pop().is_none() {
                    self.filter = None;
                }
                self.filter_changed();
            }
            _ => {
                filter.push_str(press.typed()?);
                self.filter_changed();
            }
        }
        Some(())
    }

    fn press(&mut self, press: &Press, asks: &mut Vec<Ask>) -> bool {
        if self.filter_key(press).is_some() {
            return true;
        }
        let page = self.height.saturating_sub(1).max(1) as isize;
        match press.key {
            Key::Enter if press.ctrl => match self.rows.get(self.selected) {
                Some(r) if !r.folder => asks.push(Ask::Edit {
                    path: r.path.clone(),
                    line: 1,
                }),
                _ => {}
            },
            _ if !press.plain() => return false,
            Key::Enter => self.enter(true, asks),
            Key::Up => self.step(-1),
            Key::Down => self.step(1),
            Key::PageUp => self.step(-page),
            Key::PageDown => self.step(page),
            Key::Home => self.selected = 0,
            Key::End => self.step(isize::MAX),
            Key::Escape => asks.push(Ask::Leave),
            _ if self.filter.is_some() => return false,
            Key::Right => match self.rows.get(self.selected) {
                Some(r) if r.folder && !r.open => self.toggle(Some(true)),
                _ => self.step(1),
            },
            Key::Left => match self.rows.get(self.selected) {
                Some(r) if r.open => self.toggle(Some(false)),
                Some(r) => {
                    let depth = r.depth;
                    let above = self.rows[..self.selected]
                        .iter()
                        .rposition(|r| r.depth < depth);
                    self.selected = above.unwrap_or(self.selected);
                }
                None => {}
            },
            Key::Backspace => {
                if let Some(parent) = self.root.parent().map(Path::to_path_buf) {
                    self.pinned = true;
                    self.go(parent);
                }
            }
            _ => match press.typed() {
                Some("k") => self.step(-1),
                Some("j") => self.step(1),
                Some("h") => {
                    return self.press(
                        &Press {
                            key: &Key::Left,
                            ..*press
                        },
                        asks,
                    );
                }
                Some("l") => {
                    return self.press(
                        &Press {
                            key: &Key::Right,
                            ..*press
                        },
                        asks,
                    );
                }
                Some("g") => self.selected = 0,
                Some("G") => self.step(isize::MAX),
                Some(" ") => self.enter(false, asks),
                Some("/") => self.filter = Some(String::new()),
                Some("p") => self.pinned = !self.pinned,
                Some("i") => {
                    asks.extend(
                        self.rows
                            .get(self.selected)
                            .map(|r| Ask::TypePath(r.path.clone())),
                    );
                }
                Some("e") => {
                    return self.press(
                        &Press {
                            key: &Key::Enter,
                            ctrl: true,
                            ..*press
                        },
                        asks,
                    );
                }
                Some("q") => asks.push(Ask::Close),
                _ => return false,
            },
        }
        true
    }
}

impl Block for Files {
    fn kind(&self) -> &'static str {
        "files"
    }

    fn title(&self) -> String {
        short_cwd(&self.root.to_string_lossy())
    }

    fn facts(&self) -> Vec<String> {
        self.pinned.then(|| "pinned".into()).into_iter().collect()
    }

    fn saved(&self) -> String {
        if self.pinned {
            self.root.to_string_lossy().into_owned()
        } else {
            String::new()
        }
    }

    fn hints(&self) -> Hints {
        if self.filter.is_some() {
            return [
                key("Enter", "open"),
                key("Ctrl+Enter", "open in the editor"),
                key("Esc", "clear"),
            ]
            .into();
        }
        [
            key("Enter", "open"),
            key("Space", "preview"),
            key("/", "search"),
            key("i", "type its path"),
            key("Ctrl+Enter", "open in the editor"),
            key("Backspace", "folder above"),
            if self.pinned {
                key("p", "follow the terminal")
            } else {
                key("p", "stay in this folder")
            },
            key("Esc", "back to the terminal"),
        ]
        .into()
    }

    fn draw(&mut self, c: &mut Canvas) {
        self.height = c.rows;
    }

    fn page(&self) -> Option<Page<'_>> {
        Some(Page::Tree(self))
    }

    fn shift(&mut self) -> Option<Move> {
        std::mem::take(&mut self.lost).then(|| self.in_view())
    }

    fn key(&mut self, press: &Press, asks: &mut Vec<Ask>) -> bool {
        let before = self.selected;
        let taken = self.press(press, asks);
        if self.selected != before {
            self.version += 1;
            self.lost = true;
        }
        taken
    }

    fn show(&mut self, folder: &Path, _line: usize) -> bool {
        self.pinned = true;
        self.go(folder.to_path_buf());
        true
    }

    fn text(&mut self, text: &str) {
        if let Some(filter) = &mut self.filter {
            filter.extend(
                text.lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| !c.is_control()),
            );
            self.filter_changed();
        }
    }

    fn click(&mut self, row: usize, _col: usize, clicks: u32, asks: &mut Vec<Ask>) {
        if row < self.rows.len() {
            self.selected = row;
            self.version += 1;
            // The second click of a double click goes to the file the first one showed.
            if clicks < 2 || !self.rows[self.selected].folder {
                self.enter(clicks > 1, asks);
            }
        }
    }

    fn scroll(&mut self, _lines: isize) {}

    fn poll(&mut self, _shown: bool) -> bool {
        let mut changed = false;
        while let Some(read) = self.work.next() {
            match read {
                Read::Folder(folder, entries) if folder.starts_with(&self.root) => {
                    self.asked.remove(&folder);
                    changed |= self.read.insert(folder, entries.clone()) != Some(entries);
                }
                Read::Project(listing) if self.project.is_some() => {
                    self.project = Some(listing);
                    changed = true;
                }
                Read::Watching(root, watcher) if root == self.root => self.watcher = watcher,
                _ => {}
            }
        }
        if self.watcher.is_some() && self.watched.changed.swap(false, Ordering::AcqRel) {
            let shown: Vec<PathBuf> = lock(&self.watched.folders).iter().cloned().collect();
            for folder in shown {
                self.ask_for(folder);
            }
            // Listed again at the next filter.
            if self.filter.is_none() {
                self.project = None;
            }
        }
        if changed {
            self.refresh();
        }
        changed
    }

    fn follow(&mut self, folder: &str) -> bool {
        let folder = paths::clean(Path::new(folder));
        if self.pinned || self.filter.is_some() || folder == self.root || !folder.is_absolute() {
            return false;
        }
        self.go(folder);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::project::tests::Sample;
    use super::*;

    fn press(files: &mut Files, keys: &[Key]) -> Vec<Ask> {
        let mut asks = Vec::new();
        for key in keys {
            files.key(
                &Press {
                    key,
                    ctrl: false,
                    alt: false,
                    shift: false,
                },
                &mut asks,
            );
            files.poll(true);
        }
        asks
    }

    /// The rows as text, with signs for folders.
    fn tree(f: &Files) -> Vec<String> {
        let line = |r: &Row| {
            let mark = match (r.folder, r.open) {
                (true, true) => "▾ ",
                (true, false) => "▸ ",
                _ if f.is_searched() => "",
                _ => "  ",
            };
            format!("{}{mark}{}", "  ".repeat(r.depth), r.name)
        };
        f.rows.iter().map(line).collect()
    }

    fn typed(files: &mut Files, text: &str) -> Vec<Ask> {
        let keys: Vec<Key> = text.chars().map(|c| Key::Text(c.to_string())).collect();
        press(files, &keys)
    }

    #[test]
    fn the_tree_opens_folders_and_shows_files() {
        let p = Sample::new("tree").with_git();
        let mut f = Files::new(p.0.clone(), false, None);
        f.poll(true);
        assert_eq!(
            tree(&f),
            ["▸ src", "▸ target", "  .gitignore", "  README.md"]
        );
        assert!(f.rows[1].ignored && !f.rows[0].ignored);
        press(&mut f, &[Key::Enter, Key::Down, Key::Right]);
        assert_eq!(
            tree(&f)[..4],
            ["▾ src", "  ▾ lib", "      deep.rs", "    main.rs"]
        );
        let asks = press(&mut f, &[Key::Down, Key::Down, Key::Enter]);
        assert_eq!(
            asks,
            [Ask::View {
                path: p.0.join("src/main.rs"),
                line: 0,
                focus: true
            }]
        );
        // Left goes to the folder, and closes it.
        press(&mut f, &[Key::Left, Key::Left]);
        assert_eq!(tree(&f)[0], "▸ src");
        assert_eq!(typed(&mut f, "i"), [Ask::TypePath(p.0.join("src"))]);
    }

    #[test]
    fn the_filter_looks_through_the_whole_project() {
        let p = Sample::new("filter").with_git();
        let mut f = Files::new(p.0.clone(), false, None);
        f.poll(true);
        typed(&mut f, "/deep");
        assert_eq!(
            (f.query(), tree(&f)),
            (Some("deep"), vec!["src/lib/deep.rs".into()])
        );
        let Ask::View { path, .. } = &press(&mut f, &[Key::Enter])[0] else {
            panic!()
        };
        assert!(path.ends_with("src/lib/deep.rs"));
        typed(&mut f, "zz");
        assert_eq!(f.empty(), Some("Nothing found"));
        press(&mut f, &[Key::Escape]);
        assert_eq!(tree(&f)[0], "▸ src");
    }

    #[test]
    fn it_follows_the_terminal_until_it_is_pinned() {
        let p = Sample::new("follow");
        let mut f = Files::new(p.0.clone(), false, None);
        f.poll(true);
        assert!(f.follow(&p.0.join("src").to_string_lossy()));
        f.poll(true);
        assert_eq!(tree(&f), ["▸ lib", "  main.rs"]);
        // Up a folder: that pins it, with the folder it came from selected.
        press(&mut f, &[Key::Backspace]);
        f.poll(true);
        assert!(f.pinned && f.root == p.0);
        assert!(!f.follow(&p.0.join("src").to_string_lossy()));
        assert_eq!(f.saved(), p.0.to_string_lossy());
        typed(&mut f, "p");
        assert_eq!(f.saved(), "");
    }

    #[test]
    fn changes_on_the_disk_show_up() {
        let p = Sample::new("watch");
        let waker: Waker = Arc::new(|| {});
        let mut f = Files::new(p.0.clone(), true, Some(waker));
        let mut wait = |done: &dyn Fn(&Files) -> bool| {
            for _ in 0..500 {
                f.poll(true);
                if done(&f) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        };
        assert!(wait(&|f| f.watcher.is_some() && !f.rows.is_empty()));
        std::fs::write(p.0.join("new.txt"), "").unwrap();
        assert!(wait(&|f| f.rows.iter().any(|r| r.name == "new.txt")));
    }

    #[test]
    fn a_change_on_the_disk_keeps_the_place_in_a_filtered_list() {
        let p = Sample::new("filter-stay").with_git();
        let mut f = Files::new(p.0.clone(), false, None);
        f.poll(true);
        typed(&mut f, "/");
        typed(&mut f, "r");
        press(&mut f, &[Key::Down]);
        assert!(f.rows.len() > 1 && f.selected == 1);
        f.refresh();
        assert_eq!(f.selected, 1);
        typed(&mut f, "s");
        assert_eq!(f.selected, 0);
    }

    #[test]
    fn open_folders_are_read_again_from_another_top() {
        let p = Sample::new("tree-up").with_git();
        let mut f = Files::new(p.0.join("src"), false, None);
        f.poll(true);
        press(&mut f, &[Key::Enter]);
        f.go(p.0.clone());
        f.open.insert(p.0.join("src"));
        f.go(p.0.join("src"));
        f.open.insert(p.0.join("src/lib"));
        f.root = PathBuf::new();
        f.go(p.0.join("src"));
        f.poll(true);
        assert!(f.rows.iter().any(|r| r.name == "deep.rs"));
    }
}
