//! Panes that aren't terminals (see [`crate::block`]), and links to files in output.

use std::path::{Path, PathBuf};

use rune::{Drag, Key, KeyEvent, Phase, Tx};

use super::screen::open_in_editor;
use super::{PickerKind, State};
use crate::block::doc::is_page;
use crate::block::paths::{self, Guess};
use crate::block::project::{self, Listing};
use crate::block::{self, Ask, Held, Move, Page, Press, Work};
use crate::hints::Hints;
use crate::terminal::links::row_chars;
use crate::terminal::pty::PaneShared;
use crate::terminal::{Pane, mouse};
use crate::theme;
use crate::tiling::{PaneId, Side};

/// The element key of what a pane's page scrolls in.
pub fn page_key(id: PaneId) -> String {
    format!("page-{id}")
}

/// The element key of the field a pane is written in with.
pub fn write_key(id: PaneId) -> String {
    format!("write-{id}")
}

/// Share of the stage the files pane takes.
pub(super) const FILES_SHARE: f32 = 0.2;
/// Files the list shows at once.
const LISTED: usize = 100;

/// A path in a pane's output that leads to a file.
#[derive(Clone, Debug, PartialEq)]
pub struct FileLink {
    pub pane: PaneId,
    pub row: u16,
    pub col: u16,
    pub len: u16,
    pub path: PathBuf,
    /// 0 when it names no line.
    pub line: usize,
}

/// What comes back from the disk.
enum Answer {
    Link(Option<FileLink>),
    Project(Listing),
}

/// Questions to the disk, and what is known so far.
#[derive(Default)]
pub struct Lookups {
    work: Option<Work<Answer>>,
    /// The path under the pointer that was asked about: its pane, row and text.
    asked: Option<(PaneId, u16, Guess)>,
    busy: bool,
    pub link: Option<FileLink>,
    /// The files listed for opening one by name.
    project: Option<Listing>,
}

fn pane_writes(pane: &Pane) -> bool {
    pane.block.as_ref().is_some_and(|h| h.block.writes())
}

/// A block that hasn't been opened, as there is no window yet.
struct Waiting(String, String);

impl block::Block for Waiting {
    fn kind(&self) -> &'static str {
        // Only the kinds there are get this far.
        block::KINDS
            .iter()
            .find(|k| **k == self.0)
            .copied()
            .unwrap_or("viewer")
    }
    fn title(&self) -> String {
        String::new()
    }
    fn saved(&self) -> String {
        self.1.clone()
    }
    fn hints(&self) -> Hints {
        Hints::default()
    }
    fn draw(&mut self, _: &mut block::Canvas) {}
    fn key(&mut self, _: &Press, _: &mut Vec<Ask>) -> bool {
        false
    }
    fn scroll(&mut self, _: isize) {}
    fn poll(&mut self, _: bool) -> bool {
        false
    }
}

/// A pane's block as the session file has it, to be opened by [`State::open_waiting`].
pub(super) fn waiting(kind: &str, saved: &str) -> Option<Held> {
    block::KINDS
        .contains(&kind)
        .then(|| Held::new(Box::new(Waiting(kind.into(), saved.into()))))
}

/// Move the page of a block.
fn shift_page(id: PaneId, to: Move, tx: &mut Tx) {
    let page = page_key(id);
    let line = f64::from(theme::kit().ty.body.line_height);
    match to {
        Move::Lines(n) => tx.scroll_by_f64(page, None, Some(f64::from(n) * line)),
        Move::Sideways(n) => tx.scroll_by_f64(page, Some(f64::from(n) * line), None),
        Move::Pages(n) => tx.scroll_page(page, n),
        Move::Start => tx.scroll_to_y(page, 0.0),
        Move::End => tx.scroll_to_bottom(page),
        Move::Show(key) => tx.scroll_into_view_in(page, key),
    }
}

impl State {
    /// Open the blocks a session brought back.
    pub(super) fn open_waiting(&mut self) {
        let waker = self.waker.clone();
        for pane in self.all_panes() {
            if let Some(held) = &mut pane.block
                && let Some(b) = block::open(held.block.kind(), &held.block.saved(), waker.clone())
            {
                *held = Held::new(b);
            }
        }
    }

    /// The terminal used last in this workspace, or any other one in it.
    pub fn terminal(&self) -> Option<&Pane> {
        let w = self.ws()?;
        let shell = |id: &PaneId| w.panes.get(id).filter(|p| p.block.is_none());
        self.last_terminal
            .as_ref()
            .and_then(shell)
            .or_else(|| w.tree.pane_ids().iter().find_map(shell))
    }

    /// The terminal whose place the footer tells: the one in use, or else the one used last.
    pub fn here(&self) -> Option<&Pane> {
        let active = self.active_pane().filter(|p| p.block.is_none());
        active.or_else(|| self.terminal())
    }

    /// Remember the active pane if it is a terminal.
    pub(super) fn note_terminal(&mut self) {
        if let Some(p) = self.active_pane().filter(|p| p.block.is_none()) {
            self.last_terminal = Some(p.id);
        }
    }

    pub(super) fn block_pane(&mut self, kind: &str, saved: &str) -> Option<Pane> {
        let held = Held::new(block::open(kind, saved, self.waker.clone())?);
        let cwd = self.terminal().map_or_else(String::new, Pane::current_dir);
        let mut pane = Pane::new(self.alloc(), PaneShared::mock(24, 80), kind, cwd);
        pane.block = Some(held);
        Some(pane)
    }

    /// The pane of a kind in this workspace, or one that floats or is parked.
    fn find_block(&self, kind: &str) -> Option<PaneId> {
        let is = |p: &&Pane| p.block.as_ref().is_some_and(|h| h.block.kind() == kind);
        let away = self.float.iter().map(|f| &f.pane).chain(&self.parked);
        let mut all = self.ws()?.panes.values().chain(away);
        all.find(is).map(|p| p.id)
    }

    /// Open the files pane, go to it, or close it when it has the keys already.
    pub fn toggle_files(&mut self, tx: &mut Tx) {
        self.note_terminal();
        match self.find_block("files") {
            Some(id) if self.active_pane().is_some_and(|p| p.id == id) => {
                self.leave_block();
                self.close_pane(id);
            }
            _ => self.open_files("", true, tx),
        }
        self.commit_layout(tx);
    }

    /// Open the pane of a kind beside the terminal, go to it, or close it when it has the keys.
    pub fn toggle_block(&mut self, kind: &str, tx: &mut Tx) {
        self.note_terminal();
        match self.find_block(kind) {
            Some(id) if self.active_pane().is_some_and(|p| p.id == id) => {
                self.leave_block();
                self.close_pane(id);
            }
            Some(id) => self.go_to_pane(id, tx),
            None => {
                let saved = if kind == "note" {
                    match self.note_path() {
                        Some(path) => path,
                        None => return self.set_toast("notes need a place to be saved"),
                    }
                } else {
                    self.terminal().map(Pane::current_dir).unwrap_or_default()
                };
                let Some(pane) = self.block_pane(kind, &saved) else {
                    return;
                };
                let (id, beside) = (pane.id, self.terminal().map(|p| p.id));
                self.attach(pane, beside, Side::Right);
                self.focus_pane(id);
            }
        }
        self.commit_layout(tx);
    }

