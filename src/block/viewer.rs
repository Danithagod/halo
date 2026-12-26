//! The viewer: one file, read only.
//!
//! A file of ordinary size is held in memory with its colors. Of a big one only the lines around
//! the view are, and an index of where lines start.

use std::fs::File;
use std::io::{BufRead, BufReader, Read as _, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use rune::{Key, Waker};
use rune_fs_watch::{RecursiveMode, Watcher};

use super::doc::is_page;
use super::syntax::{self, Colored};
use super::{Ask, Block, Canvas, Fill, Found, Press, Span, Tone, Work, span, width};
use crate::hints::{Hints, key};
use crate::terminal::find::FindMatch;
use crate::terminal::short_cwd;

/// Beyond this a file isn't held in memory.
const WHOLE: u64 = 4 * 1024 * 1024;
/// Lines between two entries of a big file's index. A page of it is two of these.
const STEP: usize = 1024;
/// Bytes shown of one line of a big file.
const LINE_MAX: usize = 4096;
/// Find matches kept.
const HITS_MAX: usize = 20_000;
/// How long a changed file has to rest before it is read again.
const SETTLE: Duration = Duration::from_millis(150);
const TAB: usize = 4;

/// A file read into memory.
struct Whole {
    text: String,
    /// Where each line starts.
    starts: Vec<u32>,
    colors: Vec<Colored>,
}

/// A file too big for that.
struct Big {
    size: u64,
    /// Where every [`STEP`]th line starts.
    marks: Arc<Vec<u64>>,
    lines: usize,
    /// The lines in memory, from line `first`.
    first: usize,
    page: Vec<String>,
    /// The page being read.
    asked: Option<usize>,
}

enum Body {
    Reading,
    Refused(String),
    Whole(Whole),
    Big(Big),
}

enum Read {
    /// The file with this number, as asked for.
    Body(u64, Body),
    Page(u64, usize, Vec<String>),
    Hits(u64, Vec<Hit>),
    Watching(PathBuf, Option<Watcher>),
}

/// A match: its line, and where in it, in bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Hit {
    line: usize,
    start: usize,
    end: usize,
}

#[derive(Default)]
struct Search {
    query: String,
    hits: Vec<Hit>,
    active: Option<usize>,
}

pub struct Viewer {
    path: PathBuf,
    body: Body,
    /// The line asked for, from 1. It is marked. 0 is none.
    line: usize,
    top: usize,
    /// Columns scrolled past.
    left: usize,
    size: (usize, usize),
    /// A number being typed, for `g`.
    digits: String,
    search: Search,
    work: Work<Read>,
    /// Goes up with every file read. What an earlier one sends is dropped.
    turn: u64,
    /// Goes up with every search, which stops the one before.
    searching: Arc<AtomicU64>,
    changed: Arc<AtomicBool>,
    reading: bool,
    watcher: Option<Watcher>,
}

impl Viewer {
    pub fn new(path: &Path, line: usize, waker: Option<Waker>) -> Self {
        let mut v = Self {
            path: PathBuf::new(),
            body: Body::Reading,
            line: 0,
            top: 0,
            left: 0,
            size: (1, 1),
            digits: String::new(),
            search: Search::default(),
            work: Work::new(waker),
            turn: 0,
            searching: Arc::default(),
            changed: Arc::default(),
            reading: false,
            watcher: None,
        };
        v.show(path, line);
        v
    }

    /// From what [`Block::saved`] wrote: the line at the top, then the path.
    pub fn restore(saved: &str, waker: Option<Waker>) -> Self {
        let (top, path) = saved.split_once(' ').unwrap_or(("0", saved));
        let mut v = Self::new(Path::new(path), 0, waker);
        v.top = top.parse().unwrap_or(0);
        v
    }

    fn read(&mut self, settle: bool) {
        self.turn += 1;
        self.reading = true;
        let (turn, path) = (self.turn, self.path.clone());
        self.work.run(move |send| {
            if settle {
                std::thread::sleep(SETTLE);
            }
            let refused = |e: std::io::Error| Body::Refused(format!("can't be read: {e}"));
            send(Read::Body(
                turn,
                load(&path, &|b| send(Read::Body(turn, b))).unwrap_or_else(refused),
            ));
        });
    }

