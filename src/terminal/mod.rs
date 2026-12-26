//! Terminal pane model: PTY/VT shared state + cached Rune grid rows + cursor/meta state.

pub mod alerts;
pub mod art;
#[cfg(test)]
mod bench;
pub mod clipboard;
pub mod commands;
pub mod find;
pub mod grid_rows;
pub mod input;
pub mod integration;
pub mod kitty;
pub mod links;
pub mod metrics;
pub mod mouse;
pub mod osc;
pub mod paste;
pub mod pty;

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use rune::{GridRow, TextStyle};
use vt100::{CursorStyle, MouseProtocolEncoding, MouseProtocolMode};

use crate::block::Held;
use crate::plain::shown;
use crate::terminal::alerts::Progress;
use crate::terminal::commands::{Command, Origin};
use crate::terminal::find::FindMatch;
use crate::terminal::grid_rows::{RowStore, Selection};
use crate::terminal::links::LinkSpan;
use crate::terminal::pty::PaneShared;
use crate::tiling::PaneId;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    #[default]
    Block,
    Bar,
    Underline,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalMeta {
    /// Cursor as `(col, row)`.
    pub cursor: (u16, u16),
    pub hidden: bool,
    pub alt_screen: bool,
    pub app_cursor: bool,
    pub bracketed_paste: bool,
    pub mouse_mode: MouseProtocolMode,
    pub mouse_encoding: MouseProtocolEncoding,
    /// Monotonic count of bells (BEL / visual bell) rung by the application.
    pub bells: u64,
    /// DECSET 1004 focus reporting requested by the application.
    pub focus_reporting: bool,
    /// Monotonic count of times the application enabled focus reporting.
    pub focus_enables: u64,
    /// Active kitty keyboard protocol enhancement flags (0 = legacy encoding).
    pub kitty_flags: u8,
    pub scrollback: usize,
    pub scrollback_len: usize,
    pub exit_code: Option<i32>,
    /// `None` when the program hasn't chosen one, so the configured shape applies.
    pub cursor_shape: Option<CursorShape>,
}

/// How a command ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub status: Option<i32>,
    pub took: Duration,
}

impl Outcome {
    pub fn failed(&self) -> bool {
        self.status.is_some_and(|s| s != 0)
    }
}

/// Copy `new` into `old` only when they differ, so an unchanged string costs a comparison.
fn replace<T: Clone + PartialEq>(old: &mut T, new: &T) -> bool {
    let changed = old != new;
    if changed {
        old.clone_from(new);
    }
    changed
}

/// UI-side view of a terminal: cached rows plus cheap metadata that can change without cells.
pub struct TerminalView {
    store: RowStore,
    pub meta: TerminalMeta,
    pub title: String,
    /// Active cell selection, if any. Dragging or copying updates it and marks rows dirty.
    pub selection: Option<Selection>,
    /// [`pty::TermCallbacks::relaid`] when the selection was made.
    relaid: u64,
    /// Absolute find matches for the open find bar (empty when find is closed).
    pub find_matches: Vec<FindMatch>,
    /// Index into `find_matches` of the active (jumped-to) match.
    pub find_active: Option<usize>,
    /// Unseen bell: the application rang BEL (or visual bell) since the pane was last focused
    /// or typed into. Cleared by `clear_bell`.
    pub bell: bool,
    /// When false, bell callbacks are acknowledged without raising `bell` (config `bell = false`).
    pub bell_enabled: bool,
    bell_seen: u64,
    /// Width of a cell in points. Vector art is drawn to it, so a change rebuilds the rows.
    pub cell_w: f32,
    /// Literal http(s)/mailto links detected on the visible rows (recomputed when rows change),
    /// merged with explicit OSC 8 hyperlink spans.
    pub links: Vec<LinkSpan>,
    /// Working directory reported by the shell via OSC 7 (overrides the spawn cwd when set).
    pub cwd: Option<String>,
    /// Running command reported by the shell via OSC 133;C (cleared on 133;D or a new prompt).
    pub command: Option<String>,
    /// Prompts on screen that ran something, and whether it worked. `None` while it runs, or
    /// when the shell didn't say.
    pub marks: Vec<(u16, Option<bool>)>,
    /// How the latest command ended, until the next one starts.
    pub outcome: Option<Outcome>,
    pub progress: Option<Progress>,
    /// Last `meta.focus_enables` count the app has already answered with a focus-in report.
    pub focus_announced: u64,
    /// Columns at the left that a selection leaves out, such as line numbers.
    pub gutter: u16,
    /// True once rows need a sync even if the shared dirty flag was cleared elsewhere.
    needs_sync: bool,
}

