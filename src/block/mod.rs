//! Panes that aren't terminals: the files of a project, one file, and so on.
//!
//! A block draws lines of text into its pane's cells, the way a program in a terminal would. It
//! shares the pane's grid, selection, links and row cache that way, and only the lines that
//! changed are drawn again.
//!
//! Nothing here may wait for the disk or for another program: that is what [`Work`] is for.

pub mod board;
pub mod browse;
pub mod doc;
pub mod dress;
pub mod edit;
pub mod files;
pub mod git;
pub mod lens;
pub mod note;
pub mod output;
pub mod paths;
pub mod project;
pub mod repo;
pub mod syntax;
pub mod tasks;
pub mod text_file;
pub mod tidy;
pub mod todo;
pub mod trust;
pub mod typing;
pub mod viewer;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};

use rune::{Key, TextEdit, Waker};
use unicode_width::UnicodeWidthChar;

use crate::hints::Hints;
use crate::terminal::find::FindMatch;
use crate::terminal::links::LinkSpan;
use crate::terminal::pty::PaneShared;
use crate::theme;

/// What a block wants from the rest of Halo.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// Show a file in the viewer, and go there if `focus`.
    View {
        path: PathBuf,
        line: usize,
        focus: bool,
    },
    /// Open a file in the user's editor.
    Edit {
        path: PathBuf,
        line: usize,
    },
    /// Put a path at the shell's prompt.
    TypePath(PathBuf),
    /// Open the find bar on this pane.
    Find,
    /// Go back to the terminal used last.
    Leave,
    Close,
    Copy(String),
    Say(String),
    /// Move the page the block shows.
    Scroll(Move),
    /// Copy without saying so.
    Clip(String),
    /// Paste what is on the clipboard.
    Paste,
    /// Tidy up the text, if the user wants that done to files that aren't notes.
    Tidy,
    /// Ask the user for a name, starting with this one.
    Name(browse::Naming, String),
    /// Ask whether to delete these.
    Delete(Vec<PathBuf>),
    /// Open with the system's own program.
    System(PathBuf),
    /// Show in the system's file manager.
    Reveal(PathBuf),
    /// Have a terminal in a folder where the block is now.
    Terminal(PathBuf),
    /// Open a terminal in a folder, in a block of its own.
    TerminalBeside(PathBuf),
    /// Open a workspace in a folder.
    Workspace(PathBuf),
}

/// What the interface calls a block, by its [`Block::kind`].
pub fn shown(kind: &str) -> &str {
    match kind {
        "browse" => "explorer",
        "text" => "markdown",
        "tasks" => "programs",
        kind => kind,
    }
}

/// Where a page goes, see [`Block::page`].
#[derive(Clone, Debug, PartialEq)]
pub enum Move {
    /// By lines of text, down when positive.
    Lines(i32),
    Pages(i32),
    Start,
    End,
    /// To the right when positive, for a page wider than its pane.
    Sideways(i32),
    /// So far that this element is in view.
    Show(String),
}

/// A text that is written in.
pub struct Writing<'a> {
    pub edit: &'a TextEdit,
    /// How it looks. Without it, it is shown as it is.
    pub dress: Option<Rc<dress::Dress>>,
    /// All of it is one diagram.
    pub diagram: bool,
    pub message: &'a str,
}

