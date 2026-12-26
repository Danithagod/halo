//! The git pane: changes, their diffs, the message of the next commit and the newest commits,
//! all in one list. Files, parts of them and commits open in place.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rune::{Key, Waker};
use rune_fs_watch::{RecursiveMode, Watcher};

use super::edit::{Edit, wrap};
use super::repo::{self, Change, Commit, Diff, Part, Status, Task};
use super::trust;
use super::{
    Ask, Block, Canvas, Fill, Press, Span, Tone, Work, fit, keep_in_view, span, text_width,
};
use crate::hints::{Hints, key};

/// How long changes to files have to settle.
const SETTLE: Duration = Duration::from_millis(400);
/// Lines of a file's diff shown.
const LINES_MAX: usize = 5_000;
/// Lines the message is given at most.
const MESSAGE_ROWS: usize = 8;

enum Read {
    /// The folder, its repository, and whether that brings programs of its own.
    Root(PathBuf, Option<PathBuf>, bool),
    /// The repository's settings have changed, and it isn't to be read without asking.
    Held(PathBuf),
    /// With whether the repository has hooks.
    Status(PathBuf, Result<Status, String>, Vec<Commit>, bool),
    Diff(PathBuf, Id, Result<Diff, String>),
    Shown(String, Result<Vec<String>, String>),
    Done(Task, Result<String, String>),
    Watching(PathBuf, Option<Watcher>),
}

/// A thing that opens, however often the list is read again.
type Id = (Part, String);

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Blank,
    Note(String),
    Section(Part, usize),
    File(usize),
    /// A line of a file's diff: the change, the hunk, and the line in it.
    Line(usize, usize, usize),
    /// Something about a file's diff.
    About(usize, String),
    Commits,
    Commit(usize),
    Shown(usize, usize),
}

pub struct Git {
    folder: PathBuf,
    root: Option<PathBuf>,
    looked: bool,
    /// Its settings could start programs, and the user hasn't said yes to that.
    held: bool,
    /// The user has said yes to them.
    trusted: bool,
    status: Option<Status>,
    commits: Vec<Commit>,
    /// The repository has programs that run at a commit.
    hooks: bool,
    open: HashSet<Id>,
    diffs: HashMap<Id, Result<Diff, String>>,
    open_commits: HashSet<String>,
    shown: HashMap<String, Result<Vec<String>, String>>,
    rows: Vec<Row>,
    selected: usize,
    top: usize,
    height: usize,
    cols: usize,
    message: Option<Edit>,
    /// Kept when writing is broken off.
    draft: String,
    /// Drafts for other repositories.
    drafts: HashMap<PathBuf, String>,
    /// What git said about the last thing that went wrong.
    trouble: Vec<String>,
    tasks: VecDeque<Task>,
    doing: Option<Task>,
    work: Work<Read>,
    reading: bool,
    changed: Arc<AtomicBool>,
    watcher: Option<Watcher>,
}

fn lines(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes.split_inclusive(|b| *b == b'\n')
}

impl Git {
    pub fn new(folder: PathBuf, waker: Option<Waker>) -> Self {
        let mut git = Self {
            folder: PathBuf::new(),
            root: None,
            looked: false,
            held: false,
            trusted: false,
            status: None,
            commits: Vec::new(),
            hooks: false,
            open: HashSet::new(),
            diffs: HashMap::new(),
            open_commits: HashSet::new(),
            shown: HashMap::new(),
            rows: Vec::new(),
            selected: 0,
            top: 0,
            height: 1,
            cols: 80,
            message: None,
            draft: String::new(),
            drafts: HashMap::new(),
            trouble: Vec::new(),
            tasks: VecDeque::new(),
            doing: None,
            work: Work::new(waker),
            reading: false,
            changed: Arc::default(),
            watcher: None,
        };
        git.go(folder);
        git
    }

    fn go(&mut self, folder: PathBuf) {
        // While something is going on, or a message is being written, stay.
        if folder == self.folder || self.message.is_some() || self.doing.is_some() {
            return;
        }
        self.folder = folder.clone();
        self.work.run(move |send| {
            let root = trust::root(&folder);
            let own = root.as_ref().is_some_and(|r| !trust::may_read(r));
            send(Read::Root(folder, root, own));
        });
    }