    fn watch(&mut self) {
        self.watcher = None;
        let Some(waker) = self.work.waker() else {
            return;
        };
        let (path, changed) = (self.path.clone(), self.changed.clone());
        self.work.run(move |send| {
            let Some(folder) = path.parent().map(Path::to_path_buf) else {
                return;
            };
            let of = path.clone();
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
            send(Read::Watching(of, watcher));
        });
    }

    fn lines(&self) -> usize {
        match &self.body {
            Body::Whole(w) => w.starts.len(),
            Body::Big(b) => b.lines,
            _ => 0,
        }
    }

    fn last_top(&self) -> usize {
        self.lines().saturating_sub(self.size.0)
    }

    /// Put `line`, from 0, a third of the way down.
    fn reveal(&mut self, line: usize) {
        if !(self.top..self.top + self.size.0).contains(&line) {
            self.top = line.saturating_sub(self.size.0 / 3);
        }
    }

    fn search_again(&mut self) {
        let turn = self.searching.fetch_add(1, Ordering::AcqRel) + 1;
        let query = self.search.query.clone();
        if query.is_empty() {
            (self.search.hits, self.search.active) = (Vec::new(), None);
            return;
        }
        let hits = match &self.body {
            Body::Whole(w) => find_in((0..w.starts.len()).map(|i| (i, w.line(i).0)), &query),
            Body::Big(_) => {
                let (path, now) = (self.path.clone(), self.searching.clone());
                self.work.run(move |send| {
                    let stop = || now.load(Ordering::Acquire) != turn;
                    if let Some(hits) = find_in_file(&path, &query, &stop) {
                        send(Read::Hits(turn, hits));
                    }
                });
                return;
            }
            _ => Vec::new(),
        };
        self.found_hits(hits);
    }

    fn found_hits(&mut self, hits: Vec<Hit>) {
        self.search.hits = hits;
        let at = self.search.hits.partition_point(|h| h.line < self.top);
        let at = if at == self.search.hits.len() { 0 } else { at };
        self.search.active = (!self.search.hits.is_empty()).then_some(at);
        self.show_hit();
    }

    fn show_hit(&mut self) {
        let Some(hit) = self
            .search
            .active
            .and_then(|i| self.search.hits.get(i))
            .copied()
        else {
            return;
        };
        self.reveal(hit.line);
        let room = self
            .size
            .1
            .saturating_sub(usize::from(self.gutter()) + 1)
            .max(1);
        if let Some(line) = self.line_text(hit.line) {
            let (from, to) = (column(line, hit.start), column(line, hit.end));
            if from < self.left || to > self.left + room {
                self.left = if to <= room {
                    0
                } else {
                    from.saturating_sub(room / 3)
                };
            }
        }
    }

    /// A line of the file, when it is in memory.
    fn line_text(&self, line: usize) -> Option<&str> {
        match &self.body {
            Body::Whole(w) if line < w.starts.len() => Some(w.line(line).0),
            Body::Big(b) => b.page.get(line.checked_sub(b.first)?).map(String::as_str),
            _ => None,
        }
    }

    /// Of a big file, read the lines around the view.
    fn page_in(&mut self) {
        let turn = self.turn;
        let Body::Big(b) = &mut self.body else { return };
        let first = self.top / STEP * STEP;
        if b.lines == 0 || b.asked == Some(first) || (b.first == first && !b.page.is_empty()) {
            return;
        }
        b.asked = Some(first);
        let (path, marks) = (self.path.clone(), b.marks.clone());
        self.work.run(move |send| {
            let at = marks.get(first / STEP).copied().unwrap_or(0);
            let page = read_page(&path, at).unwrap_or_default();
            send(Read::Page(turn, first, page));
        });
    }

    fn go_to(&mut self, line: usize) {
        self.line = line.clamp(1, self.lines().max(1));
        self.reveal(self.line - 1);
    }
}