    /// Show what the command on `line` of the active pane printed as a table, or the latest one.
    /// From the table itself, close it.
    pub(super) fn show_output(&mut self, line: Option<usize>, tx: &mut Tx) {
        self.note_terminal();
        let open = self.find_block("output");
        if let Some(id) = open
            && self.active_pane().is_some_and(|p| p.id == id)
        {
            self.leave_block();
            self.close_pane(id);
            return self.commit_layout(tx);
        }
        let Some(pane) = self.terminal() else { return };
        let beside = pane.id;
        let read = pane.shared.with_parser(|p| {
            let command = p.callbacks().command_at(line)?;
            let text = p
                .screen()
                .lines(command.start..command.end.unwrap_or(usize::MAX));
            Some((command, text))
        });
        let Some((command, text)) = read else {
            return self.set_toast("no command here: the shell has to report them");
        };
        let Some(report) = block::lens::read(&command.text, &text) else {
            return self.set_toast(format!(
                "no table for {}",
                super::commands::short(&command.text)
            ));
        };
        let folder = command.cwd.clone().unwrap_or_else(|| pane.current_dir());
        let held = Held::new(Box::new(block::output::Output::new(
            command.text,
            folder,
            text,
            report,
        )));
        let id = match open {
            Some(id) => id,
            None => {
                let Some(pane) = self.block_pane("output", "") else {
                    return;
                };
                let id = pane.id;
                self.attach(pane, Some(beside), Side::Right);
                id
            }
        };
        if let Some(pane) = self.pane_mut(id) {
            pane.block = Some(held);
        }
        self.focus_pane(id);
        self.commit_layout(tx);
    }

    /// The file of this workspace's note. It keeps its name when the workspace gets another.
    pub(super) fn note_path(&mut self) -> Option<String> {
        let folder = block::note::folder(&self.session_path()?);
        let taken: Vec<&str> = self
            .workspaces
            .iter()
            .filter_map(|w| w.note.as_deref())
            .collect();
        let w = self.ws()?;
        let name = w
            .note
            .clone()
            .unwrap_or_else(|| block::note::name_for(&w.name, &taken));
        self.ws_mut()?.note = Some(name.clone());
        Some(folder.join(name).to_string_lossy().into_owned())
    }

    /// Open the files pane, following the terminal, or pinned to `folder` if that isn't empty.
    pub fn open_files(&mut self, folder: &str, focus: bool, tx: &mut Tx) {
        self.note_terminal();
        let id = match self.find_block("files") {
            Some(id) => {
                if let Some(held) = self.pane_mut(id).and_then(|p| p.block.as_mut())
                    && !folder.is_empty()
                {
                    held.block.show(Path::new(folder), 0);
                    held.dirty = true;
                }
                id
            }
            None => {
                let Some(pane) = self.block_pane("files", folder) else {
                    return;
                };
                let (id, split) = (pane.id, self.alloc_node());
                let Some(w) = self.ws_mut() else { return };
                w.zoomed = None;
                w.tree.insert_at_edge(Side::Left, id, split, FILES_SHARE);
                w.panes.insert(id, pane);
                self.follow_terminal();
                id
            }
        };
        if focus {
            self.go_to_pane(id, tx);
        }
        self.commit_layout(tx);
    }

    /// Show a file in this workspace's viewer. Markdown is formatted, unless a line is asked for.
    pub fn view_file(&mut self, path: &Path, line: usize, focus: bool, tx: &mut Tx) {
        self.note_terminal();
        let from = self.active_pane().map(|p| p.id);
        let kind = if line == 0 && is_page(path) {
            "text"
        } else {
            "viewer"
        };
        let open = self
            .find_block("viewer")
            .or_else(|| self.find_block("text"));
        let id = match open {
            Some(id) => id,
            None => {
                let Some(pane) = self.block_pane(kind, "0 ") else {
                    return;
                };
                let id = pane.id;
                let beside = self.terminal().map(|p| p.id);
                self.attach(pane, beside, Side::Right);
                id
            }
        };
        if self.find == Some(id) {
            self.close_find();
        }
        let waker = self.waker.clone();
        if let Some(pane) = self.pane_mut(id)
            && let Some(held) = &mut pane.block
        {
            let same = held.block.kind() == kind;
            if !(same && held.block.show(path, line)) {
                // What was written in the last one is saved first.
                held.block.close();
                let saved = path.to_string_lossy();
                let saved = if kind == "text" { &*saved } else { "1 " };
                if let Some(mut new) = block::open(kind, saved, waker) {
                    new.show(path, line);
                    *held = Held::new(new);
                    (pane.shell, pane.name) = (kind.into(), pane.name.take());
                }
            }
            if let Some(held) = &mut pane.block {
                held.dirty = true;
            }
        }
        if let Some(w) = self.ws_mut().filter(|w| w.zoomed.is_some_and(|z| z != id)) {
            w.zoomed = None;
        }
        self.focus_pane(if focus { id } else { from.unwrap_or(id) });
        self.commit_layout(tx);
    }

    fn edit_file(&mut self, path: &Path, line: usize) {
        if let Err(e) = open_in_editor(&self.config.editor, path, line) {
            self.set_toast(format!("could not open the editor: {e}"));
        }
    }

    /// Open a file somebody pointed at: in the editor, if there is one, or else here.
    pub fn open_file(&mut self, path: &Path, line: usize, tx: &mut Tx) {
        if self.config.editor.trim().is_empty() {
            self.view_file(path, line, true, tx);
        } else {
            self.edit_file(path, line.max(1));
        }
    }

    /// Give the keys back to the terminal used last.
    fn leave_block(&mut self) {
        if let Some(id) = self.terminal().map(|p| p.id) {
            self.focus_pane(id);
        }
    }

    /// Show a folder in the files pane, for scenes: their terminals are in made up ones.
    pub(super) fn follow_folder(&mut self, folder: &Path, tx: &mut Tx) {
        for pane in self.all_panes() {
            pane.cwd = folder.to_string_lossy().into_owned();
        }
        self.poll_blocks(tx);
    }

    pub(super) fn follow_terminal(&mut self) -> bool {
        if !self
            .ws()
            .is_some_and(|w| w.panes.values().any(|p| p.block.is_some()))
        {
            return false;
        }
        let Some(pane) = self.terminal() else {
            return false;
        };
        let (folder, shell) = (pane.current_dir(), pane.shared.process_id());
        if paths::is_remote(&folder) {
            return false;
        }
        let mut any = false;
        for held in self.ws_mut().into_iter().flat_map(|w| w.panes.values_mut()) {
            if let Some(held) = &mut held.block {
                held.block.shell(shell);
                if held.block.follow(&folder) {
                    (held.dirty, any) = (true, true);
                }
            }
        }
        any
    }