impl Default for TerminalView {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalView {
    pub fn new() -> Self {
        Self {
            store: RowStore::new(),
            meta: TerminalMeta::default(),
            title: String::new(),
            selection: None,
            relaid: 0,
            find_matches: Vec::new(),
            find_active: None,
            bell: false,
            bell_enabled: true,
            bell_seen: 0,
            cell_w: 8.0,
            links: Vec::new(),
            cwd: None,
            command: None,
            marks: Vec::new(),
            outcome: None,
            progress: None,
            focus_announced: 0,
            gutter: 0,
            needs_sync: true,
        }
    }

    /// Drop cached rows and force a rebuild on the next sync (metrics or font changed).
    pub fn invalidate_rows(&mut self) {
        self.store.clear();
        self.needs_sync = true;
    }

    /// Request a sync without dropping cached rows (selection/meta-only changes).
    pub fn mark_dirty(&mut self) {
        self.needs_sync = true;
    }

    /// Sync from the shared parser if dirty (or forced). Returns true if any view-visible state
    /// changed (rows, cursor/meta, title).
    pub fn sync_if_dirty(&mut self, shared: &PaneShared, style: TextStyle) -> bool {
        let dirty = shared.take_dirty() || self.needs_sync;
        if !dirty {
            return false;
        }
        self.needs_sync = false;

        let mut changed = shared.with_parser_mut(|parser| {
            let (alt, relaid) = (
                parser.screen().alternate_screen(),
                parser.callbacks().relaid,
            );
            if relaid != self.relaid || alt != self.meta.alt_screen {
                // Its lines are gone, or have other numbers.
                self.relaid = relaid;
                self.selection = None;
            }
            let top = parser.callbacks().top_line(parser.screen());
            let find_paint = (!self.find_matches.is_empty()).then(|| {
                find::visible_paint(parser.screen(), &self.find_matches, self.find_active)
            });
            let rows_changed = self.store.sync(
                parser.screen_mut(),
                style,
                self.cell_w,
                self.selection.map(|s| (s, top)),
                find_paint.as_deref(),
            );
            let (screen, cb) = (parser.screen(), parser.callbacks());
            if rows_changed {
                // Explicit OSC 8 links override overlapping text-detected ones.
                let mut found = self.store.links();
                links::join_wrapped(screen, &mut found);
                let explicit = if screen.alternate_screen() {
                    // They belong to the text behind it.
                    Vec::new()
                } else {
                    links::visible_osc8(screen, cb.osc8_spans())
                };
                self.links = links::merge(found, explicit);
            }
            let (row, col) = screen.cursor_position();
            let cursor_shape = match screen.cursor_style() {
                CursorStyle::Default => None,
                CursorStyle::BlinkVerticalBar | CursorStyle::SteadyVerticalBar => {
                    Some(CursorShape::Bar)
                }
                CursorStyle::BlinkUnderline | CursorStyle::SteadyUnderline => {
                    Some(CursorShape::Underline)
                }
                _ => Some(CursorShape::Block),
            };
            let meta = TerminalMeta {
                cursor: (col, row),
                hidden: screen.hide_cursor(),
                alt_screen: screen.alternate_screen(),
                app_cursor: screen.application_cursor(),
                bracketed_paste: screen.bracketed_paste(),
                mouse_mode: screen.mouse_protocol_mode(),
                mouse_encoding: screen.mouse_protocol_encoding(),
                bells: cb.bells,
                focus_reporting: cb.focus_reporting,
                focus_enables: cb.focus_enables,
                kitty_flags: cb.kitty.flags(screen.alternate_screen()),
                scrollback: screen.scrollback(),
                scrollback_len: screen.scrollback_len(),
                exit_code: shared.exit_code(),
                cursor_shape,
            };
            let marks = if meta.alt_screen {
                Vec::new()
            } else {
                let top = meta.scrollback_len - meta.scrollback;
                let ok = |c: &Command| c.status.map(|_| !c.failed());
                cb.prompt_rows(top, screen.size().0.get())
                    .map(|(row, c)| (row, ok(c)))
                    .collect()
            };
            let outcome = cb.last_command().and_then(|c| {
                Some(Outcome {
                    status: c.status,
                    took: c.took.filter(|_| c.end.is_some())?,
                })
            });
            rows_changed
                | replace(&mut self.meta, &meta)
                | replace(&mut self.title, &cb.title)
                | replace(&mut self.cwd, &cb.cwd)
                | replace(&mut self.command, &cb.command)
                | replace(&mut self.marks, &marks)
                | replace(&mut self.outcome, &outcome)
                | replace(&mut self.progress, &cb.alerts.progress)
        });
        changed |= self.note_bells(self.meta.bells);
        changed
    }