impl Whole {
    fn new(text: String, path: &Path) -> Self {
        let mut starts: Vec<u32> = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i as u32 + 1));
        if starts.len() > 1 && starts.last() == Some(&(text.len() as u32)) {
            starts.pop();
        }
        starts.shrink_to_fit();
        let colors = syntax::color(syntax::language(path, &text), &text);
        Self {
            text,
            starts,
            colors,
        }
    }

    /// A line without its end, and where it starts.
    fn line(&self, i: usize) -> (&str, usize) {
        let start = self.starts[i] as usize;
        let end = self
            .starts
            .get(i + 1)
            .map_or(self.text.len(), |e| *e as usize);
        (self.text[start..end].trim_end_matches(['\n', '\r']), start)
    }
}

/// Read a file, or say why not. Of a big one, `early` gets the start before the rest is indexed.
fn load(path: &Path, early: &dyn Fn(Body)) -> std::io::Result<Body> {
    if super::paths::is_away(path) {
        return Ok(Body::Refused("is a link to another computer".into()));
    }
    let mut file = File::open(path)?;
    let about = file.metadata()?;
    if !about.is_file() {
        return Ok(Body::Refused("isn't a file".into()));
    }
    let mut head = Vec::new();
    file.by_ref().take(8192).read_to_end(&mut head)?;
    let wide = match head.get(..2) {
        Some([0xff, 0xfe]) => Some(false),
        Some([0xfe, 0xff]) => Some(true),
        _ => None,
    };
    if head.contains(&0) && wide.is_none() {
        return Ok(Body::Refused(format!(
            "is not text · {}",
            size_label(about.len())
        )));
    }
    file.seek(SeekFrom::Start(0))?;
    if about.len() <= WHOLE {
        // One that is being written to can have grown since.
        let mut bytes = Vec::with_capacity(about.len() as usize);
        file.take(WHOLE * 2).read_to_end(&mut bytes)?;
        let text = match wide {
            Some(big) => {
                let unit = |b: &[u8; 2]| {
                    if big {
                        u16::from_be_bytes(*b)
                    } else {
                        u16::from_le_bytes(*b)
                    }
                };
                let units: Vec<u16> = bytes
                    .get(2..)
                    .unwrap_or_default()
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(unit)
                    .collect();
                String::from_utf16_lossy(&units)
            }
            None => match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
            },
        };
        let text = text
            .strip_prefix('\u{feff}')
            .map(String::from)
            .unwrap_or(text);
        return Ok(Body::Whole(Whole::new(text, path)));
    }
    if wide.is_some() {
        return Ok(Body::Refused(format!(
            "is too big · {}",
            size_label(about.len())
        )));
    }
    let big = |marks, lines, page| {
        let marks = Arc::new(marks);
        Body::Big(Big {
            size: about.len(),
            marks,
            lines,
            first: 0,
            page,
            asked: None,
        })
    };
    let page = read_page(path, 0)?;
    early(big(vec![0], page.len(), page.clone()));
    let (marks, lines) = index(file)?;
    Ok(big(marks, lines, page))
}

/// Where every [`STEP`]th line starts, and how many lines there are.
fn index(mut file: File) -> std::io::Result<(Vec<u64>, usize)> {
    let (mut marks, mut lines, mut at) = (vec![0], 0usize, 0u64);
    let mut chunk = vec![0; 256 * 1024];
    let mut last = b'\n';
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        for (i, _) in chunk[..n].iter().enumerate().filter(|(_, b)| **b == b'\n') {
            lines += 1;
            if lines % STEP == 0 {
                marks.push(at + i as u64 + 1);
            }
        }
        last = chunk[n - 1];
        at += n as u64;
    }
    Ok((marks, lines + usize::from(last != b'\n')))
}

/// Two steps of lines, from byte `at`.
fn read_page(path: &Path, at: u64) -> std::io::Result<Vec<String>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(at))?;
    let mut out = Vec::with_capacity(STEP * 2);
    each_line(BufReader::with_capacity(64 * 1024, file), &mut |line| {
        out.push(line.to_string());
        out.len() < STEP * 2
    })?;
    Ok(out)
}