    /// Take in what blocks and lookups read in the background.
    pub(super) fn poll_blocks(&mut self, tx: &mut Tx) -> bool {
        self.note_terminal();
        let mut changed = self.follow_terminal();
        let shown: Vec<PaneId> = self.shown_panes().map(|p| p.id).collect();
        let mut git = false;
        let mut moves = Vec::new();
        for pane in self.all_panes() {
            let Some(held) = &mut pane.block else {
                continue;
            };
            if held.block.poll(shown.contains(&pane.id)) {
                (held.dirty, changed) = (true, true);
                git |= held.block.kind() == "git";
            }
            moves.extend(held.block.shift().map(|to| (pane.id, to)));
        }
        for (id, to) in moves {
            shift_page(id, to, tx);
        }
        if git {
            self.branch_changed(None);
        }
        while let Some(answer) = self.lookups.work.as_ref().and_then(Work::next) {
            changed = true;
            match answer {
                Answer::Link(link) => {
                    self.lookups.busy = false;
                    let asked = self.lookups.asked.as_ref().map(|(p, row, _)| (*p, *row));
                    self.lookups.link = link.filter(|l| asked == Some((l.pane, l.row)));
                }
                Answer::Project(listing) => {
                    self.lookups.project = Some(listing);
                    if self
                        .picker
                        .as_ref()
                        .is_some_and(|p| p.kind == PickerKind::Files)
                    {
                        self.recompute_picker();
                    }
                }
            }
        }
        if changed {
            self.sync_visible();
            // A file that just came in may be one to write in.
            self.focus_writing(tx);
            tx.instant();
        }
        changed
    }

    // ── Keys and pointer ────────────────────────────────────────────────────

    /// The mouse on a file or folder of the files pane.
    pub fn files_press(&mut self, id: PaneId, path: &Path, drag: &Drag, tx: &mut Tx) {
        if drag.phase != Phase::Down {
            return;
        }
        self.focus_pane(id);
        self.with_block(id, tx, |b, asks| {
            let row = match b.page() {
                Some(Page::Tree(files)) => files.row_of(path),
                _ => None,
            };
            if let Some(row) = row {
                b.click(row, 0, drag.clicks, asks);
            }
            true
        });
        self.commit_layout(tx);
    }

    /// Do something with the active block, and then what it asks for.
    pub(super) fn with_block(
        &mut self,
        id: PaneId,
        tx: &mut Tx,
        f: impl FnOnce(&mut dyn block::Block, &mut Vec<Ask>) -> bool,
    ) -> bool {
        let mut asks = Vec::new();
        let Some(held) = self.pane_mut(id).and_then(|p| p.block.as_mut()) else {
            return false;
        };
        let done = f(held.block.as_mut(), &mut asks);
        asks.extend(held.block.shift().map(Ask::Scroll));
        held.dirty = true;
        for ask in asks {
            match ask {
                Ask::View { path, line, focus } => self.view_file(&path, line, focus, tx),
                Ask::Edit { path, line } => self.edit_file(&path, line),
                Ask::TypePath(path) => self.type_path(&path, tx),
                Ask::Copy(text) => {
                    self.set_toast(format!("copied {text}"));
                    tx.copy(text);
                }
                Ask::Say(text) => self.set_toast(text),
                Ask::Find => self.open_find(tx),
                Ask::Paste => self.paste_clipboard(tx),
                Ask::Tidy => {
                    if self.config.tidy_files
                        && let Some(held) = self.pane_mut(id).and_then(|p| p.block.as_mut())
                    {
                        held.block.tidy();
                    }
                }
                Ask::Scroll(to) => shift_page(id, to, tx),
                ask @ (Ask::Clip(_)
                | Ask::Name(..)
                | Ask::Delete(_)
                | Ask::System(_)
                | Ask::Reveal(_)
                | Ask::Terminal(_)
                | Ask::Workspace(_)
                | Ask::TerminalBeside(_)) => self.browse_ask(id, ask, tx),
                Ask::Leave => {
                    self.leave_block();
                    self.commit_layout(tx);
                }
                Ask::Close => {
                    self.leave_block();
                    self.close_pane(id);
                    self.commit_layout(tx);
                }
            }
        }
        self.sync_visible();
        tx.instant();
        done
    }

    /// The text the keys are going into, if the active pane has one and nothing is in front.
    pub fn writing(&self) -> Option<PaneId> {
        let pane = self.active_pane()?;
        (pane_writes(pane) && !self.overlaid()).then_some(pane.id)
    }

    pub fn writes_in(&self, id: PaneId) -> bool {
        self.writing() == Some(id)
    }

    /// Give the keys to the text of the active pane, or take them from one that isn't it.
    pub(super) fn focus_writing(&mut self, tx: &mut Tx) {
        let now = self.writing();
        if now == self.write_wanted {
            return;
        }
        self.write_wanted = now;
        match now {
            Some(id) => tx.focus(write_key(id), false),
            None if self.write_focus.is_some() && !self.overlaid() => tx.blur(),
            None => {}
        }
    }

    /// The field of a pane got the keys, or lost them.
    pub fn write_focus(&mut self, id: PaneId, on: bool, tx: &mut Tx) {
        if on {
            self.write_focus = Some(id);
            // A press on the search of an explorer starts it.
            let held = self.pane_mut(id).and_then(|p| p.block.as_mut());
            if let Some(b) = held.and_then(|h| h.block.browser()) {
                b.typing = true;
                self.write_wanted = Some(id);
            }
            if self.active_pane().is_none_or(|p| p.id != id) {
                self.focus_pane(id);
                self.commit_layout(tx);
            }
        } else if self.write_focus == Some(id) {
            self.write_focus = None;
            // A press beside the text doesn't take the keys from it.
            if self.window_focused && self.writes_in(id) {
                tx.focus(write_key(id), false);
            }
        }
    }

    /// The text a pane is written in.
    pub fn write_field(&mut self, id: PaneId) -> Option<&mut rune::TextEdit> {
        self.pane_mut(id)?.block.as_mut()?.block.field()
    }

    /// The text of a pane was changed by its field.
    pub fn written(&mut self, id: PaneId, tx: &mut Tx) {
        self.with_block(id, tx, |b, asks| {
            b.written(asks);
            true
        });
    }

    /// Write at this place in the text. With `inside`, on the line after the one it is in.
    pub fn write_at(&mut self, id: PaneId, at: usize, inside: bool, tx: &mut Tx) {
        if let Some(e) = self.write_field(id) {
            let at = at.min(e.text.len());
            let next = e.text[at..].find('\n').filter(|_| inside);
            e.set_caret(at + next.map_or(0, |i| i + 1));
        }
        self.focus_pane(id);
        self.commit_layout(tx);
    }