    /// Raise the bell for any rung since the last call. Panes that aren't synced (another
    /// workspace, behind a zoomed pane) get theirs from [`PaneShared::bells`]. Returns true when
    /// the pane started ringing.
    pub fn note_bells(&mut self, bells: u64) -> bool {
        if bells == std::mem::replace(&mut self.bell_seen, bells) || !self.bell_enabled {
            return false;
        }
        !std::mem::replace(&mut self.bell, true)
    }

    pub fn handles(&self) -> Vec<Rc<GridRow>> {
        self.store.handles()
    }

    /// True when a non-empty selection exists.
    pub fn has_selection(&self) -> bool {
        self.selection.is_some_and(|s| !s.is_empty())
    }

    /// Select something in the text `shared` has now.
    pub fn select(&mut self, selection: Selection, shared: &PaneShared) {
        self.relaid = shared.with_parser(|p| p.callbacks().relaid);
        self.selection = Some(selection);
    }

    /// Drop the selection; returns true if one existed.
    pub fn clear_selection(&mut self) -> bool {
        self.selection.take().is_some()
    }

    /// Acknowledge the pane's bell; returns true if it was ringing.
    pub fn clear_bell(&mut self) -> bool {
        std::mem::take(&mut self.bell)
    }

    /// Replace the find matches / active index. Returns true when they changed (rows need a
    /// resync so the highlight paint updates).
    pub fn set_find(&mut self, matches: Vec<FindMatch>, active: Option<usize>) -> bool {
        if self.find_matches == matches && self.find_active == active {
            return false;
        }
        self.find_matches = matches;
        self.find_active = active;
        self.needs_sync = true;
        true
    }

    /// Copy the selected cells out of the screen as plain text (lines joined with `\n`).
    pub fn selected_text(&self, shared: &PaneShared) -> Option<String> {
        let sel = self.selection?;
        if sel.is_empty() {
            return None;
        }
        let text = shared.with_parser(|parser| {
            let gone = parser.callbacks().discarded();
            let own = parser.callbacks().relaid == self.relaid;
            let text = || extract_selection(parser.screen(), sel, gone, self.gutter);
            own.then(text).unwrap_or_default()
        });
        (!text.is_empty()).then_some(text)
    }

    pub fn cols(&self) -> u16 {
        self.store.cols()
    }

    pub fn rows(&self) -> u16 {
        self.store.rows()
    }
}

/// One terminal pane in a workspace.
pub struct Pane {
    pub id: PaneId,
    pub shared: Arc<PaneShared>,
    pub view: TerminalView,
    /// What it shows when it isn't a terminal. `shared` then has no shell behind it.
    pub block: Option<Held>,
    /// Before it has a shell: the one in the background host to take up again.
    pub attach: Option<String>,
    /// Program label shown in the pane header (e.g. `pwsh`, `zsh`).
    pub shell: String,
    /// A name the user gave the pane, shown in place of the program.
    pub name: Option<String>,
    /// Initial working directory, shortened for the header.
    pub cwd: String,
    /// Last laid-out window rect `[x, y, w, h]`, used for directional focus.
    pub rect: [f32; 4],
    /// Last terminal size requested by layout.
    pub target_cols: u16,
    pub target_rows: u16,
    /// Debounced PTY resize waiting for its deadline (Rune clock seconds).
    pub pending_resize: Option<(u16, u16)>,
    pub resize_due: f64,
    /// The line of the prompt jumped to, and the top line of the view that left.
    pub jumped: Option<(usize, usize)>,
}

impl Pane {
    pub fn new(
        id: PaneId,
        shared: Arc<PaneShared>,
        shell: impl Into<String>,
        cwd: impl Into<String>,
    ) -> Self {
        Self {
            id,
            shared,
            view: TerminalView::new(),
            block: None,
            attach: None,
            shell: shell.into(),
            name: None,
            cwd: cwd.into(),
            rect: [0.0; 4],
            target_cols: 0,
            target_rows: 0,
            pending_resize: None,
            resize_due: 0.0,
            jumped: None,
        }
    }