/// Call `f` with each line, cut to [`LINE_MAX`], until it returns `false`.
fn each_line(mut from: impl BufRead, f: &mut dyn FnMut(&str) -> bool) -> std::io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        if from
            .by_ref()
            .take(LINE_MAX as u64)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(());
        }
        if line.last() != Some(&b'\n') {
            from.skip_until(b'\n')?;
        }
        let text = String::from_utf8_lossy(&line);
        if !f(text.trim_end_matches(['\n', '\r'])) {
            return Ok(());
        }
    }
}

/// Matches of `query` in a line. Capitals matter only when the query has some.
fn matches(line: &str, query: &str, exact: bool, out: &mut dyn FnMut(usize, usize) -> bool) {
    let same = |a: &[u8]| {
        if exact {
            a == query.as_bytes()
        } else {
            a.eq_ignore_ascii_case(query.as_bytes())
        }
    };
    let (bytes, n) = (line.as_bytes(), query.len());
    let mut at = 0;
    while at + n <= bytes.len() {
        if same(&bytes[at..at + n]) && line.is_char_boundary(at) && line.is_char_boundary(at + n) {
            if !out(at, at + n) {
                return;
            }
            at += n;
        } else {
            at += 1;
        }
    }
}

fn find_in(lines: impl Iterator<Item = (usize, impl AsRef<str>)>, query: &str) -> Vec<Hit> {
    let exact = query.chars().any(char::is_uppercase);
    let mut hits = Vec::new();
    for (line, text) in lines {
        matches(text.as_ref(), query, exact, &mut |start, end| {
            hits.push(Hit { line, start, end });
            hits.len() < HITS_MAX
        });
        if hits.len() >= HITS_MAX {
            break;
        }
    }
    hits
}

/// [`find_in`] a big file. `None` when `stop` ended it.
fn find_in_file(path: &Path, query: &str, stop: &dyn Fn() -> bool) -> Option<Vec<Hit>> {
    let exact = query.chars().any(char::is_uppercase);
    let (mut hits, mut line, mut stopped) = (Vec::new(), 0, false);
    let from = BufReader::with_capacity(256 * 1024, File::open(path).ok()?);
    let read = each_line(from, &mut |text| {
        matches(text, query, exact, &mut |start, end| {
            hits.push(Hit { line, start, end });
            true
        });
        line += 1;
        stopped = line % STEP == 0 && stop();
        !stopped && hits.len() < HITS_MAX
    });
    (read.is_ok() && !stopped).then_some(hits)
}