    /// A press in the text of a pane. `true` when it did something other than move the cursor.
    pub fn write_press(
        &mut self,
        id: PaneId,
        at: Option<usize>,
        mods: rune::Mods,
        tx: &mut Tx,
    ) -> bool {
        let Some(held) = self.pane(id).and_then(|p| p.block.as_ref()) else {
            return false;
        };
        let Some(block::Page::Write(w)) = held.block.page() else {
            return false;
        };
        let (Some(at), Some(dress)) = (at, w.dress) else {
            return false;
        };
        if mods.ctrl || mods.cmd {
            let link = dress.links.iter().find(|(r, _)| r.contains(&at));
            if let Some((_, url)) = link {
                self.follow_page_link(id, url, tx);
                return true;
            }
            return false;
        }
        // A box that is shown as one. Where the cursor is, there is only text.
        let (from, to) = w.edit.range();
        let shown = |s: &&block::dress::Sign| {
            !s.shown.is_empty() && !(s.of.start <= to && from <= s.of.end) && s.range.contains(&at)
        };
        let Some(sign) = dress.signs.iter().find(shown) else {
            return false;
        };
        let Some((mark, _)) = dress.boxes.iter().find(|(m, _)| sign.range.contains(m)) else {
            return false;
        };
        self.tick(id, *mark, tx);
        true
    }

    /// Give a diagram of a page the whole pane.
    pub fn show_diagram(&mut self, id: PaneId, source: &str, tx: &mut Tx) {
        self.focus_pane(id);
        self.with_block(id, tx, |b, _| {
            if let Some(doc) = b.doc() {
                doc.show_diagram(source);
            }
            true
        });
        self.commit_layout(tx);
    }

    /// Put the Markdown of the active pane in order.
    pub(super) fn tidy_text(&mut self, tx: &mut Tx) {
        let Some(id) = self.active_pane().map(|p| p.id) else {
            return;
        };
        let is_text = self
            .pane(id)
            .and_then(|p| p.block.as_ref())
            .is_some_and(|h| matches!(h.block.kind(), "note" | "text"));
        if !is_text {
            return self.set_toast("only notes and Markdown files can be tidied up");
        }
        let tidied = self.with_block(id, tx, |b, _| b.tidy());
        self.set_toast(if tidied { "tidied up" } else { "it is tidy" });
    }