    pub fn write(&mut self, bytes: &[u8]) {
        self.jumped = None;
        self.shared.write(bytes);
        self.shared.scroll_to_bottom();
    }

    /// The pane's name, or its program's.
    pub fn label(&self) -> &str {
        self.name
            .as_deref()
            .unwrap_or_else(|| crate::block::shown(&self.shell))
    }

    /// The shell's title, or the directory it is in. Windows calls a console after the path of its
    /// program at first, which says less than the directory.
    pub fn title(&self) -> String {
        if let Some(held) = &self.block {
            held.block.title()
        } else if self.view.title.is_empty() || is_program(&self.view.title) {
            short_cwd(self.view.cwd.as_deref().unwrap_or(&self.cwd))
        } else {
            self.view.title.clone()
        }
    }

    /// The folder the shell last reported, or the one it started in. Asks the terminal, as the
    /// view of a pane that isn't on screen may be behind.
    pub fn current_dir(&self) -> String {
        self.shared
            .with_parser(|p| p.callbacks().cwd.clone())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| self.cwd.clone())
    }

    /// The command the shell says it is running, while there is a shell.
    pub fn running(&self) -> Option<String> {
        if self.shared.exit_code().is_some() {
            return None;
        }
        self.shared.with_parser(|p| p.callbacks().command.clone())
    }

    /// Like [`Self::running`], for when a program must not be able to make it up.
    pub fn really_running(&self) -> Option<String> {
        self.running()?;
        self.shared.with_parser(|p| {
            let last = p.callbacks().last_command()?;
            (last.end.is_none() && last.origin == Origin::Shell).then(|| last.text.clone())
        })
    }

    /// Swap in a new shell, its label and its folder. The old one ends.
    pub fn restart(&mut self, (shared, shell, cwd): (Arc<PaneShared>, String, String)) {
        std::mem::replace(&mut self.shared, shared).shutdown();
        self.shell = shell;
        self.cwd = cwd;
        self.attach = None;
        let bell = self.view.bell_enabled;
        self.view = TerminalView::new();
        self.view.bell_enabled = bell;
        (self.target_cols, self.target_rows) = (0, 0);
        self.pending_resize = None;
        // Measured again by the next layout.
        self.rect = [0.0; 4];
    }

    pub fn is_exited(&self) -> bool {
        self.view.meta.exit_code.is_some()
    }

    /// Bring the cached rows up to date, drawing a block first. Returns whether anything changed.
    pub fn sync(&mut self, style: TextStyle) -> bool {
        let Some(held) = &mut self.block else {
            return self.view.sync_if_dirty(&self.shared, style);
        };
        if let Some((found, active)) = held.paint(&self.shared) {
            self.view.set_find(found, active);
            self.view.gutter = held.block.gutter();
        }
        let changed = self.view.sync_if_dirty(&self.shared, style);
        if changed {
            let own = std::mem::take(&mut self.view.links);
            self.view.links = links::merge(own, held.links.clone());
        }
        changed
    }

    pub fn is_live(&self) -> bool {
        self.shared.is_live()
    }

    pub fn scroll(&mut self, delta: isize) {
        self.shared.scroll_by(delta);
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.shared.shutdown();
    }
}

/// Whether a title is only where a program is, like `C:\Windows\System32\cmd.exe`.
fn is_program(title: &str) -> bool {
    let path = std::path::Path::new(title);
    path.is_absolute() && (path.extension()).is_some_and(|end| end.eq_ignore_ascii_case("exe"))
}