fn size_label(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// The column byte `at` of a line is in, with tabs as wide as they are drawn.
fn column(line: &str, at: usize) -> usize {
    let mut col = 0;
    for (i, c) in line.char_indices() {
        if i >= at {
            break;
        }
        col += if c == '\t' { TAB - col % TAB } else { width(c) };
    }
    col
}

/// Styled parts of a line from column `left`, at most `cols` wide, tabs as spaces.
fn slice(parts: Vec<(&str, super::Paint)>, left: usize, cols: usize) -> Vec<Span> {
    let mut out = Vec::new();
    let mut col = 0;
    for (text, paint) in parts {
        let mut part = String::new();
        for c in text.chars() {
            if col >= left + cols {
                break;
            }
            let (from, wide) = (col, if c == '\t' { TAB - col % TAB } else { width(c) });
            col += wide;
            if c != '\t' && from >= left {
                part.push(c);
            } else {
                // A tab, or a wide character cut in half.
                part.extend(std::iter::repeat_n(' ', col.saturating_sub(from.max(left))));
            }
        }
        if !part.is_empty() {
            out.push(span(part, paint));
        }
        if col >= left + cols {
            break;
        }
    }
    out
}

impl Block for Viewer {
    fn kind(&self) -> &'static str {
        "viewer"
    }

    fn title(&self) -> String {
        // The name first: a narrow pane cuts the end off.
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        let folder = self
            .path
            .parent()
            .map(|p| short_cwd(&p.to_string_lossy()))
            .unwrap_or_default();
        format!("{name} · {folder}")
    }

    fn facts(&self) -> Vec<String> {
        let typed = (!self.digits.is_empty()).then(|| format!(":{}", self.digits));
        let size = match &self.body {
            Body::Big(b) => Some(size_label(b.size)),
            _ => None,
        };
        let at = match self.lines() {
            0 => None,
            n => Some(format!("{}/{n}", (self.top + 1).min(n))),
        };
        typed.into_iter().chain(size).chain(at).collect()
    }

    fn saved(&self) -> String {
        format!("{} {}", self.top, self.path.to_string_lossy())
    }

    fn hints(&self) -> Hints {
        let mut keys = vec![
            key("/", "find"),
            key("e", "open in the editor"),
            key("n N", "next, previous match"),
            key("1 2 g", "go to line 12"),
            key("q", "close"),
            key("Esc", "back to the terminal"),
        ];
        if is_page(&self.path) {
            keys.insert(1, key("m", "formatted"));
        }
        Hints { note: "", keys }
    }

    fn modes(&self) -> Option<([&'static str; 2], bool)> {
        is_page(&self.path).then_some((["Read", "Source"], true))
    }

    fn set_mode(&mut self, second: bool, asks: &mut Vec<Ask>) {
        if !second {
            // Markdown is shown by a note's block, unless it is at a line.
            asks.push(Ask::View {
                path: self.path.clone(),
                line: 0,
                focus: true,
            });
        }
    }

    fn draw(&mut self, c: &mut Canvas) {
        self.size = (c.rows.max(1), c.cols);
        let wait = |c: &mut Canvas, text: &str| c.line(0, Fill::None, &[span(text, Tone::Faint)]);
        match &self.body {
            Body::Reading => return wait(c, "Reading…"),
            Body::Refused(why) => {
                let name = self.path.file_name().unwrap_or_default().to_string_lossy();
                return c.line(
                    0,
                    Fill::None,
                    &[
                        span(name.into_owned(), Tone::Strong),
                        span(format!(" {why}"), Tone::Muted),
                    ],
                );
            }
            _ => {}
        }
        self.top = self.top.min(self.last_top());
        self.page_in();
        let gutter = usize::from(self.gutter());
        let room = c.cols.saturating_sub(gutter);
        for (row, line) in (self.top..self.lines()).take(c.rows).enumerate() {
            let here = line + 1 == self.line;
            let number = span(
                format!("{:>w$}  ", line + 1, w = gutter.saturating_sub(2)),
                if here { Tone::Accent } else { Tone::Faint },
            );
            let parts = match &self.body {
                Body::Whole(w) => {
                    let (text, at) = w.line(line);
                    // Nobody reads that far into a line: don't color a megabyte of it.
                    if text.len() > 64 * 1024 {
                        vec![(text, Tone::Text.into())]
                    } else {
                        syntax::cut(text, at, &w.colors)
                    }
                }
                _ => match self.line_text(line) {
                    Some(text) => vec![(text, Tone::Text.into())],
                    None => vec![("…", Tone::Faint.into())],
                },
            };
            let mut spans = vec![number];
            spans.extend(slice(parts, self.left, room));
            c.line(row, if here { Fill::Selected } else { Fill::None }, &spans);
        }
        // The matches in view.
        let from = self.search.hits.partition_point(|h| h.line < self.top);
        for (i, hit) in self.search.hits.iter().enumerate().skip(from) {
            if hit.line >= self.top + c.rows {
                break;
            }
            let Some(text) = self.line_text(hit.line) else {
                continue;
            };
            let col = |at| {
                (column(text, at) + gutter)
                    .saturating_sub(self.left)
                    .max(gutter)
            };
            let (start, end) = (col(hit.start), col(hit.end));
            if start < end && start < c.cols {
                if self.search.active == Some(i) {
                    c.found_active = Some(c.found.len());
                }
                let line = hit.line - self.top;
                c.found.push(FindMatch {
                    line,
                    col: start as u16,
                    end: (line, end.min(c.cols) as u16 - 1),
                });
            }
        }
    }

    fn key(&mut self, press: &Press, asks: &mut Vec<Ask>) -> bool {
        let page = self.size.0.saturating_sub(2).max(1) as isize;
        let digits = std::mem::take(&mut self.digits);
        let here = if self.line > 0 {
            self.line
        } else {
            self.top + 1
        };
        match press.key {
            Key::Enter if press.ctrl => asks.push(Ask::Edit {
                path: self.path.clone(),
                line: here,
            }),
            _ if !press.plain() => return false,
            Key::Up => self.scroll(-1),
            Key::Down => self.scroll(1),
            Key::PageUp => self.scroll(-page),
            Key::PageDown => self.scroll(page),
            Key::Home => (self.top, self.left) = (0, 0),
            Key::End => self.top = self.last_top(),
            Key::Left => self.left = self.left.saturating_sub(8),
            Key::Right => self.left += 8,
            Key::Escape if self.line > 0 || !self.search.query.is_empty() => {
                self.line = 0;
                self.find("");
            }
            Key::Escape => asks.push(Ask::Leave),
            Key::Enter if !digits.is_empty() => self.go_to(digits.parse().unwrap_or(usize::MAX)),
            _ => match press.typed() {
                Some(d) if d.bytes().all(|b| b.is_ascii_digit()) && digits.len() < 9 => {
                    self.digits = digits + d;
                }
                Some("g" | "G") if !digits.is_empty() => {
                    self.go_to(digits.parse().unwrap_or(usize::MAX));
                }
                Some("g") => self.top = 0,
                Some("G") => self.top = self.last_top(),
                Some("k") => self.scroll(-1),
                Some("j") => self.scroll(1),
                Some(" ") => self.scroll(if press.shift { -page } else { page }),
                Some("/") => asks.push(Ask::Find),
                Some("n") => self.find_step(true, asks),
                Some("N") => self.find_step(false, asks),
                Some("m") if is_page(&self.path) => self.set_mode(false, asks),
                Some("e") => asks.push(Ask::Edit {
                    path: self.path.clone(),
                    line: here,
                }),
                Some("q") => asks.push(Ask::Close),
                _ => return false,
            },
        }
        true
    }

    fn scroll(&mut self, lines: isize) {
        self.top = self.top.saturating_add_signed(lines).min(self.last_top());
    }

    fn poll(&mut self, _shown: bool) -> bool {
        let mut changed = false;
        while let Some(read) = self.work.next() {
            match read {
                Read::Body(turn, body) if turn == self.turn => {
                    // At the end of a file that grows, stay at the end.
                    let end = self.top > 0 && self.top == self.last_top();
                    let early = matches!(&body, Body::Big(b) if b.marks.len() == 1);
                    // The part of a big file that is there already is as good as this one's.
                    if early && matches!(self.body, Body::Big(_)) {
                        continue;
                    }
                    self.body = body;
                    self.reading = early;
                    if end && self.line == 0 {
                        self.top = self.last_top();
                    }
                    if self.line > 0 {
                        self.reveal(self.line - 1);
                    }
                    if !self.search.query.is_empty() {
                        self.search_again();
                    }
                    changed = true;
                }
                Read::Page(turn, first, page) if turn == self.turn => {
                    if let Body::Big(b) = &mut self.body {
                        (b.first, b.page, b.asked) = (first, page, None);
                        changed = true;
                    }
                }
                Read::Hits(turn, hits) if turn == self.searching.load(Ordering::Acquire) => {
                    self.found_hits(hits);
                    changed = true;
                }
                Read::Watching(path, watcher) if path == self.path => self.watcher = watcher,
                _ => {}
            }
        }
        if !self.reading && self.changed.swap(false, Ordering::AcqRel) {
            self.read(true);
        }
        changed
    }

    fn show(&mut self, path: &Path, line: usize) -> bool {
        if path != self.path {
            self.path = path.to_path_buf();
            self.body = Body::Reading;
            (self.top, self.left) = (0, 0);
            self.search = Search::default();
            self.read(false);
            self.watch();
        }
        self.line = line;
        if line > 0 && self.lines() > 0 {
            self.go_to(line);
        }
        true
    }

    fn file(&self) -> Option<(PathBuf, usize)> {
        Some((
            self.path.clone(),
            if self.line > 0 {
                self.line
            } else {
                self.top + 1
            },
        ))
    }

    fn find(&mut self, query: &str) {
        if self.search.query != query {
            self.search.query = query.into();
            self.search_again();
        }
    }

    fn find_step(&mut self, forward: bool, _asks: &mut Vec<Ask>) {
        let n = self.search.hits.len();
        if let Some(i) = self.search.active.filter(|_| n > 0) {
            self.search.active = Some(if forward {
                (i + 1) % n
            } else {
                (i + n - 1) % n
            });
            self.show_hit();
        }
    }

    fn found(&self) -> Found {
        (self.search.active, self.search.hits.len())
    }

    fn line_at(&self, row: usize) -> Option<usize> {
        let line = self.top + row + 1;
        (line <= self.lines()).then_some(line)
    }

    fn gutter(&self) -> u16 {
        self.lines().max(100).to_string().len() as u16 + 2
    }

    fn selectable(&self) -> bool {
        true
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        // Ends a search that is still going.
        self.searching.fetch_add(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::super::drawn;
    use super::super::project::tests::Sample;
    use super::*;

    fn open(path: &Path, line: usize) -> Viewer {
        let mut v = Viewer::new(path, line, None);
        drawn(&mut v, 4, 40);
        while v.poll(true) {}
        v
    }

    fn typed(v: &mut Viewer, text: &str) -> Vec<Ask> {
        let mut asks = Vec::new();
        for c in text.chars() {
            let key = Key::Text(c.to_string());
            v.key(
                &Press {
                    key: &key,
                    ctrl: false,
                    alt: false,
                    shift: false,
                },
                &mut asks,
            );
            v.poll(true);
        }
        asks
    }

    #[test]
    fn a_file_opens_at_the_line_asked_for() {
        let p = Sample::new("view");
        let path = p.0.join("long.txt");
        let text: String = (1..=200).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&path, text).unwrap();
        let mut v = open(&path, 120);
        assert_eq!(drawn(&mut v, 4, 40)[1], "120  line 120");
        assert!(
            v.title().starts_with("long.txt · ") && v.facts() == ["119/200"],
            "{}",
            v.title()
        );
        typed(&mut v, "7g");
        assert_eq!(drawn(&mut v, 4, 40)[1], "  7  line 7");
        typed(&mut v, "G");
        assert_eq!(drawn(&mut v, 4, 40)[3], "200  line 200");
        assert_eq!(
            typed(&mut v, "e"),
            [Ask::Edit {
                path: path.clone(),
                line: 7
            }]
        );
        // The same place after a restart.
        let mut again = Viewer::restore(&v.saved(), None);
        drawn(&mut again, 4, 40);
        again.poll(true);
        assert_eq!(drawn(&mut again, 4, 40), drawn(&mut v, 4, 40));
    }

    #[test]
    fn markdown_is_shown_as_text_and_can_be_had_formatted() {
        let p = Sample::new("view-md");
        let path = p.0.join("README.md");
        let mut v = open(&path, 3);
        assert_eq!(
            drawn(&mut v, 4, 60)[2],
            "  3  Some *text*, see [main](src/main.rs)."
        );
        let (line, focus) = (0, true);
        assert_eq!(typed(&mut v, "m"), [Ask::View { path, line, focus }]);
        let mut v = open(&p.0.join("src/main.rs"), 0);
        assert!(v.modes().is_none() && typed(&mut v, "m").is_empty());
    }

    #[test]
    fn find_goes_from_match_to_match() {
        let p = Sample::new("view-find");
        let path = p.0.join("a.txt");
        std::fs::write(&path, "one\n\tTwo one\n\n\n\n\nONE\n").unwrap();
        let mut v = open(&path, 0);
        v.find("one");
        assert_eq!(v.found(), (Some(0), 3));
        v.find_step(true, &mut Vec::new());
        let mut c = Canvas::new(4, 40);
        v.draw(&mut c);
        // The tab takes four cells after a gutter of five.
        assert_eq!(
            c.found[1],
            FindMatch {
                line: 1,
                col: 13,
                end: (1, 15)
            }
        );
        assert_eq!(c.found_active, Some(1));
        v.find_step(true, &mut Vec::new());
        assert_eq!(drawn(&mut v, 4, 40)[3], "  7  ONE");
        v.find("ONE");
        assert_eq!(v.found().1, 1);
        v.find("");
        assert_eq!(v.found(), (None, 0));
    }

    #[test]
    fn what_isnt_text_is_refused() {
        let p = Sample::new("view-binary");
        let mut v = open(&p.0.join("target/out.bin"), 0);
        assert_eq!(drawn(&mut v, 1, 60), ["out.bin is not text · 3 B"]);
        let mut v = open(&p.0.join("gone.txt"), 0);
        assert!(drawn(&mut v, 1, 60)[0].starts_with("gone.txt can't be read"));
        // PowerShell 5 writes UTF-16.
        let path = p.0.join("wide.txt");
        let wide: Vec<u8> = "\u{feff}héllo\r\nyou"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        std::fs::write(&path, wide).unwrap();
        let mut v = open(&path, 0);
        assert_eq!(drawn(&mut v, 2, 60), ["  1  héllo", "  2  you"]);
    }

    #[test]
    fn a_big_file_is_read_around_the_view() {
        let p = Sample::new("view-big");
        let path = p.0.join("big.log");
        let mut text: String = (1..=100_000)
            .map(|i| format!("{i} some text that makes a line quite a bit longer\n"))
            .collect();
        text.push_str("the end");
        assert!(text.len() as u64 > WHOLE);
        std::fs::write(&path, text).unwrap();
        let mut v = open(&path, 0);
        let show = |v: &mut Viewer| {
            drawn(v, 4, 40);
            v.poll(true);
            drawn(v, 4, 40)
        };
        assert_eq!(v.lines(), 100_001);
        typed(&mut v, "G");
        assert_eq!(show(&mut v)[3], "100001  the end");
        typed(&mut v, "2048g");
        assert!(show(&mut v)[1].starts_with("  2048  2048 some"));
        let Body::Big(b) = &v.body else { panic!() };
        assert!(b.page.len() <= STEP * 2, "no more in memory than that");
        v.find("99999 some");
        v.poll(true);
        assert_eq!(v.found(), (Some(0), 1));
        assert!(show(&mut v)[1].starts_with(" 99999  99999 some"));
    }

    #[test]
    fn a_changed_file_is_read_again() {
        let p = Sample::new("view-change");
        let path = p.0.join("a.txt");
        std::fs::write(&path, "old\n").unwrap();
        let waker: Waker = Arc::new(|| {});
        let mut v = Viewer::new(&path, 0, Some(waker));
        let mut wait = |want: &str| {
            for _ in 0..500 {
                v.poll(true);
                if v.watcher.is_some() && drawn(&mut v, 1, 40)[0] == want {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        };
        assert!(wait("  1  old"));
        std::fs::write(&path, "new\n").unwrap();
        assert!(wait("  1  new"));
    }

    #[test]
    fn a_long_line_scrolls_sideways() {
        let p = Sample::new("view-wide");
        let path = p.0.join("a.txt");
        std::fs::write(&path, "0123456789\u{6f22}abcdefghijklmnop\n").unwrap();
        let mut v = open(&path, 0);
        assert_eq!(drawn(&mut v, 1, 11), ["  1  012345"]);
        v.left = 11;
        assert_eq!(drawn(&mut v, 1, 11), ["  1   abcde"]);
    }
}