    /// A key for the active pane, if it is a block. Every key ends here, as none is to be typed
    /// into a block by accident, except those for the text that is being written.
    pub(super) fn block_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(pane) = self.active_pane_mut().filter(|p| p.block.is_some()) else {
            return false;
        };
        let id = pane.id;
        if pane.view.clear_selection() {
            pane.view.mark_dirty();
        }
        let m = ev.mods;
        let ctrl = m.ctrl || m.cmd;
        // With Ctrl, a character is a command to Rune. Blocks go by what it is on its own.
        let key = match &ev.key {
            Key::Command(c) => Key::Text(c.to_string()),
            key => key.clone(),
        };
        let press = Press {
            key: &key,
            ctrl,
            alt: m.alt,
            shift: m.shift,
        };
        let writing = pane_writes(pane);
        let done = self.with_block(id, tx, |b, asks| b.key(&press, asks));
        self.focus_writing(tx);
        done || !writing
    }

    /// Text pasted or composed into the active pane, if it is a block.
    pub(super) fn block_text(&mut self, text: &str, tx: &mut Tx) -> bool {
        let Some(id) = self
            .active_pane()
            .filter(|p| p.block.is_some())
            .map(|p| p.id)
        else {
            return false;
        };
        self.with_block(id, tx, |b, _| {
            b.text(text);
            true
        })
    }

    pub(super) fn block_scroll(&mut self, id: PaneId, lines: isize, tx: &mut Tx) {
        if let Some(pane) = self.pane_mut(id)
            && pane.view.clear_selection()
        {
            pane.view.mark_dirty();
        }
        self.with_block(id, tx, |b, _| {
            b.scroll(lines);
            true
        });
    }

    /// A press on a block that has no text to select. `false` lets it start a selection.
    pub(super) fn block_drag(&mut self, id: PaneId, drag: &rune::Drag, tx: &mut Tx) -> bool {
        let ch = self.cell_h.max(1.0);
        match self.pane(id).and_then(|p| p.block.as_ref()) {
            Some(held) if !held.block.selectable() => {}
            _ => return false,
        }
        let row = (drag.y / ch).max(0.0) as usize;
        let col = (drag.x / self.cell_w.max(1.0)).max(0.0) as usize;
        if drag.phase == rune::Phase::Down {
            self.focus_pane(id);
            let clicks = drag.clicks;
            self.with_block(id, tx, |b, asks| {
                b.click(row, col, clicks, asks);
                true
            });
        } else {
            self.with_block(id, tx, |b, _| {
                b.drag(row, col, drag.phase == rune::Phase::Up);
                true
            });
        }
        true
    }

    /// Show the active block the other way, see [`block::Block::modes`].
    pub fn set_block_mode(&mut self, id: PaneId, second: bool, tx: &mut Tx) {
        self.with_block(id, tx, |b, asks| {
            b.set_mode(second, asks);
            true
        });
        self.commit_layout(tx);
    }

    /// A box in a page was pressed.
    pub fn tick(&mut self, id: PaneId, mark: usize, tx: &mut Tx) {
        self.focus_pane(id);
        self.with_block(id, tx, |b, _| {
            b.tick(mark);
            true
        });
    }

    /// A link in a page was pressed.
    pub fn follow_page_link(&mut self, id: PaneId, url: &str, tx: &mut Tx) {
        self.focus_pane(id);
        if is_address(url) {
            if tx.open_url(url).is_err() {
                self.set_toast(format!("{url} can't be opened"));
            }
            return;
        }
        let file = self.pane(id).and_then(|p| p.block.as_ref()?.block.file());
        if let Some((file, _)) = file {
            self.follow_relative(&file, url, tx);
        }
    }

    /// Start the block's own search, if it has one instead of the find bar.
    pub(super) fn block_search(&mut self, tx: &mut Tx) -> bool {
        // Text that is written is searched while it is read.
        if let Some(pane) = self.active_pane()
            && let Some(held) = &pane.block
            && held.block.modes().is_some()
            && !held.block.selectable()
        {
            self.set_block_mode(pane.id, false, tx);
            return false;
        }
        let own = |p: &&Pane| p.block.as_ref().is_some_and(|h| !h.block.selectable());
        let Some(id) = self.active_pane().filter(own).map(|p| p.id) else {
            return false;
        };
        let press = Press {
            key: &Key::Text("/".into()),
            ctrl: false,
            alt: false,
            shift: false,
        };
        self.with_block(id, tx, |b, asks| b.key(&press, asks))
    }

    /// The keys of the active block, if there is one.
    pub fn block_hints(&self) -> Option<Hints> {
        self.active_pane()?.block.as_ref().map(|h| h.block.hints())
    }

    /// Put a path at the prompt of the terminal used last, and go there.
    fn type_path(&mut self, path: &Path, tx: &mut Tx) {
        let Some(pane) = self.terminal() else {
            return self.set_toast("no terminal here");
        };
        let folder = paths::clean(Path::new(&pane.current_dir()));
        let Some(text) = paths::typed(path, &folder, &pane.shell) else {
            return self.set_toast("that name can't be typed safely");
        };
        let id = pane.id;
        self.focus_pane(id);
        if let Some(pane) = self.active_pane_mut() {
            pane.write(text.as_bytes());
        }
        self.commit_layout(tx);
    }

    // ── Links to files ──────────────────────────────────────────────────────

    fn lookups_work(&mut self) -> &Work<Answer> {
        let waker = self.waker.clone();
        self.lookups.work.get_or_insert_with(|| Work::new(waker))
    }

    /// The pointer is over a cell: find out whether a path to a file is there. The disk is asked
    /// in the background, one question at a time.
    pub(super) fn look_for_file(&mut self, id: PaneId, x: f32, y: f32, tx: &mut Tx) -> bool {
        let (cw, ch) = (self.cell_w.max(1.0), self.cell_h.max(1.0));
        let Some(pane) = self.pane(id).filter(|p| p.block.is_none()) else {
            return false;
        };
        let (col, row) = mouse::cell_at(x, y, cw, ch, pane.view.cols(), pane.view.rows());
        if self
            .lookups
            .link
            .as_ref()
            .is_some_and(|l| l.contains(id, row, col))
        {
            return false;
        }
        let (chars, starts, ends) = pane.shared.with_parser(|p| row_chars(p.screen(), row));
        let at = ends.iter().position(|e| *e >= col);
        let guesses = at.map(|at| paths::guesses(&chars, at)).unwrap_or_default();
        let asked = guesses.first().map(|g| (id, row, g.clone()));
        let changed = self.lookups.link.take().is_some();
        if changed {
            tx.instant();
        }
        if self.lookups.busy || asked == self.lookups.asked {
            return changed;
        }
        self.lookups.asked = asked;
        if guesses.is_empty() {
            return changed;
        }
        self.lookups.busy = true;
        let folder = self.pane(id).map(Pane::current_dir).unwrap_or_default();
        let folder = PathBuf::from(folder);
        self.lookups_work().run(move |send| {
            let link = guesses.iter().find_map(|g| {
                let (col, end) = (starts[g.start], ends[g.end - 1]);
                let path = paths::find(&g.path, &folder)?;
                Some(FileLink {
                    pane: id,
                    row,
                    col,
                    len: end - col + 1,
                    path,
                    line: g.line,
                })
            });
            send(Answer::Link(link));
        });
        // Without a window the answer is there already.
        self.waker.is_none() && self.poll_blocks(tx) || changed
    }

    /// What a pane shows changed, or the pointer left it.
    pub(super) fn forget_file_link(&mut self, id: PaneId) -> bool {
        self.lookups.asked.take_if(|(p, ..)| *p == id);
        self.lookups.link.take_if(|l| l.pane == id).is_some()
    }

    /// The text under the link found last changed: it leads nowhere now.
    pub(super) fn recheck_file_link(&mut self) -> bool {
        let Some((id, row, guess)) = &self.lookups.asked else {
            return false;
        };
        let still = self.pane(*id).is_some_and(|pane| {
            let (chars, ..) = pane.shared.with_parser(|p| row_chars(p.screen(), *row));
            paths::guesses(&chars, guess.start).first() == Some(guess)
        });
        let id = *id;
        !still && self.forget_file_link(id)
    }

    /// Follow the link to a file at a cell. In a block it is written without a scheme.
    pub(super) fn follow_file_link(&mut self, id: PaneId, col: u16, row: u16, tx: &mut Tx) -> bool {
        if let Some(l) = self
            .lookups
            .link
            .clone()
            .filter(|l| l.contains(id, row, col))
        {
            self.open_file(&l.path, l.line, tx);
            return true;
        }
        let Some(pane) = self.pane(id) else {
            return false;
        };
        let Some(file) = pane.block.as_ref().and_then(|h| h.block.file()) else {
            return false;
        };
        let Some(link) = pane.view.links.iter().find(|l| l.contains(row, col)) else {
            return false;
        };
        if is_address(&link.url) {
            return false;
        }
        let url = link.url.clone();
        self.follow_relative(&file.0, &url, tx);
        true
    }

    /// Follow a link without a scheme that is written in `file`.
    fn follow_relative(&mut self, file: &Path, url: &str, tx: &mut Tx) {
        let name = url.split(['#', '?']).next().unwrap_or_default();
        let decoded = crate::terminal::osc::percent_decode(name);
        if name.is_empty() || paths::is_remote(name) || paths::is_remote(&decoded) {
            return;
        }
        let folder = file.parent().unwrap_or(file);
        let as_written = paths::clean(&folder.join(name));
        let path = if as_written.exists() {
            as_written
        } else {
            paths::clean(&folder.join(decoded))
        };
        self.view_file(&path, 0, true, tx);
    }

    /// Where Ctrl+Click leads, for the status bar.
    pub fn hovered_file(&self) -> Option<String> {
        let l = self.lookups.link.as_ref()?;
        let name = crate::terminal::short_cwd(&l.path.to_string_lossy());
        Some(if l.line > 0 {
            format!("{name}:{}", l.line)
        } else {
            name
        })
    }

    // ── Opening by name ─────────────────────────────────────────────────────

    /// List the project's files again, and pick one.
    pub fn open_file_picker(&mut self, tx: &mut Tx) {
        self.note_terminal();
        let folder = self.terminal().map(Pane::current_dir).unwrap_or_default();
        self.list_files_of(Path::new(&folder), tx);
    }

    pub(super) fn list_files_of(&mut self, folder: &Path, tx: &mut Tx) {
        let folder = folder.to_path_buf();
        // Another project's list is of no use while this one is read.
        self.lookups
            .project
            .take_if(|p| !folder.starts_with(&p.root));
        self.lookups_work()
            .run(move |send| send(Answer::Project(project::list(&folder))));
        self.open_picker(PickerKind::Files, tx);
        self.poll_blocks(tx);
    }

    /// The files matching `query`, which may end in `:line`.
    pub(super) fn file_items(&self, query: &str) -> Vec<super::picker::PickItem> {
        let Some(project) = &self.lookups.project else {
            return Vec::new();
        };
        let files = project::rank(&project.files, split_line(query).0, LISTED);
        files
            .into_iter()
            .map(|f| {
                let (folder, name) = f.rsplit_once('/').unwrap_or(("", f));
                super::picker::PickItem {
                    id: project.root.join(f).to_string_lossy().into_owned(),
                    label: name.into(),
                    detail: folder.into(),
                    tag: String::new(),
                }
            })
            .collect()
    }

    pub(super) fn open_picked(&mut self, path: &str, query: &str, editor: bool, tx: &mut Tx) {
        let (path, line) = (Path::new(path), split_line(query).1);
        if editor {
            self.edit_file(path, line.max(1));
        } else {
            self.view_file(path, line, true, tx);
        }
    }

    /// Whether the files are still being listed.
    pub fn listing_files(&self) -> bool {
        self.lookups.project.is_none()
    }

    pub(super) fn is_terminal(&self, id: PaneId) -> bool {
        self.pane(id).is_some_and(|p| p.block.is_none())
    }
}