/// Shorten a path for the pane header: keep the tail, use `~` for the home directory.
pub fn short_cwd(path: &str) -> String {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok();
    let mut p = shown(path).into_owned();
    if let Some(home) = home
        && !home.is_empty()
        && let Some(rest) = p.strip_prefix(&home)
    {
        p = format!("~{rest}");
    }
    // Normalize backslashes for a compact header label on Windows.
    p = p.replace('\\', "/");
    let max = 38usize;
    if p.chars().count() > max {
        let tail: String = p
            .chars()
            .rev()
            .take(max - 1)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        format!("…{tail}")
    } else {
        p
    }
}

/// Extract the selected cells as plain text. Lines are right-trimmed and joined with `\n`, rows
/// that wrap are one line, and folded output is copied whole. `gone` lines were dropped from the
/// scrollback, and the first `gutter` columns are left out.
pub fn extract_selection(
    screen: &vt100::Screen,
    sel: Selection,
    gone: usize,
    gutter: u16,
) -> String {
    let (start, end) = sel.ordered();
    let cols = screen.size().1.get();
    let mut out = String::new();
    // Where the line that is being put together starts.
    let mut line_at = 0;
    for line in start.0.max(gone)..=end.0 {
        let Some((cells, wrapped)) = screen.line_cells(line - gone) else {
            break;
        };
        if screen.is_fold(line - gone) && !screen.alternate_screen() {
            out.push_str(&screen.lines(line - gone..line - gone + 1));
            out.push('\n');
            line_at = out.len();
            continue;
        }
        let mut c0 = if line == start.0 { start.1 } else { 0 }.max(gutter);
        let c1 = (if line == end.0 { end.1 } else { cols - 1 }).min(cols - 1);
        // Starting on the trailing half of a wide glyph includes its leading cell.
        let half = |c: u16| {
            cells
                .get(usize::from(c))
                .is_some_and(|c| c.is_wide_continuation())
        };
        if c0 > 0 && half(c0) {
            c0 -= 1;
        }
        if c0 <= c1 {
            out.push_str(&links::text_of(cells, c0, c1 - c0 + 1));
        }
        if !wrapped || line == end.0 {
            out.truncate(line_at + out[line_at..].trim_end_matches(' ').len());
            out.push('\n');
            line_at = out.len();
        }
    }
    out.pop();
    out
}

/// Expand a cell to the whitespace-delimited word around it. `None` on a blank.
pub fn word_bounds(cells: &[vt100::Cell], col: u16) -> Option<(u16, u16)> {
    let is_word = |i: usize| {
        let Some(cell) = cells.get(i) else {
            return false;
        };
        let cell = match cell.is_wide_continuation() {
            true => &cells[i.saturating_sub(1)],
            false => cell,
        };
        let s = cell.contents();
        !s.is_empty() && !s.chars().all(char::is_whitespace)
    };
    let col = usize::from(col);
    if !is_word(col) {
        return None;
    }
    let (mut start, mut end) = (col, col);
    while start > 0 && is_word(start - 1) {
        start -= 1;
    }
    while is_word(end + 1) {
        end += 1;
    }
    Some((start as u16, end as u16))
}