    fn watch(&mut self) {
        self.watcher = None;
        let (Some(waker), Some(root)) = (self.work.waker(), self.root.clone()) else {
            return;
        };
        let changed = self.changed.clone();
        self.work.run(move |send| {
            let own = trust::own_folders(&root).unwrap_or_default();
            let away: Vec<PathBuf> = (own.iter())
                .filter(|f| !f.starts_with(&root))
                .cloned()
                .collect();
            let mut watcher = Watcher::new(move |event| {
                let Ok(event) = event else { return };
                // Of git's own files, only what a command leaves behind counts.
                let inside = |p: &PathBuf| {
                    own.iter()
                        .find_map(|f| Some(p.strip_prefix(f).ok()?.to_path_buf()))
                };
                let ours = |p: &PathBuf| match inside(p) {
                    Some(p) => {
                        ["index", "HEAD", "packed-refs"]
                            .iter()
                            .any(|n| p == Path::new(n))
                            || (p.starts_with("refs") && p.extension().is_none_or(|e| e != "lock"))
                    }
                    None => true,
                };
                let seen = event.need_rescan() || event.paths.iter().any(ours);
                if seen && !changed.swap(true, Ordering::AcqRel) {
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
            // A worktree's index and branches are somewhere else.
            for folder in away {
                if let Some(w) = &mut watcher {
                    let _ = w.watch(&folder, RecursiveMode::NonRecursive);
                    let _ = w.watch(&folder.join("refs"), RecursiveMode::Recursive);
                }
            }
            send(Read::Watching(root, watcher));
        });
    }

    fn read(&mut self, settle: bool) {
        let Some(root) = self.root.clone() else {
            return;
        };
        self.reading = true;
        let trusted = self.trusted;
        let changed = self.changed.clone();
        self.work.run(move |send| {
            if settle {
                std::thread::sleep(SETTLE);
            }
            changed.store(false, Ordering::Release);
            // Its settings may be others by now.
            if !trusted && !trust::may_read(&root) {
                return send(Read::Held(root));
            }
            let status = repo::status(&root);
            let commits = repo::log(&root);
            let hooks = trust::look(&root).hooks;
            send(Read::Status(root, status, commits, hooks));
        });
    }

    fn change(&self, i: usize) -> Option<&Change> {
        self.status.as_ref()?.changes.get(i)
    }

    fn id(&self, i: usize) -> Option<Id> {
        self.change(i).map(|c| (c.part, c.path.clone()))
    }

    fn diff_of(&self, i: usize) -> Option<&Result<Diff, String>> {
        self.diffs.get(&self.id(i)?)
    }

    /// Read the diffs of open files again. Those on show stay until then.
    fn read_diffs(&mut self, only: Option<&Id>) {
        let (Some(root), Some(status)) = (&self.root, &self.status) else {
            return;
        };
        for c in &status.changes {
            let id = (c.part, c.path.clone());
            if self.open.contains(&id) && only.is_none_or(|o| *o == id) {
                let (root, c) = (root.clone(), c.clone());
                self.work.run(move |send| {
                    let diff = repo::diff(&root, &c);
                    send(Read::Diff(root, id, diff));
                });
            }
        }
    }

    /// Build the list again, staying on the same thing.
    fn refresh(&mut self) {
        let at = self.key_of(self.selected);
        let (old, before) = (self.selected, self.rows.len());
        let mut rows = Vec::new();
        for t in &self.trouble {
            let parts = wrap(t, self.cols).into_iter();
            rows.extend(parts.map(|(from, to)| Row::Note(t[from..to].into())));
        }
        if !self.trouble.is_empty() {
            rows.push(Row::Blank);
        }
        let changes = self.status.as_ref().map_or(&[][..], |s| &s.changes);
        let mut part = None;
        for (i, c) in changes.iter().enumerate() {
            if part != Some(c.part) {
                if part.is_some() {
                    rows.push(Row::Blank);
                }
                part = Some(c.part);
                rows.push(Row::Section(
                    c.part,
                    changes.iter().filter(|o| o.part == c.part).count(),
                ));
            }
            rows.push(Row::File(i));
            let id = (c.part, c.path.clone());
            if !self.open.contains(&id) {
                continue;
            }
            match self.diffs.get(&id) {
                None => rows.push(Row::About(i, "Reading…".into())),
                Some(Err(why)) => {
                    rows.extend(why.lines().take(5).map(|l| Row::About(i, l.into())));
                }
                Some(Ok(d)) if d.is_binary() => rows.push(Row::About(i, "Not text".into())),
                Some(Ok(d)) if d.hunks.is_empty() => {
                    rows.push(Row::About(i, "No lines changed".into()));
                }
                Some(Ok(d)) => {
                    let all = d.hunks.iter().enumerate();
                    let all = all.flat_map(|(h, b)| (0..lines(b).count()).map(move |l| (h, l)));
                    let start = rows.len();
                    rows.extend(all.take(LINES_MAX).map(|(h, l)| Row::Line(i, h, l)));
                    if rows.len() - start == LINES_MAX {
                        rows.push(Row::About(i, "… and more".into()));
                    }
                }
            }
        }
        if self.status.is_some() && changes.is_empty() {
            rows.push(Row::Note("Nothing has changed".into()));
        }
        if !self.commits.is_empty() {
            rows.extend([Row::Blank, Row::Commits]);
            for (i, c) in self.commits.iter().enumerate() {
                rows.push(Row::Commit(i));
                if self.open_commits.contains(&c.id) {
                    let n = match self.shown.get(&c.id) {
                        Some(Ok(l)) => l.len().min(LINES_MAX),
                        _ => 1,
                    };
                    rows.extend((0..n).map(|l| Row::Shown(i, l)));
                }
            }
        }
        self.rows = rows;
        // A file that moved to another part, or a hunk that is gone: stay about here.
        let found =
            at.and_then(|at| (0..self.rows.len()).find(|i| self.key_of(*i).as_ref() == Some(&at)));
        self.selected = match found {
            Some(i) => i,
            None if before == 0 => self.first(),
            None => old.min(self.rows.len().saturating_sub(1)),
        };
        if matches!(self.rows.get(self.selected), Some(Row::Blank)) {
            self.step(1);
        }
    }

    fn first(&self) -> usize {
        self.rows
            .iter()
            .position(|r| matches!(r, Row::File(_) | Row::Commit(_)))
            .unwrap_or(0)
    }

    /// What a line is about, in words that outlast the next reading.
    fn key_of(&self, row: usize) -> Option<(String, usize, usize)> {
        let file = |i: usize| self.id(i).map(|(p, n)| format!("{p:?} {n}"));
        Some(match self.rows.get(row)? {
            Row::Blank | Row::Note(_) => return None,
            Row::Section(p, _) => (format!("{p:?}"), 0, 0),
            Row::File(i) | Row::About(i, _) => (file(*i)?, 0, 0),
            Row::Line(i, h, l) => (file(*i)?, h + 1, *l),
            Row::Commits => ("commits".into(), 0, 0),
            Row::Commit(i) => (self.commits.get(*i)?.id.clone(), 0, 0),
            Row::Shown(i, l) => (self.commits.get(*i)?.id.clone(), 1, *l),
        })
    }

    fn step(&mut self, by: isize) {
        let last = self.rows.len().saturating_sub(1);
        let mut at = self.selected.saturating_add_signed(by).min(last);
        // Blank lines are passed over.
        while matches!(self.rows.get(at), Some(Row::Blank)) && at > 0 && at < last {
            at = at.saturating_add_signed(by.signum());
        }
        self.selected = at;
    }

    /// Go to the next or previous thing that opens, or part of a diff.
    fn jump(&mut self, forward: bool) {
        let stop = |r: &Row| {
            matches!(
                r,
                Row::File(_) | Row::Section(..) | Row::Commit(_) | Row::Line(_, _, 0)
            )
        };
        let to = if forward {
            (self.selected + 1..self.rows.len()).find(|i| stop(&self.rows[*i]))
        } else {
            (0..self.selected).rfind(|i| stop(&self.rows[*i]))
        };
        self.selected = to.unwrap_or(self.selected);
    }

    /// Open or close what the selected line belongs to.
    fn toggle(&mut self) {
        match self.rows.get(self.selected).cloned() {
            Some(Row::File(i) | Row::Line(i, ..) | Row::About(i, _)) => {
                let Some(id) = self.id(i) else { return };
                if self.open.remove(&id) {
                    self.diffs.remove(&id);
                    self.selected = self
                        .rows
                        .iter()
                        .position(|r| *r == Row::File(i))
                        .unwrap_or(0);
                } else {
                    self.open.insert(id.clone());
                    self.read_diffs(Some(&id));
                }
            }
            Some(Row::Commit(i) | Row::Shown(i, _)) => {
                let (Some(c), Some(root)) = (self.commits.get(i), self.root.clone()) else {
                    return;
                };
                let id = c.id.clone();
                if self.open_commits.remove(&id) {
                    self.shown.remove(&id);
                    self.selected = self
                        .rows
                        .iter()
                        .position(|r| *r == Row::Commit(i))
                        .unwrap_or(0);
                } else {
                    self.open_commits.insert(id.clone());
                    self.work.run(move |send| {
                        let shown = repo::show(&root, &id);
                        send(Read::Shown(id, shown));
                    });
                }
            }
            _ => {}
        }
        self.refresh();
    }

    /// The paths of a change, for git. A rename has two.
    fn paths(c: &Change) -> impl Iterator<Item = String> + use<> {
        c.from.clone().into_iter().chain([c.path.clone()])
    }

    /// Stage or unstage the selected section, file or part of a file.
    fn move_selected(&mut self, stage: bool) {
        let right = |p: Part| (p == Part::Staged) != stage;
        let task = |paths| {
            if stage {
                Task::Stage(paths)
            } else {
                Task::Unstage(paths)
            }
        };
        let next = match self.rows.get(self.selected) {
            Some(Row::Section(part, _)) if right(*part) && *part != Part::Conflicts => {
                let changes = self.status.iter().flat_map(|s| &s.changes);
                let paths = changes
                    .filter(|c| c.part == *part)
                    .flat_map(Self::paths)
                    .collect();
                Some(task(paths))
            }
            Some(Row::File(i) | Row::About(i, _)) => self
                .change(*i)
                .filter(|c| right(c.part))
                .map(|c| task(Self::paths(c).collect())),
            Some(Row::Line(i, hunk, _)) => self.change(*i).filter(|c| right(c.part)).map(|c| {
                let patch = self.diff_of(*i).and_then(|d| d.as_ref().ok()?.patch(*hunk));
                match patch.filter(|_| {
                    // Files git doesn't know yet, and renames, only move as a whole.
                    matches!(c.part, Part::Unstaged | Part::Staged) && c.from.is_none()
                }) {
                    Some(patch) => Task::Apply {
                        patch,
                        reverse: !stage,
                    },
                    None => task(Self::paths(c).collect()),
                }
            }),
            _ => None,
        };
        if let Some(next) = next {
            self.start(next);
        }
    }

    /// Do `task` once those before it are done.
    fn start(&mut self, task: Task) {
        // The same part twice would fail, as the list hasn't caught up yet.
        if self.doing.as_ref() == Some(&task) || self.tasks.contains(&task) {
            return;
        }
        self.tasks.push_back(task);
        self.next_task();
    }

    fn next_task(&mut self) {
        let Some(root) = self.root.clone().filter(|_| self.doing.is_none()) else {
            return;
        };
        let Some(task) = self.tasks.pop_front() else {
            return;
        };
        self.doing = Some(task.clone());
        self.trouble.clear();
        self.work.run(move |send| {
            let done = repo::act(&root, &task);
            send(Read::Done(task, done));
        });
    }

    fn staged(&self) -> usize {
        let all = self.status.iter().flat_map(|s| &s.changes);
        all.filter(|c| c.part == Part::Staged).count()
    }

    /// Keys while the message is being written.
    fn message_key(&mut self, press: &Press) -> bool {
        let Some(message) = &mut self.message else {
            return false;
        };
        match press.key {
            Key::Enter if press.ctrl => {
                let text = message.text().trim().to_string();
                if !text.is_empty() {
                    (self.draft, self.message) = (text.clone(), None);
                    self.start(Task::Commit(text));
                }
            }
            Key::Escape => {
                self.draft = message.text().to_string();
                self.message = None;
            }
            _ => message.key(press, true),
        }
        true
    }

    /// The file a line is about, and where in it.
    fn place(&self) -> Option<(PathBuf, usize)> {
        let (i, line) = match self.rows.get(self.selected)? {
            Row::File(i) | Row::About(i, _) => (*i, 0),
            Row::Line(i, hunk, at) => {
                let diff = self.diff_of(*i)?.as_ref().ok()?;
                let before = lines(&diff.hunks[*hunk]).take(at + 1).skip(1);
                let kept = before
                    .filter(|l| !l.starts_with(b"-") && !l.starts_with(b"\\"))
                    .count();
                (*i, diff.line(*hunk) + kept.saturating_sub(1))
            }
            _ => return None,
        };
        let path = super::paths::clean(&self.root.as_ref()?.join(&self.change(i)?.path));
        Some((path, line))
    }

    fn head(&self, cols: usize) -> Vec<Span> {
        let Some(status) = &self.status else {
            return Vec::new();
        };
        let b = &status.branch;
        let mut out = vec![span(
            b.name.as_str(),
            super::Paint::from(Tone::Accent).bold(),
        )];
        if let Some(up) = &b.upstream {
            out.push(span(format!("  {up}"), Tone::Faint));
        }
        for (n, sign) in [(b.ahead, "↑"), (b.behind, "↓")] {
            if n > 0 {
                out.push(span(format!("  {sign}{n}"), Tone::Yellow));
            }
        }
        let doing = match &self.doing {
            Some(Task::Commit(_)) => "committing…",
            Some(_) => "working…",
            None => "",
        };
        let used: usize = out.iter().map(|s| text_width(&s.text)).sum();
        out.push(span(
            fit(&format!("  {doing}"), cols.saturating_sub(used)),
            Tone::Yellow,
        ));
        out
    }

    fn row(&self, row: &Row, selected: bool, cols: usize) -> Vec<Span> {
        let strong = |tone| if selected { Tone::Strong } else { tone };
        let signs = |line: &str| match line.as_bytes().first() {
            Some(b'+') => Tone::Green,
            Some(b'-') => Tone::Red,
            Some(b'@') => Tone::Cyan,
            Some(b'\\') => Tone::Faint,
            _ => Tone::Muted,
        };
        match row {
            Row::Blank => Vec::new(),
            Row::Note(t) => vec![span(fit(t, cols), Tone::Muted)],
            Row::Section(part, n) => {
                let name = match part {
                    Part::Conflicts => "Conflicts",
                    Part::Untracked => "Not tracked",
                    Part::Unstaged => "Changed",
                    Part::Staged => "Staged",
                };
                vec![
                    span(name, super::Paint::from(Tone::Strong).bold()),
                    span(format!("  {n}"), Tone::Faint),
                ]
            }
            Row::File(i) => {
                let Some(c) = self.change(*i) else {
                    return Vec::new();
                };
                let open = self.id(*i).is_some_and(|id| self.open.contains(&id));
                let tone = match c.kind {
                    'A' | '?' => Tone::Green,
                    'D' | 'U' => Tone::Red,
                    _ => Tone::Yellow,
                };
                let from = c
                    .from
                    .as_ref()
                    .map(|f| format!("{f} → "))
                    .unwrap_or_default();
                vec![
                    span(if open { "▾ " } else { "▸ " }, Tone::Faint),
                    span(format!("{} ", c.kind), tone),
                    span(from, Tone::Faint),
                    span(c.path.as_str(), strong(Tone::Text)),
                ]
            }
            Row::Line(i, h, l) => {
                let diff = self.diff_of(*i).and_then(|d| d.as_ref().ok());
                let line = diff
                    .and_then(|d| lines(&d.hunks[*h]).nth(*l))
                    .unwrap_or_default();
                let text = String::from_utf8_lossy(line);
                let text = text.trim_end_matches(['\n', '\r']).replace('\t', "    ");
                let tone = signs(&text);
                vec![span("    ", Tone::Text), span(text, tone)]
            }
            Row::About(_, t) => vec![span("    ", Tone::Text), span(t.as_str(), Tone::Faint)],
            Row::Commits => {
                vec![span("Commits", super::Paint::from(Tone::Strong).bold())]
            }
            Row::Commit(i) => {
                let c = &self.commits[*i];
                let open = self.open_commits.contains(&c.id);
                let end = format!("  {} {}", c.who, c.when);
                let start = c.id.len() + 3;
                let room = cols.saturating_sub(start);
                let title = fit(&c.title, room);
                let rest = room.saturating_sub(text_width(&title));
                vec![
                    span(if open { "▾ " } else { "▸ " }, Tone::Faint),
                    span(format!("{} ", c.id), Tone::Yellow),
                    span(title, strong(Tone::Text)),
                    span(
                        if rest >= 12 {
                            fit(&end, rest)
                        } else {
                            String::new()
                        },
                        Tone::Faint,
                    ),
                ]
            }
            Row::Shown(i, l) => {
                let text = match self.shown.get(&self.commits[*i].id) {
                    None => "Reading…",
                    Some(Err(why)) => why,
                    Some(Ok(all)) => all.get(*l).map_or("", String::as_str),
                };
                vec![
                    span("    ", Tone::Text),
                    span(text.replace('\t', "    "), signs(text)),
                ]
            }
        }
    }
}

impl Block for Git {
    fn kind(&self) -> &'static str {
        "git"
    }

    fn title(&self) -> String {
        let folder = self.root.as_ref().unwrap_or(&self.folder);
        crate::terminal::short_cwd(&folder.to_string_lossy())
    }

    fn saved(&self) -> String {
        self.folder.to_string_lossy().into_owned()
    }

    fn hints(&self) -> Hints {
        if self.message.is_some() {
            let commit = if self.hooks {
                "commit and run its hooks"
            } else {
                "commit"
            };
            return [
                key("Ctrl+Enter", commit),
                key("Enter", "new line"),
                key("Esc", "keep for later"),
            ]
            .into();
        }
        if self.root.is_none() {
            return [key("q", "close")].into();
        }
        [
            key("s", "stage"),
            key("u", "unstage"),
            key("c", "commit"),
            key("Enter", "show"),
            key("Tab", "next part"),
            key("o", "view the file"),
            key("e", "open in the editor"),
            key("y", "copy the commit's id"),
            key("r", "read again"),
            key("q", "close"),
        ]
        .into()
    }

    fn draw(&mut self, c: &mut Canvas) {
        if self.cols != c.cols {
            self.cols = c.cols;
            if !self.trouble.is_empty() {
                self.refresh();
            }
        }
        let none = |c: &mut Canvas, t: &str| c.line(0, Fill::None, &[span(t, Tone::Faint)]);
        if self.root.is_none() {
            return none(
                c,
                if self.looked {
                    "No git repository here"
                } else {
                    "Reading…"
                },
            );
        }
        if self.held {
            none(
                c,
                "This repository has settings of its own that could start programs.",
            );
            return c.line(
                1,
                Fill::None,
                &[span("Press Enter if you trust it.", Tone::Muted)],
            );
        }
        let head = self.head(c.cols);
        c.line(0, Fill::None, &head);
        let mut start = 2;
        if let Some(message) = &mut self.message {
            c.line(
                1,
                Fill::Band,
                &[span("Message for what is staged", Tone::Muted)],
            );
            let rows = MESSAGE_ROWS.min(c.rows.saturating_sub(3)).max(1);
            start = 3 + message.draw(c, 2, rows, Fill::Band);
        }
        self.height = c.rows.saturating_sub(start).max(1);
        self.top = keep_in_view(self.top, self.selected, self.height)
            .min(self.rows.len().saturating_sub(self.height));
        if self.rows.is_empty() {
            let text = if self.reading { "Reading…" } else { "" };
            c.line(start, Fill::None, &[span(text, Tone::Faint)]);
        }
        for (i, row) in self
            .rows
            .iter()
            .enumerate()
            .skip(self.top)
            .take(self.height)
        {
            let selected = i == self.selected && self.message.is_none();
            let fill = match row {
                _ if selected => Fill::Selected,
                Row::Line(..) | Row::Shown(..) | Row::About(..) => Fill::Band,
                _ => Fill::None,
            };
            c.line(start + i - self.top, fill, &self.row(row, selected, c.cols));
        }
    }

    fn key(&mut self, press: &Press, asks: &mut Vec<Ask>) -> bool {
        if self.message_key(press) {
            return true;
        }
        if self.held && press.plain() && *press.key == Key::Enter {
            (self.held, self.trusted) = (false, true);
            self.watch();
            self.read(false);
            return true;
        }
        let page = self.height.saturating_sub(1).max(1) as isize;
        match press.key {
            Key::Enter if press.ctrl => asks.extend(self.edit()),
            _ if !press.plain() => return false,
            Key::Enter => self.toggle(),
            Key::Up => self.step(-1),
            Key::Down => self.step(1),
            Key::Tab => self.jump(!press.shift),
            Key::PageUp => self.step(-page),
            Key::PageDown => self.step(page),
            Key::Home => self.selected = 0,
            Key::End => self.step(isize::MAX),
            Key::Escape if !self.trouble.is_empty() => {
                self.trouble.clear();
                self.refresh();
            }
            Key::Escape => asks.push(Ask::Leave),
            _ => match press.typed() {
                Some("k") => self.step(-1),
                Some("j") => self.step(1),
                Some("g") => self.selected = 0,
                Some("G") => self.step(isize::MAX),
                Some(" ") => self.toggle(),
                Some("s") => self.move_selected(true),
                Some("u") => self.move_selected(false),
                Some("c") if self.staged() == 0 => {
                    asks.push(Ask::Say(
                        "nothing is staged: press s on what to commit".into(),
                    ));
                }
                Some("c") if self.doing.is_none() => self.message = Some(Edit::new(&self.draft)),
                Some("o") => {
                    asks.extend(self.place().map(|(path, line)| Ask::View {
                        path,
                        line,
                        focus: true,
                    }));
                }
                Some("e") => asks.extend(self.edit()),
                Some("y") => {
                    if let Some(Row::Commit(i) | Row::Shown(i, _)) = self.rows.get(self.selected) {
                        asks.push(Ask::Copy(self.commits[*i].id.clone()));
                    }
                }
                Some("r") if !self.held => self.read(false),
                Some("q") => asks.push(Ask::Close),
                _ => return false,
            },
        }
        true
    }

    fn text(&mut self, text: &str) {
        if let Some(message) = &mut self.message {
            message.insert(text, true);
        }
    }

    fn click(&mut self, row: usize, _col: usize, _clicks: u32, _asks: &mut Vec<Ask>) {
        if self.message.is_some() {
            return;
        }
        let Some(row) = row.checked_sub(2) else {
            return;
        };
        if self.top + row < self.rows.len() {
            self.selected = self.top + row;
            if matches!(self.rows[self.selected], Row::File(_) | Row::Commit(_)) {
                self.toggle();
            }
        }
    }

    fn scroll(&mut self, lines: isize) {
        self.step(lines);
    }

    fn poll(&mut self, shown: bool) -> bool {
        let mut news = false;
        while let Some(read) = self.work.next() {
            news = true;
            match read {
                Read::Root(folder, root, own) if folder == self.folder => {
                    let moved = root != self.root;
                    if moved {
                        let draft = std::mem::take(&mut self.draft);
                        if let Some(old) = self.root.take() {
                            self.drafts.insert(old, draft);
                        }
                        let own = root.as_ref().and_then(|r| self.drafts.remove(r));
                        self.draft = own.unwrap_or_default();
                    }
                    (self.looked, self.root) = (true, root);
                    if moved {
                        (self.status, self.commits) = (None, Vec::new());
                        self.open.clear();
                        self.diffs.clear();
                        self.open_commits.clear();
                        self.shown.clear();
                        self.rows.clear();
                        self.trouble.clear();
                        self.tasks.clear();
                        (self.selected, self.top) = (0, 0);
                        self.watcher = None;
                        (self.held, self.trusted) = (own, false);
                        if !own {
                            self.watch();
                            self.read(false);
                        }
                    }
                }
                Read::Held(root) if Some(&root) == self.root.as_ref() => {
                    (self.held, self.reading) = (true, false);
                    self.watcher = None;
                }
                Read::Status(root, status, commits, hooks) if Some(&root) == self.root.as_ref() => {
                    self.reading = false;
                    self.hooks = hooks;
                    match status {
                        Ok(status) => {
                            let ids: HashSet<Id> = status
                                .changes
                                .iter()
                                .map(|c| (c.part, c.path.clone()))
                                .collect();
                            self.open.retain(|id| ids.contains(id));
                            self.diffs.retain(|id, _| ids.contains(id));
                            self.status = Some(status);
                        }
                        Err(why) => self.trouble = why.lines().take(8).map(String::from).collect(),
                    }
                    self.commits = commits;
                    self.read_diffs(None);
                    self.refresh();
                }
                Read::Diff(root, id, diff) if Some(&root) == self.root.as_ref() => {
                    if self.open.contains(&id) {
                        self.diffs.insert(id, diff);
                        self.refresh();
                    }
                }
                Read::Shown(id, shown) => {
                    if self.open_commits.contains(&id) {
                        self.shown.insert(id, shown);
                        self.refresh();
                    }
                }
                Read::Done(task, done) => {
                    self.doing = None;
                    match done {
                        Ok(_) if matches!(task, Task::Commit(_)) => self.draft.clear(),
                        Ok(_) => {}
                        Err(why) => {
                            // What was to follow counted on this.
                            self.tasks.clear();
                            self.trouble = why.lines().take(40).map(String::from).collect();
                            self.refresh();
                            (self.selected, self.top) = (0, 0);
                        }
                    }
                    if self.tasks.is_empty() {
                        self.read(false)
                    } else {
                        self.next_task()
                    }
                }
                Read::Watching(root, watcher) if Some(&root) == self.root.as_ref() => {
                    self.watcher = watcher;
                }
                _ => {}
            }
        }
        // Out of sight nothing is read again until it is shown.
        if shown
            && !self.held
            && !self.reading
            && self.doing.is_none()
            && self.changed.load(Ordering::Acquire)
        {
            self.read(true);
        }
        news
    }

    fn follow(&mut self, folder: &str) -> bool {
        if !folder.is_empty() {
            self.go(PathBuf::from(folder));
        }
        false
    }
}

impl Git {
    fn edit(&self) -> Option<Ask> {
        self.place().map(|(path, line)| Ask::Edit {
            path,
            line: line.max(1),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::drawn;
    use super::super::repo::tests::{committed, list};
    use super::*;

    fn settle(g: &mut Git) {
        while g.poll(true) {}
    }

    fn press(g: &mut Git, key: Key, ctrl: bool) -> Vec<Ask> {
        let mut asks = Vec::new();
        g.key(
            &Press {
                key: &key,
                ctrl,
                alt: false,
                shift: false,
            },
            &mut asks,
        );
        settle(g);
        asks
    }

    fn typed(g: &mut Git, text: &str) -> Vec<Ask> {
        text.chars()
            .flat_map(|c| press(g, Key::Text(c.to_string()), false))
            .collect()
    }

    fn select(g: &mut Git, text: &str) {
        let at = (0..g.rows.len()).find(|i| {
            let row = g.row(&g.rows[*i], false, 80);
            row.iter()
                .map(|s| s.text.as_str())
                .collect::<String>()
                .contains(text)
        });
        g.selected = at.unwrap_or_else(|| panic!("no {text}: {:?}", g.rows));
    }

    #[test]
    fn a_change_is_read_staged_and_committed_without_typing_git() {
        let p = committed("gitpane");
        std::fs::write(p.0.join("README.md"), "# Sample\n\nOther text.\n").unwrap();
        std::fs::write(p.0.join("new.txt"), "x\n").unwrap();
        let mut g = Git::new(p.0.join("src"), None);
        settle(&mut g);
        assert_eq!(
            drawn(&mut g, 10, 50)[..9],
            [
                "trunk",
                "",
                "Not tracked  1",
                "▸ ? new.txt",
                "",
                "Changed  1",
                "▸ M README.md",
                "",
                "Commits"
            ]
        );
        // Nothing to commit yet.
        assert!(matches!(typed(&mut g, "c")[..], [Ask::Say(_)]));
        select(&mut g, "README.md");
        press(&mut g, Key::Enter, false);
        let shown = drawn(&mut g, 14, 50);
        assert!(shown.contains(&"    +Other text.".into()), "{shown:?}");
        select(&mut g, "+Other");
        let asks = typed(&mut g, "o");
        let path = super::super::paths::clean(&p.0.join("README.md"));
        assert_eq!(
            asks,
            [Ask::View {
                path,
                line: 3,
                focus: true
            }]
        );
        typed(&mut g, "s");
        assert!(list(&p.0).contains(&(Part::Staged, 'M', "README.md".into())));
        typed(&mut g, "c");
        typed(&mut g, "Say more");
        press(&mut g, Key::Enter, false);
        g.text("\nbecause\r\nof it");
        // Broken off, and taken up again.
        press(&mut g, Key::Escape, false);
        assert!(drawn(&mut g, 14, 50).iter().all(|l| !l.contains("because")));
        typed(&mut g, "c");
        assert!(drawn(&mut g, 14, 50).iter().any(|l| l.contains("because")));
        press(&mut g, Key::Enter, true);
        assert_eq!(g.commits[0].title, "Say more");
        assert_eq!(list(&p.0), [(Part::Untracked, '?', "new.txt".into())]);
        select(&mut g, "Say more");
        press(&mut g, Key::Enter, false);
        let shown = drawn(&mut g, 30, 60);
        assert!(shown.contains(&"    of it".into()) && shown.contains(&"    +Other text.".into()));
        assert_eq!(typed(&mut g, "y"), [Ask::Copy(g.commits[0].id.clone())]);
    }

    #[test]
    fn unstaging_works_on_sections_and_failures_are_shown() {
        let p = committed("gitunstage");
        std::fs::write(p.0.join("README.md"), "a\n").unwrap();
        std::fs::remove_file(p.0.join("src/main.rs")).unwrap();
        let mut g = Git::new(p.0.clone(), None);
        settle(&mut g);
        select(&mut g, "Changed");
        typed(&mut g, "s");
        assert!(list(&p.0).iter().all(|c| c.0 == Part::Staged));
        select(&mut g, "Staged");
        typed(&mut g, "u");
        assert_eq!(list(&p.0).len(), 2);
        assert!(list(&p.0).iter().all(|c| c.0 == Part::Unstaged));
        // Another git holds the lock.
        std::fs::write(p.0.join(".git/index.lock"), "").unwrap();
        select(&mut g, "README");
        typed(&mut g, "s");
        assert!(drawn(&mut g, 12, 80).concat().contains("index.lock"));
        press(&mut g, Key::Escape, false);
        assert!(g.trouble.is_empty());
    }

    #[test]
    fn a_repository_with_its_own_programs_is_read_only_when_told_to() {
        let p = committed("githeld");
        let set = ["config", "filter.x.clean", "cat"];
        assert!(
            super::super::project::git(&p.0)
                .args(set)
                .status()
                .unwrap()
                .success()
        );
        let mut g = Git::new(p.0.clone(), None);
        settle(&mut g);
        typed(&mut g, "rs");
        assert!(g.status.is_none() && drawn(&mut g, 3, 60)[1].contains("Press Enter"));
        press(&mut g, Key::Enter, false);
        assert_eq!(drawn(&mut g, 3, 60)[0], "trunk");
    }

    #[test]
    fn outside_a_repository_it_says_so() {
        let dir = std::env::temp_dir().join(format!("halo-nogit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut g = Git::new(dir.clone(), None);
        settle(&mut g);
        assert_eq!(drawn(&mut g, 2, 40)[0], "No git repository here");
        typed(&mut g, "sucGg");
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn a_draft_stays_with_its_repository() {
        let (p, q) = (committed("draft-a"), committed("draft-b"));
        std::fs::write(p.0.join("README.md"), "x\n").unwrap();
        let mut g = Git::new(p.0.clone(), None);
        settle(&mut g);
        g.draft = "about a".into();
        g.go(q.0.clone());
        settle(&mut g);
        assert_eq!(g.draft, "");
        g.go(p.0.clone());
        settle(&mut g);
        assert_eq!(g.draft, "about a");
    }
}