/// What a block has the window draw in place of its cells.
pub enum Page<'a> {
    /// Markdown, formatted.
    Text { doc: &'a doc::Doc, message: &'a str },
    /// Markdown, or a diagram, being written.
    Write(Writing<'a>),
    /// A folder as a file manager shows it.
    Folder(&'a browse::Browse),
    /// A folder and the ones in it.
    Tree(&'a files::Files),
}

/// A key pressed in a block.
pub struct Press<'a> {
    pub key: &'a Key,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Press<'_> {
    /// The text the key types. AltGr arrives as Ctrl and Alt together.
    pub fn typed(&self) -> Option<&str> {
        match self.key {
            Key::Text(t) if self.ctrl == self.alt && !t.chars().any(char::is_control) => Some(t),
            _ => None,
        }
    }

    pub fn plain(&self) -> bool {
        !self.ctrl && !self.alt
    }
}

/// How many matches the find bar has, and which one it is at.
pub type Found = (Option<usize>, usize);

/// What a pane shows when it isn't a terminal.
pub trait Block {
    /// Its kind, as the session file and `halo ls` have it.
    fn kind(&self) -> &'static str;
    fn title(&self) -> String;
    /// What else there is to say, each at the right of the header.
    fn facts(&self) -> Vec<String> {
        Vec::new()
    }
    /// What brings it back after a restart, given to [`open`].
    fn saved(&self) -> String;
    /// Its keys, for the footer and the keys window.
    fn hints(&self) -> Hints;
    fn draw(&mut self, canvas: &mut Canvas);
    /// Something the window draws, when cells of text aren't enough.
    fn page(&self) -> Option<Page<'_>> {
        None
    }
    /// Where its page has to go after something was read, once.
    fn shift(&mut self) -> Option<Move> {
        None
    }
    /// The two ways it can be shown, and whether it is in the second.
    fn modes(&self) -> Option<([&'static str; 2], bool)> {
        None
    }
    fn set_mode(&mut self, _second: bool, _asks: &mut Vec<Ask>) {}
    fn browser(&mut self) -> Option<&mut browse::Browse> {
        None
    }
    /// What it shows to be read, if that is Markdown.
    fn doc(&mut self) -> Option<&mut doc::Doc> {
        None
    }
    /// Whether the keys go into [`Self::field`].
    fn writes(&self) -> bool {
        matches!(self.page(), Some(Page::Write(_)))
    }
    /// The text the window's own field is writing in.
    fn field(&mut self) -> Option<&mut TextEdit> {
        None
    }
    /// [`Self::field`] was written in.
    fn written(&mut self, _asks: &mut Vec<Ask>) {}
    /// What is selected in [`Self::field`].
    fn selected(&self) -> Option<String> {
        None
    }
    /// Put the text in order. `true` when that changed it.
    fn tidy(&mut self) -> bool {
        false
    }
    /// Tick the box at this place in the text, or take the tick away.
    fn tick(&mut self, _mark: usize) {}
    /// `false` when the key means nothing here, and may go to [`Self::field`].
    fn key(&mut self, press: &Press, asks: &mut Vec<Ask>) -> bool;
    /// Text that was pasted, or came from an input method.
    fn text(&mut self, _text: &str) {}
    fn click(&mut self, _row: usize, _col: usize, _clicks: u32, _asks: &mut Vec<Ask>) {}
    /// The pointer moved with the button down, or let go when `done`.
    fn drag(&mut self, _row: usize, _col: usize, _done: bool) {}
    /// Scroll by lines, down when positive.
    fn scroll(&mut self, lines: isize);
    /// Take in what was read in the background. `true` when it has to be drawn again.
    /// Nothing should be read again and again while it isn't `shown`.
    fn poll(&mut self, shown: bool) -> bool;
    /// The folder of the terminal used last changed.
    fn follow(&mut self, _folder: &str) -> bool {
        false
    }
    /// The shell of the terminal used last.
    fn shell(&mut self, _id: Option<u32>) {}
    /// Halo is about to end: write what isn't written.
    fn close(&mut self) {}
    /// Show this file, if that is what the block is for.
    fn show(&mut self, _path: &std::path::Path, _line: usize) -> bool {
        false
    }
    /// The file on show, and the line at the top.
    fn file(&self) -> Option<(PathBuf, usize)> {
        None
    }
    /// The line of [`Self::file`] that `row` shows, when it is shown as it is.
    fn line_at(&self, _row: usize) -> Option<usize> {
        None
    }
    /// Search for `query`, or stop when it is empty.
    fn find(&mut self, _query: &str) {}
    fn find_step(&mut self, _forward: bool, _asks: &mut Vec<Ask>) {}
    fn found(&self) -> Found {
        (None, 0)
    }
    /// Columns at the left that a selection leaves out.
    fn gutter(&self) -> u16 {
        0
    }
    /// Whether dragging selects text. Otherwise a press goes to [`Block::click`].
    fn selectable(&self) -> bool {
        false
    }
}

/// The kinds there are.
pub const KINDS: [&str; 9] = [
    "files", "browse", "viewer", "git", "tasks", "board", "note", "text", "output",
];

/// The block of a kind, as [`Block::kind`] and [`Block::saved`] describe it.
pub fn open(kind: &str, saved: &str, waker: Option<Waker>) -> Option<Box<dyn Block>> {
    Some(match kind {
        "files" => Box::new(files::Files::restore(saved, waker)),
        // Markdown at its start is shown formatted.
        "viewer"
            if let Some(path) = saved
                .strip_prefix("0 ")
                .filter(|p| doc::is_page(p.as_ref())) =>
        {
            Box::new(note::Note::new(path, false, waker))
        }
        "viewer" => Box::new(viewer::Viewer::restore(saved, waker)),
        "browse" => Box::new(browse::Browse::new(saved, waker)),
        "git" => Box::new(git::Git::new(saved.into(), waker)),
        "tasks" => Box::new(tasks::Tasks::new(waker)),
        "board" => Box::new(board::Board::new(saved, waker)),
        "note" | "text" => Box::new(note::Note::new(saved, kind == "note", waker)),
        "output" => Box::new(output::Output::default()),
        _ => return None,
    })
}

/// Text colors, by what they mean. They are the terminal's own, which come from the theme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Text,
    Strong,
    Muted,
    Faint,
    Accent,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
}

impl Tone {
    fn code(self) -> &'static str {
        match self {
            Tone::Text => "39",
            Tone::Strong => "97",
            Tone::Muted => "37",
            Tone::Faint => "90",
            Tone::Accent => "94",
            Tone::Red => "91",
            Tone::Green => "32",
            Tone::Yellow => "33",
            Tone::Blue => "34",
            Tone::Magenta => "35",
            Tone::Cyan => "36",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Paint {
    pub tone: Tone,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub reverse: bool,
    /// Behind this text only, in place of what is behind the line.
    pub back: Fill,
}

impl Paint {
    pub fn bold(self) -> Self {
        Self { bold: true, ..self }
    }
}

impl From<Tone> for Paint {
    fn from(tone: Tone) -> Self {
        Self {
            tone,
            ..Self::default()
        }
    }
}

/// Text in one style, which may lead somewhere.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub paint: Paint,
    pub link: Option<String>,
}

pub fn span(text: impl Into<String>, paint: impl Into<Paint>) -> Span {
    Span {
        text: text.into(),
        paint: paint.into(),
        link: None,
    }
}

/// What is behind a line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fill {
    #[default]
    None,
    /// A line of its own kind, such as code.
    Band,
    Selected,
}

/// Cells a character takes.
pub fn width(c: char) -> usize {
    c.width().unwrap_or(0)
}

pub fn text_width(text: &str) -> usize {
    text.chars().map(width).sum()
}

/// `text` cut to `cols`, with an ellipsis when something is missing.
pub fn fit(text: &str, cols: usize) -> String {
    if text_width(text) <= cols {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 1;
    for c in text.chars() {
        used += width(c);
        if used > cols {
            break;
        }
        out.push(c);
    }
    if cols > 0 {
        out.push('…');
    }
    out
}

/// The cells a block draws into.
pub struct Canvas {
    pub rows: usize,
    pub cols: usize,
    lines: Vec<String>,
    links: Vec<LinkSpan>,
    /// The codes for [`Fill::Band`] and [`Fill::Selected`], in the colors of the theme.
    backs: [String; 2],
    /// Find matches in view, by row.
    pub found: Vec<FindMatch>,
    pub found_active: Option<usize>,
}

impl Canvas {
    fn new(rows: usize, cols: usize) -> Self {
        Self {
            rows,
            cols,
            lines: vec![String::new(); rows],
            links: Vec::new(),
            backs: [theme::POINTED, theme::PICKED].map(|part| {
                let [r, g, b] = theme::on_pane(part);
                format!(";48;2;{r};{g};{b}")
            }),
            found: Vec::new(),
            found_active: None,
        }
    }

    pub fn line(&mut self, row: usize, fill: Fill, spans: &[Span]) {
        let Some(line) = self.lines.get_mut(row) else {
            return;
        };
        line.clear();
        let back = |fill| match fill {
            Fill::None => "",
            Fill::Band => self.backs[0].as_str(),
            Fill::Selected => self.backs[1].as_str(),
        };
        let mut col = 0;
        for span in spans {
            let p = span.paint;
            line.push_str("\x1b[0");
            for (on, code) in [
                (p.bold, ";1"),
                (p.italic, ";3"),
                (p.underline, ";4"),
                (p.reverse, ";7"),
            ] {
                line.push_str(if on { code } else { "" });
            }
            line.push(';');
            line.push_str(p.tone.code());
            line.push_str(back(if p.back == Fill::None { fill } else { p.back }));
            line.push('m');
            let start = col;
            for c in span.text.chars() {
                // A file could hold escape codes: nothing but text may reach the cells.
                let c = if crate::plain::is_hidden(c) { '·' } else { c };
                let w = width(c);
                if col + w > self.cols {
                    break;
                }
                line.push(c);
                col += w;
            }
            if let Some(url) = span.link.as_ref().filter(|_| col > start) {
                self.links.push(LinkSpan {
                    row: row as u16,
                    col: start as u16,
                    len: (col - start) as u16,
                    url: url.clone(),
                });
            }
        }
        if fill != Fill::None {
            line.extend(std::iter::repeat_n(' ', self.cols - col));
        }
    }

    /// The line's text without its styles.
    #[cfg(test)]
    pub fn plain(&self, row: usize) -> String {
        let mut out = String::new();
        let mut code = false;
        for c in self.lines[row].chars() {
            match c {
                '\x1b' => code = true,
                'm' if code => code = false,
                c if !code => out.push(c),
                _ => {}
            }
        }
        out
    }
}

/// Draw `block` on its own, for tests.
#[cfg(test)]
pub fn drawn(block: &mut dyn Block, rows: usize, cols: usize) -> Vec<String> {
    let mut canvas = Canvas::new(rows, cols);
    block.draw(&mut canvas);
    (0..rows)
        .map(|r| canvas.plain(r).trim_end().to_string())
        .collect()
}

/// A block in a pane, and what is on its cells.
pub struct Held {
    pub block: Box<dyn Block>,
    pub dirty: bool,
    size: (usize, usize),
    lines: Vec<String>,
    pub links: Vec<LinkSpan>,
}

impl Held {
    pub fn new(block: Box<dyn Block>) -> Self {
        Self {
            block,
            dirty: true,
            size: (0, 0),
            lines: Vec::new(),
            links: Vec::new(),
        }
    }

    /// Bring the cells up to date. Returns the find matches in view when anything was drawn.
    pub fn paint(&mut self, shared: &PaneShared) -> Option<(Vec<FindMatch>, Option<usize>)> {
        let (cols, rows) = shared.size();
        let size = (usize::from(rows), usize::from(cols));
        if size != self.size {
            (self.size, self.dirty) = (size, true);
            self.lines.clear();
        }
        if !std::mem::take(&mut self.dirty) {
            return None;
        }
        let mut canvas = Canvas::new(size.0, size.1);
        self.block.draw(&mut canvas);
        let mut out = String::new();
        if self.lines.is_empty() {
            out.push_str("\x1b[?25l\x1b[2J");
        }
        for (i, line) in canvas.lines.iter().enumerate() {
            if self.lines.get(i) != Some(line) {
                out.push_str(&format!("\x1b[{};1H\x1b[0m\x1b[2K{line}", i + 1));
            }
        }
        self.lines = canvas.lines;
        self.links = canvas.links;
        if !out.is_empty() {
            shared.feed(out.as_bytes());
        }
        Some((canvas.found, canvas.found_active))
    }
}

/// Jobs on threads of their own, and what they send back. Without a window they run at once.
pub struct Work<T> {
    send: Sender<T>,
    done: Receiver<T>,
    waker: Option<Waker>,
}

impl<T: Send + 'static> Work<T> {
    pub fn new(waker: Option<Waker>) -> Self {
        let (send, done) = mpsc::channel();
        Self { send, done, waker }
    }

    pub fn waker(&self) -> Option<Waker> {
        self.waker.clone()
    }

    pub fn run(&self, job: impl FnOnce(&dyn Fn(T)) + Send + 'static) {
        let send = self.send.clone();
        let Some(waker) = self.waker.clone() else {
            return job(&|t| drop(send.send(t)));
        };
        let work = move || {
            job(&|t| {
                let _ = send.send(t);
                waker();
            });
        };
        let _ = std::thread::Builder::new()
            .name("halo-block".into())
            .spawn(work);
    }

    pub fn next(&self) -> Option<T> {
        self.done.try_recv().ok()
    }

    /// [`Self::next`], for when there is no frame to come back in.
    pub fn wait(&self, longest: std::time::Duration) -> Option<T> {
        self.done.recv_timeout(longest).ok()
    }
}

/// The first line to show so that `line` is in view, moving as little as possible.
pub fn keep_in_view(top: usize, line: usize, rows: usize) -> usize {
    top.min(line).max((line + 1).saturating_sub(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_cut_padded_and_kept_free_of_escape_codes() {
        let mut c = Canvas::new(2, 8);
        c.line(0, Fill::Selected, &[span("ab\x1b[2Jcdefghij", Tone::Green)]);
        assert_eq!(c.plain(0), "ab·[2Jcd");
        c.line(1, Fill::Selected, &[span("漢字", Tone::Text)]);
        assert_eq!(c.plain(1), "漢字    ");
        c.line(1, Fill::None, &[span("1234567漢", Tone::Text)]);
        assert_eq!(c.plain(1), "1234567");
        assert_eq!(fit("abcdef", 4), "abc…");
        assert_eq!(fit("abcd", 4), "abcd");
    }

    #[test]
    fn only_lines_that_changed_are_drawn_again() {
        struct Count(usize);
        impl Block for Count {
            fn kind(&self) -> &'static str {
                "count"
            }
            fn title(&self) -> String {
                String::new()
            }
            fn saved(&self) -> String {
                String::new()
            }
            fn hints(&self) -> Hints {
                Hints::default()
            }
            fn draw(&mut self, c: &mut Canvas) {
                c.line(0, Fill::None, &[span("same", Tone::Text)]);
                c.line(1, Fill::None, &[span(self.0.to_string(), Tone::Text)]);
            }
            fn key(&mut self, _: &Press, _: &mut Vec<Ask>) -> bool {
                false
            }
            fn scroll(&mut self, _: isize) {}
            fn poll(&mut self, _: bool) -> bool {
                false
            }
        }
        let shared = PaneShared::mock(3, 10);
        let mut held = Held::new(Box::new(Count(1)));
        assert!(held.paint(&shared).is_some());
        assert!(held.paint(&shared).is_none());
        let revisions = |s: &PaneShared| s.output_count();
        let before = revisions(&shared);
        held.dirty = true;
        assert!(held.paint(&shared).is_some());
        assert_eq!(
            revisions(&shared),
            before,
            "nothing changed, so nothing was drawn"
        );
        held.block = Box::new(Count(2));
        held.dirty = true;
        held.paint(&shared);
        let text = shared.with_parser(|p| p.screen().contents());
        assert_eq!(text.trim_end(), "same\n2");
        // Another size starts over.
        shared.resize(12, 4);
        assert!(held.paint(&shared).is_some());
    }

    #[test]
    fn the_view_moves_only_as_far_as_it_must() {
        assert_eq!(keep_in_view(10, 12, 5), 10);
        assert_eq!(keep_in_view(10, 8, 5), 8);
        assert_eq!(keep_in_view(10, 15, 5), 11);
    }
}