/// The first and last row of the line `line` is part of, for triple-click line selection.
pub fn line_bounds(screen: &vt100::Screen, line: usize) -> (usize, usize) {
    let wraps = |l: usize| screen.line_cells(l).is_some_and(|(_, wrapped)| wrapped);
    let (mut start, mut end) = (line, line);
    while start > 0 && wraps(start - 1) {
        start -= 1;
    }
    while wraps(end) {
        end += 1;
    }
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU16;

    fn parser(rows: u16, cols: u16, bytes: &[u8]) -> vt100::Parser {
        let mut p = vt100::Parser::new(
            NonZeroU16::new(rows).unwrap(),
            NonZeroU16::new(cols).unwrap(),
            100,
        );
        p.process(bytes);
        p
    }

    #[test]
    fn selection_extracts_single_and_multi_line_text() {
        let p = parser(4, 20, b"hello world\r\nsecond line\r\nthird");
        let s = p.screen();
        let one = Selection {
            anchor: (0, 0),
            focus: (0, 4),
            word: false,
        };
        assert_eq!(extract_selection(s, one, 0, 0), "hello");
        // Reverse drag normalizes to the same text, spanning a line break.
        let multi = Selection {
            anchor: (1, 5),
            focus: (0, 6),
            word: false,
        };
        assert_eq!(extract_selection(s, multi, 0, 0), "world\nsecond");
        let full = Selection {
            anchor: (0, 0),
            focus: (2, 19),
            word: false,
        };
        assert_eq!(
            extract_selection(s, full, 0, 0),
            "hello world\nsecond line\nthird"
        );
    }

    #[test]
    fn selection_handles_wide_glyphs_once() {
        let p = parser(2, 10, "A漢B".as_bytes());
        let s = p.screen();
        // Selecting either half of 漢 yields one 漢, never a replacement or duplicate.
        let lead = Selection {
            anchor: (0, 1),
            focus: (0, 1),
            word: false,
        };
        assert_eq!(extract_selection(s, lead, 0, 0), "漢");
        let trail = Selection {
            anchor: (0, 2),
            focus: (0, 2),
            word: false,
        };
        assert_eq!(extract_selection(s, trail, 0, 0), "漢");
        let all = Selection {
            anchor: (0, 0),
            focus: (0, 3),
            word: false,
        };
        assert_eq!(extract_selection(s, all, 0, 0), "A漢B");
    }

    #[test]
    fn word_bounds_expands_around_cell() {
        let p = parser(2, 20, b"hello world\r\nnext");
        let s = p.screen();
        assert_eq!(word_bounds(s.row_cells(0), 7), Some((6, 10)));
        assert_eq!(word_bounds(s.row_cells(0), 0), Some((0, 4)));
        assert_eq!(word_bounds(s.row_cells(0), 5), None); // whitespace
        assert_eq!(line_bounds(s, 0), (0, 0));
        // Both halves of a wide character are part of its word, and one letter is one.
        let p = parser(2, 20, "a 漢字x".as_bytes());
        let s = p.screen();
        assert_eq!(word_bounds(s.row_cells(0), 4), Some((2, 6)));
        assert_eq!(word_bounds(s.row_cells(0), 0), Some((0, 0)));
    }

    #[test]
    fn a_wrapped_line_is_copied_as_one_and_gaps_stay() {
        // Columns skipped with a cursor move are blank, not missing.
        let p = parser(4, 10, b"name\x1b[4Cx\r\nabcdefghijklm\r\nend");
        let s = p.screen();
        let rows = |from, to| Selection {
            anchor: (from, 0),
            focus: (to, 9),
            word: false,
        };
        assert_eq!(extract_selection(s, rows(0, 0), 0, 0), "name    x");
        assert_eq!(extract_selection(s, rows(1, 3), 0, 0), "abcdefghijklm\nend");
        assert_eq!(line_bounds(s, 2), (1, 2));
    }

    #[test]
    fn a_selection_stays_with_its_text() {
        let shared = PaneShared::mock(3, 20);
        shared.feed(b"one\r\ntwo\r\nthree");
        let mut view = TerminalView::new();
        let sync = |view: &mut TerminalView| {
            shared.mark_dirty();
            view.sync_if_dirty(&shared, crate::theme::TERM_STYLE);
        };
        sync(&mut view);
        let two = Selection {
            anchor: (1, 0),
            focus: (1, 2),
            word: false,
        };
        view.select(two, &shared);
        shared.feed(b"\r\nfour\r\nfive\r\nsix");
        sync(&mut view);
        assert_eq!(view.selected_text(&shared).as_deref(), Some("two"));
        // Another program's screen isn't what was selected.
        shared.feed(b"\x1b[?1049h");
        sync(&mut view);
        assert!(!view.has_selection());
        // Nor are the lines after a reset.
        shared.feed(b"\x1b[?1049lnew");
        sync(&mut view);
        view.select(two, &shared);
        shared.feed(b"\x1bcfresh");
        assert_ne!(view.selected_text(&shared).as_deref(), Some("two"));
        sync(&mut view);
        assert!(!view.has_selection());
    }

    #[test]
    fn a_link_leaves_with_its_text() {
        let shared = PaneShared::mock(4, 30);
        shared.feed(b"\x1b]8;;https://a.test/x;y=1\x07docs\x1b]8;;\x07 end");
        let mut view = TerminalView::new();
        let urls = |view: &mut TerminalView| {
            shared.mark_dirty();
            view.sync_if_dirty(&shared, crate::theme::TERM_STYLE);
            let urls: Vec<String> = view.links.iter().map(|l| l.url.clone()).collect();
            urls
        };
        assert_eq!(urls(&mut view), ["https://a.test/x;y=1"]);
        // A full-screen program over it, then back.
        shared.feed(b"\x1b[?1049h\x1b[Hdocs");
        assert!(urls(&mut view).is_empty());
        shared.feed(b"\x1b[?1049l");
        assert_eq!(urls(&mut view).len(), 1);
        shared.feed(b"\x1b[2J\x1b[Hother");
        assert!(urls(&mut view).is_empty());
        // One that wraps opens whole from each of its rows.
        shared.feed(b"\x1b[2J\x1b[Hsee https://wrap.test/a/long/path/of/it now");
        assert_eq!(urls(&mut view), ["https://wrap.test/a/long/path/of/it"; 2]);
    }

    #[test]
    fn a_title_keeps_its_semicolons_and_a_reset_forgets_the_program() {
        let shared = PaneShared::mock(4, 30);
        shared.feed(b"\x1b]2;a;b; c\x07\x1b[?1004h\x1b]133;A\x07$ ");
        let mut view = TerminalView::new();
        view.sync_if_dirty(&shared, crate::theme::TERM_STYLE);
        assert_eq!(view.title, "a;b; c");
        assert!(view.meta.focus_reporting && shared.prompts().len() == 1);
        shared.feed(b"\x1bc");
        view.sync_if_dirty(&shared, crate::theme::TERM_STYLE);
        assert!(!view.meta.focus_reporting && shared.prompts().is_empty());
    }

    #[test]
    fn a_title_that_only_names_the_program_is_none() {
        if cfg!(windows) {
            assert!(is_program(r"C:\Program Files\PowerShell\7\pwsh.exe"));
            assert!(is_program(r"C:\Windows\system32\CMD.EXE"));
        }
        for title in [
            "",
            "pwsh.exe",
            r"C:\code\halo",
            r"C:\Windows\system32\cmd.exe - git log",
            "vim notes.md",
        ] {
            assert!(!is_program(title), "{title}");
        }
    }

    #[test]
    fn bell_sets_flag_once_per_bell_and_clears() {
        let shared = PaneShared::mock(4, 20);
        let mut view = TerminalView::new();
        assert!(view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        assert!(!view.bell);
        assert_eq!(view.meta.bells, 0);
        // BEL (^G) rings the bell once.
        shared.feed(b"ding\x07");
        assert!(view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        assert!(view.bell);
        assert_eq!(view.meta.bells, 1);
        assert!(view.clear_bell());
        assert!(!view.bell);
        assert!(!view.clear_bell());
        // A resync with no new bell does not re-raise the flag.
        shared.mark_dirty();
        view.sync_if_dirty(&shared, crate::theme::TERM_STYLE);
        assert!(!view.bell);
        // Visual bell (ESC g) raises it too.
        shared.feed(b"\x1bg");
        view.sync_if_dirty(&shared, crate::theme::TERM_STYLE);
        assert!(view.bell);
        assert_eq!(view.meta.bells, 2);
    }

    #[test]
    fn sync_pulls_shell_integration_and_merges_osc8_links() {
        let shared = PaneShared::mock(4, 40);
        // OSC 7 working directory.
        shared.feed(b"\x1b]7;file:///home/dev/halo\x07");
        // A detected text link on row 0, an explicit OSC 8 link on row 1 (URL never printed).
        shared.feed(b"plain https://plain.test/a link\r\n");
        shared.feed(b"see \x1b]8;;https://rune.test/docs\x07docs\x1b]8;;\x07 here\r\n");
        // Prompt mark on row 2, running command set by 133;C.
        shared.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07cargo run\r\n\x1b]133;C;cargo run\x07");
        let mut view = TerminalView::new();
        assert!(view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        assert_eq!(view.cwd.as_deref(), Some("/home/dev/halo"));
        assert_eq!(view.command.as_deref(), Some("cargo run"));
        assert_eq!(shared.prompts(), vec![2]);
        // The explicit OSC 8 span covers exactly the linked cells (`docs`, cols 4-7 on row 1).
        assert!(
            view.links.iter().any(|l| l.url == "https://rune.test/docs"
                && l.row == 1
                && l.col == 4
                && l.len == 4)
        );
        // The detected link on row 0 survives the merge.
        assert!(
            view.links
                .iter()
                .any(|l| l.url == "https://plain.test/a" && l.row == 0 && l.col == 6)
        );
        // No other links were invented.
        assert_eq!(view.links.len(), 2);
    }

    #[test]
    fn sync_draws_vector_art_and_tracks_focus_reporting() {
        let shared = PaneShared::mock(4, 20);
        shared.feed("┌──┐\r\n│⠋ │\r\n└──┘".as_bytes());
        let mut view = TerminalView::new();
        assert!(view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        let art = view
            .handles()
            .iter()
            .filter(|r| r.overlay_shape().is_some())
            .count();
        assert_eq!(art, 3);
        // DECSET 1004 is not modeled by vt100; the unhandled-CSI callback tracks it.
        assert!(!view.meta.focus_reporting);
        assert_eq!(view.meta.focus_enables, 0);
        shared.feed(b"\x1b[?1004h");
        assert!(view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        assert!(view.meta.focus_reporting);
        assert_eq!(view.meta.focus_enables, 1);
        // A plain resync reports no change.
        assert!(!view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        // Disabling clears the flag but keeps the enable counter.
        shared.feed(b"\x1b[?1004l");
        assert!(view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        assert!(!view.meta.focus_reporting);
        assert_eq!(view.meta.focus_enables, 1);
        // Re-enabling bumps the counter; a combined DECSET (`?1;1004h`) enables too.
        shared.feed(b"\x1b[?1004h");
        assert!(view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        assert_eq!(view.meta.focus_enables, 2);
        shared.feed(b"\x1b[?1;1004h");
        assert!(view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        assert!(view.meta.focus_reporting);
        assert_eq!(view.meta.focus_enables, 3);
    }

    #[test]
    fn disabled_bell_acknowledges_without_ringing() {
        let shared = PaneShared::mock(4, 20);
        let mut view = TerminalView::new();
        view.bell_enabled = false;
        view.sync_if_dirty(&shared, crate::theme::TERM_STYLE);
        shared.feed(b"\x07");
        view.sync_if_dirty(&shared, crate::theme::TERM_STYLE);
        assert!(!view.bell);
        assert_eq!(view.meta.bells, 1);
        // Re-enabling later does not ring for the old bell; the next one rings.
        view.bell_enabled = true;
        assert!(!view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        assert!(!view.bell);
        shared.feed(b"\x07");
        view.sync_if_dirty(&shared, crate::theme::TERM_STYLE);
        assert!(view.bell);
    }

    #[test]
    fn sync_mirrors_kitty_keyboard_flags() {
        let shared = PaneShared::mock(4, 20);
        let mut view = TerminalView::new();
        assert!(view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        assert_eq!(view.meta.kitty_flags, 0); // legacy by default
        // `CSI > flags u` pushes an enhancement level onto the main-screen stack.
        shared.feed(b"\x1b[>9u"); // disambiguate + report all keys
        assert!(view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        assert_eq!(view.meta.kitty_flags, 9);
        // The alternate screen keeps an independent stack (an editor enhancing keys there
        // must not disturb the shell's level).
        shared.feed(b"\x1b[?1049h");
        assert!(view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        assert_eq!(view.meta.kitty_flags, 0);
        shared.feed(b"\x1b[>1u");
        assert!(view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        assert_eq!(view.meta.kitty_flags, 1);
        // Back on the main screen the pushed level is intact; popping restores legacy.
        shared.feed(b"\x1b[?1049l");
        assert!(view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        assert_eq!(view.meta.kitty_flags, 9);
        shared.feed(b"\x1b[<u");
        assert!(view.sync_if_dirty(&shared, crate::theme::TERM_STYLE));
        assert_eq!(view.meta.kitty_flags, 0);
    }
}