impl FileLink {
    fn contains(&self, pane: PaneId, row: u16, col: u16) -> bool {
        self.pane == pane && self.row == row && (self.col..self.col + self.len).contains(&col)
    }
}

/// `name:12` as the name and the line.
fn split_line(query: &str) -> (&str, usize) {
    match query.rsplit_once(':') {
        Some((name, line)) if line.bytes().all(|b| b.is_ascii_digit()) => {
            (name, line.parse().unwrap_or(0))
        }
        _ => (query, 0),
    }
}

/// Whether a link goes to the web or mail rather than to a file.
fn is_address(url: &str) -> bool {
    url.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1 && scheme.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::project::tests::Sample;
    use crate::tiling::SplitDir;

    /// One workspace with a terminal in a sample project.
    fn state(name: &str) -> (State, Sample, PaneId) {
        let p = Sample::new(name).with_git();
        let mut s = State::demo_showcase();
        s.workspaces.truncate(1);
        let id = s.active_pane().unwrap().id;
        let cwd = p.0.to_string_lossy().into_owned();
        s.pane_mut(id)
            .unwrap()
            .shared
            .feed(format!("\x1b[2J\x1b[H\x1b]9;9;{cwd}\x07").as_bytes());
        (s, p, id)
    }

    fn key(s: &mut State, key: Key, tx: &mut Tx) {
        super::super::on_key_capture(
            s,
            &KeyEvent {
                key,
                mods: Default::default(),
            },
            tx,
        );
        s.poll_blocks(tx);
    }

    /// Something about the files pane, which is the active one.
    fn tree<T>(s: &State, f: impl Fn(&block::files::Files) -> T) -> T {
        let held = s.active_pane().unwrap().block.as_ref().unwrap();
        match held.block.page() {
            Some(Page::Tree(files)) => f(files),
            _ => panic!("no files pane"),
        }
    }

    fn screen(s: &State) -> String {
        s.active_pane()
            .unwrap()
            .shared
            .with_parser(|p| p.screen().contents())
    }

    #[test]
    fn the_files_pane_opens_at_the_edge_and_shows_files_beside_the_terminal() {
        let (mut s, p, shell) = state("blocks");
        let tx = &mut Tx::default();
        let before = s.ws().unwrap().tree.leaf_count();
        s.toggle_files(tx);
        s.poll_blocks(tx);
        let files = s.active_pane().unwrap().id;
        let w = s.ws().unwrap();
        assert_eq!(w.tree.pane_ids()[0], files);
        assert_eq!(w.tree.leaf_count(), before + 1);
        assert_eq!(tree(&s, |f| f.row(0).unwrap().name.clone()), "src");
        // Splitting a terminal leaves the files pane as narrow as it was.
        let wide = |s: &State| {
            s.ws()
                .unwrap()
                .tree
                .tiles()
                .panes
                .iter()
                .find(|(id, _)| *id == files)
                .unwrap()
                .1[2]
        };
        assert_eq!(wide(&s), FILES_SHARE);
        s.split_pane(shell, SplitDir::Right, None);
        assert_eq!(wide(&s), FILES_SHARE);
        s.focus_pane(files);

        for k in [Key::End, Key::Text(" ".into())] {
            key(&mut s, k, tx);
        }
        assert_eq!(
            s.active_pane().unwrap().id,
            files,
            "a preview keeps the keys here"
        );
        key(&mut s, Key::Enter, tx);
        let viewer = s.active_pane().unwrap();
        assert!(viewer.title().contains("README.md"), "{}", viewer.title());
        // The one viewer is used again.
        let count = s.ws().unwrap().panes.len();
        s.view_file(&p.0.join("src/main.rs"), 2, true, tx);
        s.poll_blocks(tx);
        assert_eq!(s.ws().unwrap().panes.len(), count);
        assert!(screen(&s).contains("  2      println!"), "{}", screen(&s));
        // Closed with a key, and the terminal has the keys again.
        key(&mut s, Key::Text("q".into()), tx);
        assert_eq!(s.ws().unwrap().panes.len(), count - 1);
        assert!(s.active_pane().unwrap().block.is_none());
        s.toggle_files(tx);
        s.toggle_files(tx);
        assert_eq!(s.find_block("files"), None);
    }

    #[test]
    fn a_path_in_output_leads_to_its_line() {
        let (mut s, p, id) = state("filelink");
        let tx = &mut Tx::default();
        s.pane_mut(id)
            .unwrap()
            .shared
            .feed(b" --> src/main.rs:2:5\r\nnope.rs:1 README.md\r\n");
        s.sync_visible();
        let (cw, ch) = (s.cell_w, s.cell_h);
        let at = |col: f32, row: f32| (col * cw + 1.0, row * ch + 1.0);
        let (x, y) = at(8.0, 0.0);
        s.look_for_file(id, x, y, tx);
        let link = s.lookups.link.clone().expect("a link");
        assert_eq!((link.col, link.len, link.line), (5, 15, 2));
        assert!(s.hovered_file().unwrap().ends_with("src/main.rs:2"));
        assert!(s.follow_file_link(id, 8, 0, tx));
        s.poll_blocks(tx);
        let (path, line) = s
            .active_pane()
            .unwrap()
            .block
            .as_ref()
            .unwrap()
            .block
            .file()
            .unwrap();
        assert_eq!((path, line), (paths::clean(&p.0.join("src/main.rs")), 2));
        // Nothing where no such file is, and nothing left once the pointer moved on.
        let (x, y) = at(2.0, 1.0);
        s.look_for_file(id, x, y, tx);
        assert_eq!(s.lookups.link, None);
        let (x, y) = at(12.0, 1.0);
        s.look_for_file(id, x, y, tx);
        assert!(s.lookups.link.is_some());
        assert!(s.forget_file_link(id));
    }

    #[test]
    fn a_file_is_opened_by_name_at_a_line() {
        let (mut s, _p, _) = state("byname");
        let tx = &mut Tx::default();
        s.open_file_picker(tx);
        assert_eq!(s.picker.as_ref().unwrap().items.len(), 4);
        s.picker.as_mut().unwrap().query = rune::TextEdit::new("main:3");
        s.picker_changed();
        assert_eq!(s.picker.as_ref().unwrap().items[0].label, "main.rs");
        s.picker_run(tx);
        s.poll_blocks(tx);
        assert!(screen(&s).contains("  3  }"), "{}", screen(&s));
        assert_eq!(
            s.active_pane()
                .unwrap()
                .block
                .as_ref()
                .unwrap()
                .block
                .file()
                .unwrap()
                .1,
            3
        );
    }

    #[test]
    fn a_path_is_typed_at_the_prompt_and_a_filter_takes_a_paste() {
        let (mut s, _p, shell) = state("typepath");
        let tx = &mut Tx::default();
        s.toggle_files(tx);
        s.poll_blocks(tx);
        s.pane(shell).unwrap().shared.clear_written();
        key(&mut s, Key::Text("/".into()), tx);
        s.paste("deep\nrm -rf", tx);
        assert!(s.confirm.is_none(), "nothing runs in a filter");
        s.poll_blocks(tx);
        assert!(tree(&s, |f| f.query().unwrap().starts_with("deep")));
        assert!(tree(&s, |f| f.row(0).unwrap().name.ends_with("deep.rs")));
        key(&mut s, Key::Escape, tx);
        key(&mut s, Key::End, tx);
        key(&mut s, Key::Text("i".into()), tx);
        assert_eq!(s.pane(shell).unwrap().shared.written(), b"README.md");
        assert_eq!(s.active_pane().unwrap().id, shell);
    }

    #[test]
    fn find_and_copy_work_in_the_viewer() {
        let (mut s, p, _) = state("viewfind");
        let tx = &mut Tx::default();
        s.view_file(&p.0.join("src/main.rs"), 0, true, tx);
        s.poll_blocks(tx);
        s.open_find(tx);
        s.find_query = rune::TextEdit::new("println");
        s.recompute_find();
        assert_eq!(s.find_count(), (Some(0), 1));
        assert_eq!(s.active_pane().unwrap().view.find_matches.len(), 1);
        s.close_find();
        // A selection over lines leaves their numbers out.
        let pane = s.active_pane_mut().unwrap();
        pane.view.selection = Some(crate::terminal::grid_rows::Selection {
            anchor: (0, 0),
            focus: (1, 30),
            word: false,
        });
        assert_eq!(
            pane.view.selected_text(&pane.shared).unwrap(),
            "fn main() {\n    println!(\"hi\");"
        );
    }

    #[test]
    fn blocks_come_back_with_the_session() {
        let (mut s, p, _) = state("blocksession");
        let tx = &mut Tx::default();
        s.toggle_files(tx);
        s.view_file(&p.0.join("src/main.rs"), 0, true, tx);
        let text = s.to_session().unwrap().to_text();
        let session = crate::session::Session::from_text(&text).expect("it reads what it wrote");
        let mut again = State::demo_showcase();
        assert!(again.restore_session(&session));
        assert_eq!(
            again
                .to_session()
                .unwrap()
                .to_text()
                .matches(" viewer ")
                .count(),
            1
        );
        again.open_waiting();
        again.poll_blocks(tx);
        assert!(again.active_pane().unwrap().title().contains("main.rs"));
        assert!(again.find_block("files").is_some());
    }

    #[test]
    fn a_markdown_file_is_read_ticked_searched_and_changed() {
        let (mut s, p, _) = state("apppage");
        let tx = &mut Tx::default();
        let path = p.0.join("plan.md");
        std::fs::write(&path, "# Plan\n\n- [ ] one\n\nSee [main](src/main.rs).\n").unwrap();
        let read = || std::fs::read_to_string(&path).unwrap();
        s.view_file(&path, 0, true, tx);
        while s.poll_blocks(tx) {}
        let id = s.active_pane().unwrap().id;
        let block = |s: &State| {
            let block = &s.pane(id).unwrap().block.as_ref().unwrap().block;
            (block.kind(), block.modes().unwrap().1)
        };
        assert_eq!(block(&s), ("text", false));
        // The box, as a click on it says.
        s.tick(id, read().find("[ ]").unwrap(), tx);
        while s.poll_blocks(tx) {}
        assert!(read().contains("- [x] one"), "{}", read());

        // Finding something goes back to reading.
        s.set_block_mode(id, true, tx);
        assert_eq!(block(&s), ("text", true));
        assert!(!s.block_search(tx));
        assert_eq!(block(&s), ("text", false));

        // A line of it is shown as source, and from there it can be read again.
        s.view_file(&path, 3, true, tx);
        s.poll_blocks(tx);
        assert_eq!(block(&s), ("viewer", true));
        s.set_block_mode(id, false, tx);
        while s.poll_blocks(tx) {}
        assert_eq!(block(&s), ("text", false));
        // A link leads to its file, in the same pane.
        s.follow_page_link(id, "src/main.rs", tx);
        s.poll_blocks(tx);
        assert_eq!(s.active_pane().unwrap().id, id);
        assert!(screen(&s).contains("fn main"), "{}", screen(&s));
    }

    #[test]
    fn each_workspace_has_its_own_note_and_keeps_it() {
        let p = Sample::new("appnote");
        let mut s = State::demo_quad();
        s.state_path = Some(p.0.join("session"));
        let tx = &mut Tx::default();
        s.toggle_block("note", tx);
        s.poll_blocks(tx);
        s.block_text("x", tx);
        // Closed and opened again under another name of the workspace.
        s.toggle_block("note", tx);
        let name = s.ws().unwrap().note.clone().unwrap();
        s.ws_mut().unwrap().name = "other".into();
        s.toggle_block("note", tx);
        assert_eq!(s.ws().unwrap().note.as_ref(), Some(&name));
        crate::app::on_quit(&mut s, tx);
        assert_eq!(
            std::fs::read_to_string(p.0.join("notes").join(&name)).unwrap(),
            "x"
        );
        let saved = crate::session::load_from(&p.0.join("session")).unwrap();
        assert_eq!(saved.workspaces[0].note.as_ref(), Some(&name));
        for kind in ["tasks", "board"] {
            s.toggle_block(kind, tx);
            assert_eq!(
                s.active_pane()
                    .and_then(|p| p.block.as_ref())
                    .unwrap()
                    .block
                    .kind(),
                kind
            );
        }
    }

    /// The whole app with a page on a file, as it runs.
    fn page_on(path: &std::path::Path) -> rune::Runtime<State> {
        let mut rt = rune::Runtime::new(
            State::demo_quad(),
            crate::ui::view,
            (1200.0, 800.0),
            rune::Env::new(true, 1.0),
        );
        for font in crate::theme::FONTS {
            rt.add_font(*font);
        }
        rt.update(|s, tx| s.view_file(path, 0, true, tx));
        // Until the file is read and nothing moves.
        let mut quiet = 0;
        for _ in 0..100 {
            rt.update(|s, tx| {
                s.poll_blocks(tx);
            });
            quiet = if rt.frame(1.0 / 60.0) { 0 } else { quiet + 1 };
            if quiet == 15 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        rt
    }

    fn press(rt: &mut rune::Runtime<State>, key: Key, mods: rune::Mods) {
        let ev = KeyEvent { key, mods };
        let mut taken = false;
        rt.update(|s, tx| taken = crate::app::on_key_capture(s, &ev, tx));
        if !taken {
            rt.key(ev);
        }
        rt.frame(1.0 / 60.0);
    }

    fn written(rt: &mut rune::Runtime<State>) -> (PaneId, String) {
        let mut out = None;
        rt.update(|s, _| {
            let id = s.active_pane().unwrap().id;
            out = s.write_field(id).map(|e| (id, e.text.clone()));
        });
        out.unwrap()
    }

    #[test]
    fn what_is_typed_goes_through_the_field_into_the_file() {
        let p = Sample::new("appwrite");
        let path = p.0.join("a.md");
        std::fs::write(
            &path,
            "- [ ] one\n\n```mermaid\nflowchart TD\n  A --> B\n```\n",
        )
        .unwrap();
        let mut rt = page_on(&path);
        let none = rune::Mods::default();
        let shortcut = rune::Mods {
            ctrl: !cfg!(target_os = "macos"),
            cmd: cfg!(target_os = "macos"),
            ..none
        };
        press(&mut rt, Key::Text("e".into()), none);
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }
        let mut focused = None;
        rt.update(|s, _| focused = s.write_focus);
        let id = written(&mut rt).0;
        assert_eq!(focused, Some(id));

        // End moves to the end of the document on macOS. Cmd+Right ends the line.
        #[cfg(target_os = "macos")]
        press(&mut rt, Key::Right, shortcut);
        #[cfg(not(target_os = "macos"))]
        press(&mut rt, Key::End, none);
        press(&mut rt, Key::Enter, none);
        for c in ["t", "w", "o"] {
            press(&mut rt, Key::Text(c.into()), none);
        }
        assert!(written(&mut rt).1.starts_with("- [ ] one\n- [ ] two\n"));
        press(&mut rt, Key::Text("z".into()), shortcut);
        assert!(!written(&mut rt).1.contains("two"));

        // Another pane takes the keys, and this one gets them back.
        rt.update(|s, tx| {
            let other = *s.ws().unwrap().panes.keys().find(|p| **p != id).unwrap();
            s.focus_pane(other);
            s.commit_layout(tx);
        });
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        rt.update(|s, tx| {
            assert_eq!(s.write_focus, None);
            s.focus_pane(id);
            s.commit_layout(tx);
        });
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        rt.update(|s, _| assert_eq!(s.write_focus, Some(id)));

        press(&mut rt, Key::Text("x".into()), none);
        let text = written(&mut rt).1;
        press(&mut rt, Key::Escape, none);
        rt.update(|s, tx| {
            assert!(s.writing().is_none());
            crate::app::on_quit(s, tx);
        });
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    /// What is hidden or replaced in front of a diagram must not move it away from its lines.
    #[test]
    fn a_diagram_is_below_its_lines_while_writing() {
        let p = Sample::new("appplace");
        let high = |name: &str, part: &str, diagram: &str, key: Option<Key>| {
            let path = p.0.join(name);
            let text = part.repeat(8) + "\n```mermaid\n" + diagram + "\n```";
            std::fs::write(&path, text + if key.is_none() { "\n\nmore\n" } else { "" }).unwrap();
            let mut rt = page_on(&path);
            press(&mut rt, Key::Text("e".into()), rune::Mods::default());
            if let Some(key) = key {
                let ctrl = rune::Mods {
                    ctrl: true,
                    ..Default::default()
                };
                press(&mut rt, key, ctrl);
            }
            for _ in 0..5 {
                rt.frame(1.0 / 60.0);
            }
            rt.find("diagram-0").unwrap().1
        };
        let good = "flowchart TD\n  A --> B";
        for (shown, typed, diagram, key) in [
            ("one two\n\n", "one **two**\n\n", good, None),
            ("o one two  \n", "- one two  \n", "nonsense\n  a b", None),
            // With the cursor in it.
            ("o one two  \n", "- one two  \n", good, Some(Key::End)),
        ] {
            let there = high("shown.md", shown, diagram, key.clone());
            let here = high("typed.md", typed, diagram, key);
            assert!((there - here).abs() < 1.0, "{typed}: {there} {here}");
        }
    }

    #[test]
    fn a_diagram_gets_the_whole_pane_and_gives_it_back() {
        let p = Sample::new("appdiagram");
        let path = p.0.join("a.mmd");
        std::fs::write(&path, "flowchart TD\n  A --> B\n").unwrap();
        let mut rt = page_on(&path);
        let shown = |rt: &mut rune::Runtime<State>| {
            let mut out = None;
            rt.update(|s, _| {
                let id = s.active_pane().unwrap().id;
                let held = s.pane_mut(id).unwrap().block.as_mut().unwrap();
                let whole = held.block.doc().unwrap().whole();
                out = Some(whole.map(|(source, zoom)| (source.to_string(), zoom)));
            });
            out.unwrap()
        };
        let source = "flowchart TD\n  A --> B\n".to_string();
        assert_eq!(shown(&mut rt), Some((source.clone(), None)));
        press(&mut rt, Key::Text("+".into()), rune::Mods::default());
        assert_eq!(shown(&mut rt), Some((source, Some(1.25))));

        // One of a page goes back to it.
        let path = p.0.join("b.md");
        std::fs::write(&path, "a\n\n```mermaid\npie\n  \"a\" : 1\n```\n").unwrap();
        let mut rt = page_on(&path);
        assert_eq!(shown(&mut rt), None);
        press(&mut rt, Key::Text("d".into()), rune::Mods::default());
        assert!(shown(&mut rt).is_some());
        press(&mut rt, Key::Escape, rune::Mods::default());
        assert_eq!(shown(&mut rt), None);
    }

    #[test]
    fn a_block_that_floats_or_is_parked_isnt_opened_twice() {
        let mut s = State::demo_quad();
        let tx = &mut Tx::default();
        s.toggle_block("tasks", tx);
        let id = s.active_pane().unwrap().id;
        s.toggle_float();
        let first = s.ws().unwrap().tree.pane_ids()[0];
        s.focus_pane(first);
        s.toggle_block("tasks", tx);
        assert_eq!(s.active_pane().unwrap().id, id);
        s.park_active();
        s.toggle_block("tasks", tx);
        assert_eq!(s.active_pane().unwrap().id, id);
        assert!(s.parked.is_empty());
        assert_eq!(s.every_pane().filter(|p| p.block.is_some()).count(), 1);
    }

    #[test]
    fn a_link_in_a_page_can_be_percent_encoded() {
        let (mut s, p, _) = state("encodedlink");
        let tx = &mut Tx::default();
        std::fs::write(p.0.join("Größe 1.md"), "x").unwrap();
        std::fs::write(p.0.join("50%25.md"), "x").unwrap();
        let from = p.0.join("README.md");
        for (link, file) in [
            ("Gr%C3%B6%C3%9Fe%201.md#top", "Größe 1.md"),
            ("50%25.md", "50%25.md"),
        ] {
            s.follow_relative(&from, link, tx);
            s.poll_blocks(tx);
            let block = s.active_pane().unwrap().block.as_ref().unwrap();
            assert_eq!(block.block.file().unwrap().0, paths::clean(&p.0.join(file)));
        }
    }
}
