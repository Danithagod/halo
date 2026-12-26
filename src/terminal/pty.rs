//! PTY + VT state shared between the UI thread and per-pane worker threads.
//!
//! One `PaneShared` owns the `vt100::Parser`, the PTY master (for resizes), the writer and the
//! child killer. A reader thread feeds parser output and wakes Rune through a `Waker`; a waiter
//! thread records the child's exit code. The UI thread only ever locks the parser briefly to sync
//! changed rows or scroll.
//!
//! The reader wakes the UI once per sync, not once per read: output that arrives while the pane is
//! already dirty joins the sync that is on its way. What a hidden pane needs the app to notice
//! (bells, clipboard writes) is mirrored in atomics, so polling one never takes the parser lock.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use rune::Waker;
use rune_json::{Value, json};

use crate::host::{self, Line};
use crate::plain::shown;
use crate::secret::Secret;
use crate::terminal::alerts::{Alert, Alerts};
use crate::terminal::commands::{Command, Commands, Origin};
use crate::terminal::integration::{self, Setup};
use crate::terminal::links;
use crate::terminal::osc::{self, Osc8Action, Osc8Span, ShellMark};

pub const SCROLLBACK_LINES: usize = 4000;

/// The longest title that is shown, in characters.
const TITLE_MAX: usize = 256;
/// Bytes of commands and their folders that a window gets when it takes a terminal up.
const STATE_TEXT: usize = 512 << 10;

/// Bytes read from the PTY at a time.
const READ_BUFFER: usize = 64 * 1024;

/// How long output may keep the parser from a window that waits for it, and how many bytes go in
/// before that is looked at: eight of them can ask for a screen full of work.
const TURN: Duration = Duration::from_millis(4);
const SLICE: usize = 256;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v).unwrap_or(NonZeroU16::MIN)
}

/// Clamp a CSI parameter to the flag byte width (saturation for out-of-range values).
fn flags_u8(v: u16) -> u8 {
    v.min(u8::MAX as u16) as u8
}

/// VT parser callbacks: captures the window title set by the shell (OSC 0/1/2), bell count,
/// OSC 52 clipboard writes, and shell integration / hyperlinks (OSC 7 / 8 / 133) via
/// `unhandled_osc`.
#[derive(Default)]
pub struct TermCallbacks {
    /// What the shell puts in its reports, when Halo set it up.
    key: Option<Secret>,
    /// It has done so. From then on, reports without it are from something else.
    signed: bool,
    /// The shell is that of a Linux system on Windows.
    linux: bool,
    /// The shell can't keep the key from the programs it starts.
    leaks_key: bool,
    pub title: String,
    pub bells: u64,
    pub clipboard: Option<String>,
    /// Messages, finished commands and progress.
    pub alerts: Alerts,
    /// Explicit OSC 8 hyperlink spans on the primary screen, by absolute line (capped).
    osc8_spans: VecDeque<Osc8Span>,
    /// Open OSC 8 link: (absolute line, start column, URL).
    osc8_open: Option<(usize, u16, String)>,
    /// Prompts drawn so far.
    prompts_seen: u64,
    /// OSC 133 prompt lines (absolute, ascending; capped).
    prompts: VecDeque<usize>,
    /// What the shell ran, with the same line numbers.
    commands: Commands,
    /// Where typing began: the line and column after the prompt.
    input: Option<(usize, u16)>,
    /// Fold the output of a finished command longer than this many lines (0 = never).
    fold_output: usize,
    /// Lines discarded from the top of the scrollback. Stored lines count from the first line
    /// ever written, so a scroll only bumps this instead of renumbering every mark.
    discarded: usize,
    /// How often lines got other numbers, or were cleared.
    pub relaid: u64,
    /// The folder or the running command changed since the window asked.
    moved: bool,
    /// Running command from OSC 133;C, cleared when it finishes (133;D) or a new prompt starts.
    pub command: Option<String>,
    /// Working directory from OSC 7 (`file://` URI).
    pub cwd: Option<String>,
    /// DECSET 1004 focus reporting enabled by the application (`CSI ? 1004 h` / `l`).
    pub focus_reporting: bool,
    /// Monotonic count of times the application turned focus reporting on.
    pub focus_enables: u64,
    /// Kitty keyboard protocol enhancement levels (independent main/alt stacks).
    pub kitty: crate::terminal::kitty::KittyKeyboard,
    /// Answers to what the program asked, written back as soon as its output is parsed.
    reply: Vec<u8>,
}

/// Stored OSC 8 hyperlink spans per pane (older spans are dropped first).
const MAX_OSC8_SPANS: usize = 64;
/// Stored OSC 133 prompt marks per pane.
const MAX_PROMPTS: usize = 512;
/// Lines of a folded output that stay in view at each end.
const FOLD_KEEP: usize = 5;

impl vt100::Callbacks for TermCallbacks {
    fn audible_bell(&mut self, _screen: &mut vt100::Screen) {
        self.bells = self.bells.wrapping_add(1);
    }

    fn reset(&mut self) {
        self.forget_marks();
        self.kitty = Default::default();
        self.focus_reporting = false;
    }

    fn visual_bell(&mut self, _screen: &mut vt100::Screen) {
        self.bells = self.bells.wrapping_add(1);
    }

    fn copy_to_clipboard(&mut self, _screen: &mut vt100::Screen, ty: &[u8], data: &[u8]) {
        if let Some(text) = crate::terminal::clipboard::decode_osc52(ty, data) {
            self.clipboard = Some(text);
        }
    }

    fn on_scroll(&mut self, _contents: vt100::capture::RowContents<'_>, alternate_screen: bool) {
        // A scrollback row was discarded: every stored absolute line shifts down by one
        // (and the oldest line — now gone from the buffer — is dropped).
        if alternate_screen {
            return;
        }
        self.discarded += 1;
        while self
            .osc8_spans
            .front()
            .is_some_and(|s| s.line < self.discarded)
        {
            self.osc8_spans.pop_front();
        }
        while self
            .prompts
            .front()
            .is_some_and(|&line| line < self.discarded)
        {
            self.prompts.pop_front();
        }
        self.commands.drop_above(self.discarded);
    }

    fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        match params.first().copied().unwrap_or_default() {
            b"7" => self.folder(params, 1),
            b"8" => self.osc8(screen, params),
            // The folder, as ConEmu and Windows Terminal profiles send it.
            b"9" if params.get(1) == Some(&b"9".as_slice()) => self.folder(params, 2),
            b"9" => self.alerts.osc9(params),
            b"99" => self.alerts.osc99(params),
            b"777" => self.alerts.osc777(params),
            b"133" => {
                let (key, params) = osc::take_key(params, 2);
                if let Some(origin) = self.reporter(key) {
                    let running = self.command.is_some();
                    self.shell_mark(screen, &params, origin);
                    self.moved |= running || self.command.is_some();
                } else if key.is_none() && params.get(1) == Some(&b"A".as_slice()) {
                    // A shell inside the shell, on another computer for instance. Its prompts can
                    // still be jumped to.
                    self.prompt_line(screen);
                }
            }
            _ => {}
        }
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        _i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        // Kitty keyboard protocol: push (`CSI > flags u`), pop (`CSI < count u`),
        // set (`CSI = flags ; mode u`) and query (`CSI ? u`). vt100 does not model these,
        // so they arrive here with the private marker in `i1` and final `u`.
        if c == 'u' {
            let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
            let alt = screen.alternate_screen();
            match i1 {
                Some(b'>') => self.kitty.push(flags_u8(first), alt),
                // `CSI < count u` — count omitted (or zero) pops a single level.
                Some(b'<') => self.kitty.pop(first.max(1), alt),
                Some(b'=') => {
                    let mode = params.get(1).and_then(|p| p.first()).copied().unwrap_or(1);
                    self.kitty.set(flags_u8(first), mode as u8, alt);
                }
                // The query is `CSI ? u` with no numeric parameter (vte hands the omitted
                // parameter through as a lone 0).
                Some(b'?') if params.iter().all(|p| p.is_empty() || p.first() == Some(&0)) => {
                    self.reply.extend(self.kitty.query(alt));
                }
                _ => {}
            }
            return;
        }
        // Questions about the terminal. Windows' console host asks where the cursor is before it
        // prints anything, so a shell stays blank until this answers.
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, c, first) {
            (None, 'n', 5) => self.reply.extend(b"\x1b[0n"),
            (None | Some(b'?'), 'n', 6) => {
                let (row, col) = screen.cursor_position();
                let private = if i1.is_some() { "?" } else { "" };
                // A cursor waiting to wrap is still in the last column.
                let col = (col + 1).min(screen.size().1.get());
                self.reply
                    .extend(format!("\x1b[{private}{};{col}R", row + 1).bytes());
            }
            // A VT220 with colors.
            (None, 'c', 0) => self.reply.extend(b"\x1b[?62;22c"),
            (Some(b'>'), 'c', 0) => self.reply.extend(b"\x1b[>0;0;0c"),
            _ => {}
        }
        // DECSET/DECRST modes vt100 doesn't model: `CSI ? 1004 h|l` toggles focus reporting.
        if i1 == Some(b'?')
            && matches!(c, 'h' | 'l')
            && params.iter().any(|p| p.first() == Some(&1004))
        {
            let on = c == 'h';
            self.focus_reporting = on;
            if on {
                self.focus_enables = self.focus_enables.wrapping_add(1);
            }
        }
    }

    fn set_window_title(&mut self, _screen: &mut vt100::Screen, title: &[u8]) {
        if let Ok(s) = std::str::from_utf8(title) {
            self.set_title(s);
        }
    }

    fn set_window_icon_name(&mut self, _screen: &mut vt100::Screen, name: &[u8]) {
        if self.title.is_empty()
            && let Ok(s) = std::str::from_utf8(name)
        {
            self.set_title(s);
        }
    }
}

impl TermCallbacks {
    /// An empty one takes back the last.
    fn set_title(&mut self, title: &str) {
        let title: String = title.trim().chars().take(TITLE_MAX).collect();
        self.title = shown(&title).into_owned();
    }

    /// Who a report is from, by the `key` in it. `None` when it isn't to be believed at all.
    fn reporter(&mut self, key: Option<&[u8]>) -> Option<Origin> {
        match key {
            Some(key) => {
                let own = self.key.as_ref().is_some_and(|k| k.is(key));
                self.signed |= own;
                own.then_some(if self.leaks_key {
                    Origin::Claimed
                } else {
                    Origin::Shell
                })
            }
            None => (!self.signed).then_some(Origin::Claimed),
        }
    }

    /// OSC 7 and OSC 9;9: the folder the shell is in. The key is at `at`.
    fn folder(&mut self, params: &[&[u8]], at: usize) {
        let (key, params) = osc::take_key(params, at);
        let origin = self.reporter(key);
        let folder = origin.and_then(|o| osc::folder(&params, o == Origin::Shell, self.linux));
        if folder.is_some() && self.cwd != folder {
            self.moved = true;
            self.cwd = folder;
        }
    }

    /// The line at the top of the view, counted from the first line ever written.
    pub fn top_line(&self, screen: &vt100::Screen) -> usize {
        self.discarded + screen.scrollback_len() - screen.scrollback()
    }

    /// Lines gone from the top of the scrollback.
    pub fn discarded(&self) -> usize {
        self.discarded
    }

    /// Explicit hyperlink spans, by absolute line (0 = oldest line still in the scrollback).
    pub fn osc8_spans(&self) -> impl Iterator<Item = Osc8Span> + '_ {
        self.osc8_spans.iter().map(|s| Osc8Span {
            line: s.line - self.discarded,
            ..s.clone()
        })
    }

    /// Prompt lines, ascending, by absolute line (0 = oldest line still in the scrollback).
    pub fn prompts(&self) -> Vec<usize> {
        self.prompts
            .iter()
            .map(|&line| line - self.discarded)
            .collect()
    }

    /// Drop every stored line position, after the lines themselves were cleared.
    pub fn forget_marks(&mut self) {
        self.osc8_spans.clear();
        self.osc8_open = None;
        self.prompts.clear();
        self.commands.clear();
        self.input = None;
        self.relaid += 1;
    }

    /// The command `line` belongs to, or the latest one. Its lines count from the oldest line
    /// still in the scrollback, like `line`.
    pub fn command_at(&self, line: Option<usize>) -> Option<Command> {
        let command = match line {
            Some(line) => self.commands.at(line + self.discarded),
            None => self.commands.last(),
        }?;
        let place = |line: usize| line.saturating_sub(self.discarded);
        Some(Command {
            prompt: place(command.prompt),
            start: place(command.start),
            end: command.end.map(place),
            ..command.clone()
        })
    }

    /// The latest command, running or not.
    pub fn last_command(&self) -> Option<&Command> {
        self.commands.last()
    }

    /// The row and command of every prompt among `rows` lines from `top` on.
    pub fn prompt_rows(&self, top: usize, rows: u16) -> impl Iterator<Item = (u16, &Command)> {
        let top = top + self.discarded;
        let lines = top..top + usize::from(rows);
        self.commands
            .prompts_in(lines)
            .filter_map(move |c| Some((c.prompt.checked_sub(top)?.try_into().ok()?, c)))
    }

    /// Follow the lines to where a width change wrapped them (see `Screen::take_moved`).
    fn move_marks(&mut self, moved: &[Option<usize>]) {
        self.relaid += 1;
        let top = self.discarded;
        let place = |line: usize| Some(moved.get(line.checked_sub(top)?).copied().flatten()? + top);
        self.prompts = self.prompts.iter().filter_map(|&l| place(l)).collect();
        self.commands.relocate(top, place);
        self.input = self.input.and_then(|(line, col)| Some((place(line)?, col)));
        // A link's columns only hold while its line isn't wrapped again, and most links are
        // found again from their text.
        self.osc8_spans.clear();
        self.osc8_open = None;
    }

    /// What isn't on the screen, for a terminal that gets this one's [`vt100::Screen::replay`].
    /// Lines count from the oldest one in the scrollback.
    pub fn state(&self) -> Value {
        let place = |line: usize| line.saturating_sub(self.discarded);
        let millis = |d: Duration| d.as_millis() as u64;
        let mut room = STATE_TEXT;
        let fits = |c: &&Command| {
            let size = c.text.len() + c.cwd.as_ref().map_or(0, String::len);
            room.checked_sub(size).map(|left| room = left).is_some()
        };
        let mut commands: Vec<Value> = (self.commands.iter().rev())
            .take_while(fits)
            .map(|c| {
                json!({
                    "text": c.text.as_str(),
                    "origin": c.origin.name(),
                    "cwd": c.cwd.clone(),
                    "prompt": place(c.prompt),
                    "start": place(c.start),
                    "end": c.end.map(place),
                    "status": c.status,
                    "took": c.took.map(millis),
                    "ago": millis(c.began.elapsed()),
                })
            })
            .collect();
        commands.reverse();
        let links: Vec<Value> = self
            .osc8_spans()
            .map(|s| {
                json!({ "line": s.line, "col": s.col, "len": s.len, "url": s.url, "text": s.text })
            })
            .collect();
        let input = self
            .input
            .filter(|(line, _)| *line >= self.discarded)
            .map(|(line, col)| json!([place(line), col]));
        let (main, alt) = self.kitty.stacks();
        json!({
            "key": self.key.as_ref().map(Secret::text),
            "signed": self.signed,
            "title": self.title.as_str(),
            "cwd": self.cwd.clone(),
            "command": self.command.clone(),
            "prompts_seen": self.prompts_seen,
            "prompts": self.prompts(),
            "commands": commands,
            "links": links,
            "input": input,
            "focus": self.focus_reporting,
            "keys": json!([main, alt]),
        })
    }

    /// Take over what [`Self::state`] wrote, after the replay, which had `most` lines or fewer.
    fn set_state(&mut self, state: &Value, most: usize) {
        use std::time::{Duration, Instant};
        let get = |of: &Value, key: &str| of.get(key).cloned().unwrap_or(Value::Null);
        let text = |of: &Value, key: &str| get(of, key).as_str().map(String::from);
        // More than any count gets to, and little enough to add to.
        let count = |n: &Value| n.as_u64().filter(|n| *n < 1 << 48);
        let number = |of: &Value, key: &str| count(&get(of, key));
        // Whatever goes through the lines of a command has to come to an end.
        let line = |of: &Value, key: &str| number(of, key).map(|n| most.min(n as usize));
        let list = |key: &str| state.get(key).and_then(Value::as_array).unwrap_or_default();
        self.key = text(state, "key").and_then(|k| Secret::read(&k));
        self.signed = get(state, "signed").as_bool().unwrap_or(false);
        self.title = text(state, "title").unwrap_or_default();
        self.cwd = text(state, "cwd");
        self.command = text(state, "command");
        self.moved = true;
        self.prompts_seen = number(state, "prompts_seen").unwrap_or(0);
        self.prompts = (list("prompts").iter())
            .filter_map(|n| Some(most.min(count(n)? as usize)))
            .collect();
        self.commands = Commands::from_list(list("commands").iter().filter_map(|c| {
            let ago = Duration::from_millis(number(c, "ago")?);
            Some(Command {
                text: text(c, "text")?,
                origin: Origin::from_name(&text(c, "origin")?)?,
                cwd: text(c, "cwd"),
                prompt: line(c, "prompt")?,
                start: line(c, "start")?,
                end: line(c, "end"),
                status: get(c, "status").as_i64().and_then(|n| n.try_into().ok()),
                took: number(c, "took").map(Duration::from_millis),
                began: Instant::now().checked_sub(ago).unwrap_or_else(Instant::now),
            })
        }));
        self.osc8_spans = (list("links").iter())
            .filter_map(|s| {
                Some(Osc8Span {
                    line: line(s, "line")?,
                    col: number(s, "col")?.try_into().ok()?,
                    len: number(s, "len")?.try_into().ok()?,
                    url: text(s, "url")?,
                    text: text(s, "text")?,
                })
            })
            .collect();
        self.input = match list("input") {
            [line, col] => count(line)
                .zip(col.as_u64())
                .and_then(|(l, c)| Some((most.min(l as usize), c.try_into().ok()?))),
            _ => None,
        };
        self.focus_reporting = get(state, "focus").as_bool().unwrap_or(false);
        self.focus_enables = u64::from(self.focus_reporting);
        if let [main, alt] = list("keys") {
            let flags = |stack: &Value| {
                let stack = stack.as_array().unwrap_or_default();
                stack
                    .iter()
                    .filter_map(|n| n.as_u64()?.try_into().ok())
                    .collect()
            };
            self.kitty.set_stacks(flags(main), flags(alt));
        }
        // Lines this terminal has no room for.
        let top = self.discarded;
        self.osc8_spans.retain(|s| s.line >= top);
        self.prompts.retain(|line| *line >= top);
        self.commands.drop_above(top);
    }

    /// The cursor's line, counted from the first line ever written.
    fn cursor_line(&self, screen: &vt100::Screen) -> usize {
        self.discarded + screen.scrollback_len() + usize::from(screen.cursor_position().0)
    }

    /// Attribute cells written between `OSC 8 ; ; URI` and the closing `OSC 8 ; ; ST` to the
    /// URL. vt100 does not model hyperlinks, so the span is recovered from the cursor position
    /// at open and close (single-row links only; wrapped links fall back to text detection).
    fn osc8(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        // Alternate-screen applications don't map onto scrollback absolute lines.
        if screen.alternate_screen() {
            return;
        }
        match osc::osc8(params) {
            Osc8Action::Open(url) => {
                let (_, col) = screen.cursor_position();
                let line = self.cursor_line(screen);
                self.osc8_open = Some((line, col, url));
            }
            Osc8Action::Close => {
                let Some((line, col0, url)) = self.osc8_open.take() else {
                    return;
                };
                let (_, col) = screen.cursor_position();
                if self.cursor_line(screen) == line && col > col0 {
                    let row = screen.cursor_position().0;
                    let text = links::text_of(screen.row_cells(row), col0, col - col0);
                    // What is printed over a link takes its place.
                    self.osc8_spans
                        .retain(|s| s.line != line || s.col >= col || s.col + s.len <= col0);
                    self.osc8_spans.push_back(Osc8Span {
                        line,
                        col: col0,
                        len: col - col0,
                        url,
                        text,
                    });
                    if self.osc8_spans.len() > MAX_OSC8_SPANS {
                        self.osc8_spans.pop_front();
                    }
                }
            }
            Osc8Action::Ignore => {}
        }
    }

    /// Remember the cursor's line as one to jump to.
    fn prompt_line(&mut self, screen: &vt100::Screen) {
        if screen.alternate_screen() {
            return;
        }
        let line = self.cursor_line(screen);
        // The screen was cleared: what was here is gone.
        while self.prompts.back().is_some_and(|&last| last > line) {
            self.prompts.pop_back();
        }
        if self.prompts.back() != Some(&line) {
            self.prompts.push_back(line);
            if self.prompts.len() > MAX_PROMPTS {
                self.prompts.pop_front();
            }
        }
    }

    /// OSC 133 prompt / command marks.
    fn shell_mark(&mut self, screen: &mut vt100::Screen, params: &[&[u8]], origin: Origin) {
        match osc::osc133(params) {
            Some(ShellMark::PromptStart) => {
                self.command = None;
                self.prompts_seen += 1;
                if !screen.alternate_screen() {
                    let line = self.cursor_line(screen);
                    self.commands.finish(line, None);
                    self.commands.prompt_at(line);
                    self.prompt_line(screen);
                }
            }
            Some(ShellMark::InputStart) => {
                self.input = (!screen.alternate_screen())
                    .then(|| (self.cursor_line(screen), screen.cursor_position().1));
            }
            Some(mark @ (ShellMark::CommandRun(_) | ShellMark::CommandMaybe(_))) => {
                let (text, origin) = match mark {
                    ShellMark::CommandRun(Some(text)) => (Some(text), origin),
                    ShellMark::CommandMaybe(sent) => {
                        let typed = self.typed(screen);
                        let same = typed.as_ref() == Some(&sent);
                        (typed, if same { origin } else { Origin::Screen })
                    }
                    _ => (self.typed(screen), Origin::Screen),
                };
                if !screen.alternate_screen() {
                    let line = self.cursor_line(screen);
                    let prompt = self.prompts.back().copied().unwrap_or(line);
                    self.commands
                        .begin(text.clone(), origin, self.cwd.clone(), prompt, line);
                }
                self.command = Some(shown(text.as_deref().unwrap_or("command")).into_owned());
            }
            Some(ShellMark::CommandDone(status)) => {
                self.command = None;
                // What the program switched on for itself doesn't stay on when it can't switch it
                // off any more. The shell would get the mouse as text, and a paste of several
                // lines as if it could tell it from typing.
                screen.forget_modes();
                self.kitty = Default::default();
                // Windows' console host wants to know the focus for itself, and says so once.
                self.focus_reporting &= cfg!(windows);
                if screen.alternate_screen() {
                    return;
                }
                // Output that doesn't end its last line leaves the cursor in it.
                let line = self.cursor_line(screen) + usize::from(screen.cursor_position().1 > 0);
                let ended = self.commands.finish(line, status);
                if let Some(c) = ended {
                    self.alerts.push(Alert::Finished {
                        command: c.text.clone(),
                        status,
                        took: c.took.unwrap_or_default(),
                    });
                }
                let lines = ended.map(|c| (c.start, line));
                if let Some((start, end)) = lines.filter(|_| self.fold_output > 0)
                    && end.saturating_sub(start) > self.fold_output.max(2 * FOLD_KEEP + 1)
                {
                    self.fold(
                        screen,
                        start.saturating_sub(self.discarded),
                        end - self.discarded,
                    );
                }
            }
            None => {}
        }
    }

    fn unfold(&mut self, screen: &mut vt100::Screen, line: usize) -> bool {
        let shown = screen.unfold(line);
        if let Some(moved) = screen.take_moved() {
            self.move_marks(&moved);
        }
        shown
    }

    /// There is text after the prompt that hasn't been run.
    pub fn is_typing(&self, screen: &vt100::Screen) -> bool {
        let at = (self.cursor_line(screen), screen.cursor_position().1);
        self.input.is_some_and(|input| input != at)
    }

    /// What is on the screen after the prompt, for shells that don't say what they run.
    fn typed(&self, screen: &vt100::Screen) -> Option<String> {
        let (line, col) = self.input?;
        let from = line.checked_sub(self.discarded)?;
        let to = self.cursor_line(screen) - self.discarded;
        // A command that takes more lines than this is a paste.
        let text = screen.lines(from..to.clamp(from + 1, from + 50));
        let text: String = (text.chars().skip(col.into()))
            .take(osc::COMMAND_MAX)
            .collect();
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_string())
    }

    /// Fold the output of every finished command that is long enough.
    fn fold_finished(&mut self, screen: &mut vt100::Screen) {
        let mut i = 0;
        while self.fold_output > 0 {
            let lines = |c: &Command| (c.start, c.end.unwrap_or(c.start));
            let Some((start, end)) = self.commands.iter().nth(i).map(lines) else {
                return;
            };
            let long = end.saturating_sub(start) > self.fold_output.max(2 * FOLD_KEEP + 1);
            if long && start >= self.discarded {
                self.fold(screen, start - self.discarded, end - self.discarded);
            }
            i += 1;
        }
    }

    /// Fold the middle of the output on lines `start..end`, as far as it is in the scrollback.
    fn fold(&mut self, screen: &mut vt100::Screen, start: usize, end: usize) -> bool {
        let lines = start + FOLD_KEEP..end.saturating_sub(FOLD_KEEP);
        let folded = screen.fold(lines, |n| format!("··· {n} lines, click to show them"));
        if let Some(moved) = screen.take_moved() {
            self.move_marks(&moved);
        }
        folded
    }
}

pub type TermParser = vt100::Parser<TermCallbacks>;

pub struct PaneShared {
    parser: Mutex<TermParser>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    killer: Mutex<Option<Box<dyn ChildKiller + Send + Sync>>>,
    dirty: AtomicBool,
    /// The UI thread is waiting for the parser. The reader holds off re-taking the lock, so
    /// a flood of output can't starve a frame.
    ui_waiting: AtomicBool,
    /// Bells rung so far, and whether a clipboard write is waiting ([`Self::take_clipboard`]).
    bells: AtomicU64,
    clipboard_ready: AtomicBool,
    alerts_ready: AtomicBool,
    moved: AtomicBool,
    /// Times output arrived.
    output: AtomicU64,
    /// Prompts seen when a command was last typed for a script.
    prompts_before: AtomicU64,
    began: Instant,
    exit_code: Mutex<Option<i32>>,
    /// The shell's process id, or 0.
    process: AtomicU32,
    /// The shell belongs to the background host, at the other end of `line`.
    hosted: AtomicBool,
    /// Bells, messages and clipboard writes are for someone else to notice.
    muted: AtomicBool,
    line: Mutex<Line>,
    /// In the host: the window that shows this terminal.
    tap: Mutex<Option<Arc<host::Stream>>>,
    /// The PTY is closed and everything from it has been read.
    drained: AtomicBool,
    /// Someone has said how large it should be.
    sized: AtomicBool,
    waker: Waker,
    cols: AtomicU16,
    rows: AtomicU16,
    live: bool,
    /// Bytes written to a mock pane's "PTY" (tests assert what would reach the application).
    #[cfg(test)]
    written: Mutex<Vec<u8>>,
}

/// How to start a shell.
pub struct Launch<'a> {
    /// The program from the settings. `None` finds one; `HALO_SHELL` wins over both.
    pub program: Option<&'a str>,
    /// The folder to start in. `None` is Halo's own.
    pub cwd: Option<&'a std::path::Path>,
    /// Lines to keep.
    pub scrollback: usize,
    /// Set the shell up to say where its prompts and commands are.
    pub integrate: bool,
    /// How its prompt looks, by its name in [`crate::prompt::STYLES`].
    pub prompt: &'a str,
    pub env: Vec<(&'static str, String)>,
    /// Text to put in the scrollback first (see [`Screen::replay_lines`]).
    ///
    /// [`Screen::replay_lines`]: vt100::Screen::replay_lines
    pub above: Option<String>,
}

impl Launch<'_> {
    /// The programs to try, in this order, until one starts. Those that Halo can set up put `key`
    /// in what they report.
    pub fn commands(&self, key: Option<&Secret>) -> Vec<CommandBuilder> {
        let folder = self.integrate.then(integration::folder).flatten();
        shell_candidates(self.program)
            .into_iter()
            .map(|(program, args)| {
                let mut setup = Setup::default();
                // By its full path: Windows would also look for the name in the folder Halo was
                // started in.
                let program = find_program(&program);
                if self.integrate {
                    setup = integration::setup(&program, folder.as_deref(), self.prompt, key);
                }
                setup.args.splice(..0, args);
                setup.env.extend(self.env.iter().cloned());
                command(&program, &setup, self.cwd)
            })
            .collect()
    }
}

/// Whether the user has asked for programs without colors, and not only the program that started
/// Halo. Some tools set this for all they start, and PowerShell then takes the colors out of its
/// prompt.
#[cfg(windows)]
fn no_color_is_the_users() -> bool {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let machine = "System\\CurrentControlSet\\Control\\Session Manager\\Environment";
    [
        (HKEY_CURRENT_USER, "Environment"),
        (HKEY_LOCAL_MACHINE, machine),
    ]
    .into_iter()
    .any(|(root, folder)| {
        let set = winreg::RegKey::predef(root).open_subkey(folder);
        set.is_ok_and(|set| set.get_raw_value("NO_COLOR").is_ok())
    })
}

/// Elsewhere there is no telling who has set it.
#[cfg(not(windows))]
fn no_color_is_the_users() -> bool {
    true
}

fn command(
    program: &std::path::Path,
    setup: &Setup,
    cwd: Option<&std::path::Path>,
) -> CommandBuilder {
    let mut cmd = CommandBuilder::new(program);
    #[cfg(target_os = "macos")]
    {
        // Finder and the Dock supply neither a login shell's PATH nor Terminal's locale.
        let name = shell_label(&program.to_string_lossy());
        if matches!(name.as_str(), "zsh" | "fish") || (name == "bash" && setup.args.is_empty()) {
            cmd.arg("-l");
        }
        if ["LANG", "LC_ALL", "LC_CTYPE"]
            .iter()
            .all(|key| std::env::var_os(key).is_none_or(|s| s.is_empty()))
        {
            cmd.env("LANG", "en_US.UTF-8");
        }
    }
    cmd.args(&setup.args);
    // portable-pty takes the first letter off each, and stops the program when there is none.
    if let Some(ends) = std::env::var_os("PATHEXT") {
        let ends = ends.to_string_lossy();
        let ends: Vec<&str> = ends.split(';').filter(|e| e.starts_with('.')).collect();
        cmd.env("PATHEXT", ends.join(";"));
    }
    // Of the Halo that this one was started in.
    for name in ["HALO_PIPE", "HALO_TOKEN", "HALO_KEY", "HALO_PANE"] {
        cmd.env_remove(name);
    }
    #[cfg(target_os = "macos")]
    cmd.env_remove("HALO_PIPE_DIR");
    if !no_color_is_the_users() {
        cmd.env_remove("NO_COLOR");
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "Halo");
    for (key, value) in &setup.env {
        cmd.env(key, value);
    }
    if let Some(dir) = cwd
        .map(std::path::Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
    {
        cmd.cwd(dir);
    }
    cmd
}

/// A program in a pseudo terminal that nothing reads yet.
pub struct Pty {
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
}

impl Pty {
    pub fn open(cmd: CommandBuilder, rows: u16, cols: u16) -> Result<Self, String> {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("openpty: {e}"))?;
        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("spawn: {e}"))?;
        // The slave handle must be dropped so the reader sees EOF when the shell exits.
        drop(pair.slave);
        Ok(Self {
            reader: pair
                .master
                .try_clone_reader()
                .map_err(|e| format!("reader: {e}"))?,
            writer: pair
                .master
                .take_writer()
                .map_err(|e| format!("writer: {e}"))?,
            master: pair.master,
            child,
        })
    }

    /// Open the first of `commands` that starts.
    pub fn first(commands: Vec<CommandBuilder>, rows: u16, cols: u16) -> Result<Self, String> {
        let mut errors: Vec<String> = Vec::new();
        for cmd in commands {
            let program = cmd.get_argv().first().map(|p| p.to_string_lossy());
            let program = program.unwrap_or_default().into_owned();
            // Windows would look for it in the folder this runs in.
            if cfg!(windows) && !std::path::Path::new(&program).is_absolute() {
                errors.push(format!("{program}: not found"));
                continue;
            }
            match Self::open(cmd, rows, cols) {
                Ok(pty) => return Ok(pty),
                Err(e) => errors.push(format!("{program}: {e}")),
            }
        }
        Err(errors.join(" | "))
    }

    pub fn process_id(&self) -> Option<u32> {
        self.child.process_id()
    }
}

impl PaneShared {
    fn new(rows: u16, cols: u16, scrollback: usize, waker: Waker, live: bool) -> Arc<Self> {
        let (rows, cols) = (rows.max(1), cols.max(1));
        let parser = vt100::Parser::new_with_callbacks(
            nz(rows),
            nz(cols),
            scrollback,
            TermCallbacks::default(),
        );
        Arc::new(Self {
            parser: Mutex::new(parser),
            writer: Mutex::new(None),
            master: Mutex::new(None),
            killer: Mutex::new(None),
            dirty: AtomicBool::new(true),
            ui_waiting: AtomicBool::new(false),
            bells: AtomicU64::new(0),
            clipboard_ready: AtomicBool::new(false),
            alerts_ready: AtomicBool::new(false),
            // What a restored terminal starts with is news too.
            moved: AtomicBool::new(true),
            output: AtomicU64::new(0),
            prompts_before: AtomicU64::new(0),
            began: Instant::now(),
            exit_code: Mutex::new(None),
            process: AtomicU32::new(0),
            hosted: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            line: Mutex::default(),
            tap: Mutex::new(None),
            drained: AtomicBool::new(false),
            sized: AtomicBool::new(false),
            waker,
            cols: AtomicU16::new(cols),
            rows: AtomicU16::new(rows),
            live,
            #[cfg(test)]
            written: Mutex::new(Vec::new()),
        })
    }

    /// A parser-only pane for deterministic headless scenes and tests.
    pub fn mock(rows: u16, cols: u16) -> Arc<Self> {
        Self::mock_as(rows, cols, false)
    }

    /// A pane that counts as live but has no shell behind it.
    #[cfg(test)]
    pub fn mock_live(rows: u16, cols: u16) -> Arc<Self> {
        Self::mock_as(rows, cols, true)
    }

    fn mock_as(rows: u16, cols: u16, live: bool) -> Arc<Self> {
        let waker: Waker = Arc::new(|| {});
        Self::new(rows, cols, SCROLLBACK_LINES, waker, live)
    }

    /// A mock pane with a small scrollback capacity, for tests that exercise overflow shifts.
    #[cfg(test)]
    pub fn mock_with_scrollback(rows: u16, cols: u16, scrollback: usize) -> Arc<Self> {
        let waker: Waker = Arc::new(|| {});
        Self::new(rows, cols, scrollback, waker, false)
    }

    /// Start a shell in a PTY of its own.
    pub fn spawn(
        rows: u16,
        cols: u16,
        waker: Waker,
        launch: &Launch<'_>,
    ) -> Result<Arc<Self>, String> {
        let key = Secret::new().ok();
        let tries = launch.commands(key.as_ref());
        let shared = Self::blank(rows, cols, launch.scrollback, waker);
        shared.expect(key, &tries);
        let pty = Pty::first(tries, rows, cols)?;
        shared.put_above(launch.above.as_deref());
        shared.run(pty);
        Ok(shared)
    }

    /// The shell is one of `tries`, and was given this `key` to put in its reports.
    pub fn expect(&self, key: Option<Secret>, tries: &[CommandBuilder]) {
        let program = tries.first().and_then(|t| t.get_argv().first());
        let mut parser = lock(&self.parser);
        let term = parser.callbacks_mut();
        term.key = key;
        term.linux = program.is_some_and(|p| integration::runs_linux(p.as_ref()));
        term.leaks_key = program.is_some_and(|p| integration::leaks_key(p.as_ref()));
    }

    /// What a shell that Halo set up puts in its reports.
    #[cfg(test)]
    pub fn give_key(&self) -> String {
        let key = Secret::new().unwrap();
        let part = format!("halo={};", key.text());
        self.expect(Some(key), &[]);
        part
    }

    /// Put `text` in the scrollback of a terminal that is still blank.
    pub fn put_above(&self, text: Option<&str>) {
        if let Some(text) = text {
            // A shell on Windows starts by clearing the screen, so all of it has to be above.
            let past = "\r\n".repeat(self.wanted_size().1.into());
            self.feed(
                format!("{text}\x1b[m\r\n\x1b[2m--- restored ---\x1b[m{past}\x1b[H").as_bytes(),
            );
        }
    }

    /// A pane whose shell the background host keeps, or takes up again. It is there at once; a
    /// thread connects it, and what is typed until then waits. Without a host the shell runs here.
    pub fn hosted(
        rows: u16,
        cols: u16,
        waker: Waker,
        launch: &Launch<'_>,
        seat: host::Seat,
    ) -> Arc<Self> {
        let shared = Self::blank(rows, cols, launch.scrollback, waker);
        shared.hosted.store(true, Ordering::Release);
        shared.put_above(launch.above.as_deref());
        let key = Secret::new().ok();
        let (pane, commands) = (Arc::clone(&shared), launch.commands(key.as_ref()));
        shared.expect(key.clone(), &commands);
        let (scrollback, above) = (launch.scrollback, launch.above.clone());
        let thread = thread::Builder::new().name("halo-pane".into());
        if let Err(e) = thread
            .spawn(move || host::link::run(&pane, &seat, commands, key.as_ref(), scrollback, above))
        {
            shared.fail(&e.to_string());
        }
        shared
    }

    /// A live pane with nothing behind it yet.
    pub fn blank(rows: u16, cols: u16, scrollback: usize, waker: Waker) -> Arc<Self> {
        let shared = Self::new(rows, cols, scrollback.max(1), waker, true);
        lock(&shared.parser)
            .screen_mut()
            .set_keep_top(cfg!(windows));
        shared
    }

    /// Say in the pane that there is no shell.
    pub fn fail(&self, problem: &str) {
        self.feed(
            format!("\x1b[1;31mHalo could not start a shell.\x1b[0m\r\n{problem}\r\n").as_bytes(),
        );
        self.ended(-1);
    }

    /// Read what the program in `pty` prints, and wait for its end, each on a thread.
    pub fn run(self: &Arc<Self>, pty: Pty) {
        let Pty {
            mut reader,
            writer,
            master,
            mut child,
        } = pty;
        self.hosted.store(false, Ordering::Release);
        *lock(&self.writer) = Some(writer);
        *lock(&self.master) = Some(master);
        *lock(&self.killer) = Some(child.clone_killer());
        self.set_process_id(child.process_id());

        // Reader thread: PTY bytes → parser → dirty + wake.
        let shared = Arc::clone(self);
        let reads = thread::Builder::new()
            .name("halo-pty-read".into())
            .spawn(move || {
                // The host sends the output on with this in front of it.
                let mut buf = vec![0u8; host::HEAD + READ_BUFFER];
                while let Ok(n @ 1..) = reader.read(&mut buf[host::HEAD..]) {
                    // Held until it is parsed too, so that a window that attaches now misses
                    // nothing and sees nothing twice.
                    let mut tap = lock(&shared.tap);
                    if let Some(window) = tap.as_ref() {
                        host::head(&mut buf, host::OUTPUT, n);
                        if (&**window).write_all(&buf[..host::HEAD + n]).is_err() {
                            *tap = None;
                        }
                    }
                    shared.feed(&buf[host::HEAD..host::HEAD + n]);
                }
                shared.drained.store(true, Ordering::Release);
                shared.wake();
            });

        // Waiter thread: record exit code once the shell ends.
        let shared = Arc::clone(self);
        let waits = thread::Builder::new()
            .name("halo-pty-wait".into())
            .spawn(move || {
                let code = match child.wait() {
                    Ok(status) => status.exit_code() as i32,
                    Err(_) => -1,
                };
                *lock(&shared.exit_code) = Some(code);
                if let Some(window) = lock(&shared.tap).as_ref() {
                    let _ = (&**window).write_all(&host::frame(host::EXIT, &code.to_le_bytes()));
                }
                shared.wake();
            });
        if let Err(e) = reads.and(waits) {
            // Nobody would see what it prints, or that it has ended.
            if let Some(killer) = lock(&self.killer).as_mut() {
                let _ = killer.kill();
            }
            self.fail(&format!("There are too many threads already: {e}"));
        }
    }

    #[cfg(test)]
    fn try_spawn(
        (rows, cols): (u16, u16),
        waker: Waker,
        program: &str,
        setup: &Setup,
        scrollback: usize,
        cwd: Option<&std::path::Path>,
        key: Option<Secret>,
    ) -> Result<Arc<Self>, String> {
        let pty = Pty::open(command(program.as_ref(), setup, cwd), rows, cols)?;
        let shared = Self::blank(rows, cols, scrollback, waker);
        shared.expect(key, &[]);
        shared.run(pty);
        Ok(shared)
    }

    /// The shell ended.
    pub fn ended(&self, code: i32) {
        *lock(&self.exit_code) = Some(code);
        self.wake();
    }

    // ── The background host ─────────────────────────────────────────────────

    /// The shell goes on when the window closes.
    pub fn is_hosted(&self) -> bool {
        self.hosted.load(Ordering::Acquire)
    }

    /// In the host: the window hears the same output, and acts on it.
    pub fn mute(&self) {
        self.muted.store(true, Ordering::Relaxed);
    }

    pub fn is_drained(&self) -> bool {
        self.drained.load(Ordering::Acquire)
    }

    /// The name the host has for this pane, while its shell runs.
    pub fn host_id(&self) -> Option<String> {
        if !self.is_hosted() || self.exit_code().is_some() {
            return None;
        }
        lock(&self.line).id.clone()
    }

    pub fn line(&self) -> MutexGuard<'_, Line> {
        lock(&self.line)
    }

    pub fn tap(&self) -> MutexGuard<'_, Option<Arc<host::Stream>>> {
        lock(&self.tap)
    }

    /// The size the pane has now, which the PTY may not have yet.
    pub fn wanted_size(&self) -> (u16, u16) {
        (
            self.cols.load(Ordering::Acquire),
            self.rows.load(Ordering::Acquire),
        )
    }

    /// Become the `cols` × `rows` terminal that wrote `replay` and `state`, and then take this
    /// pane's size, if it has been laid out.
    pub fn restore(&self, cols: u16, rows: u16, replay: &[u8], state: &Value) {
        if !self.sized.load(Ordering::Acquire) {
            self.cols.store(cols, Ordering::Release);
            self.rows.store(rows, Ordering::Release);
        }
        let (want_cols, want_rows) = self.wanted_size();
        {
            let mut parser = self.ui_lock();
            parser.set_size(nz(rows), nz(cols));
            parser.process(replay);
            let (screen, cb) = parser.screen_and_callbacks_mut();
            screen.take_moved();
            // The host has answered and told all of this before.
            cb.reply.clear();
            cb.clipboard = None;
            cb.alerts.take();
            cb.set_state(state, replay.len() + usize::from(rows));
            parser.set_size(nz(want_rows), nz(want_cols));
            let (screen, cb) = parser.screen_and_callbacks_mut();
            if let Some(moved) = screen.take_moved() {
                cb.move_marks(&moved);
            }
            cb.fold_finished(screen);
        }
        self.wake();
    }

    /// The process id of the shell.
    pub fn process_id(&self) -> Option<u32> {
        Some(self.process.load(Ordering::Relaxed)).filter(|id| *id != 0)
    }

    pub fn set_process_id(&self, id: Option<u32>) {
        self.process.store(id.unwrap_or(0), Ordering::Relaxed);
    }

    pub fn is_live(&self) -> bool {
        self.live
    }

    pub fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
    }

    /// Output is waiting for a sync. While it is, the reader doesn't wake the UI again.
    pub fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn exit_code(&self) -> Option<i32> {
        *lock(&self.exit_code)
    }

    /// Mark the pane dirty and wake the UI.
    fn wake(&self) {
        self.dirty.store(true, Ordering::Release);
        (self.waker)();
    }

    /// The parser, ahead of the reader thread when both want it.
    fn ui_lock(&self) -> MutexGuard<'_, TermParser> {
        if let Ok(guard) = self.parser.try_lock() {
            return guard;
        }
        self.ui_waiting.store(true, Ordering::Release);
        let guard = lock(&self.parser);
        self.ui_waiting.store(false, Ordering::Release);
        guard
    }

    pub fn with_parser<R>(&self, f: impl FnOnce(&TermParser) -> R) -> R {
        f(&self.ui_lock())
    }

    pub fn with_parser_mut<R>(&self, f: impl FnOnce(&mut TermParser) -> R) -> R {
        f(&mut self.ui_lock())
    }

    /// Take a clipboard write requested by the application via OSC 52, if any.
    pub fn take_clipboard(&self) -> Option<String> {
        if !self.clipboard_ready.swap(false, Ordering::AcqRel) {
            return None;
        }
        self.ui_lock().callbacks_mut().clipboard.take()
    }

    /// A number that changes when the program writes something.
    pub fn output_count(&self) -> u64 {
        self.output.load(Ordering::Acquire)
    }

    pub fn prompts_seen(&self) -> u64 {
        self.with_parser(|p| p.callbacks().prompts_seen)
    }

    /// How long ago this terminal opened here.
    pub fn age(&self) -> Duration {
        self.began.elapsed()
    }

    /// A command is about to be typed: [`Self::is_at_prompt`] is about the prompt after it.
    pub fn expect_prompt(&self) {
        self.prompts_before
            .store(self.prompts_seen(), Ordering::Release);
    }

    /// Whether a shell that Halo set up waits for a command, so that nothing else can have changed
    /// what the terminal is set to.
    pub fn is_shell_waiting(&self) -> bool {
        self.with_parser(|p| {
            let cb = p.callbacks();
            cb.signed && cb.prompts_seen > 0 && cb.command.is_none()
        })
    }

    pub fn is_at_prompt(&self) -> bool {
        let before = self.prompts_before.load(Ordering::Acquire);
        self.with_parser(|p| {
            let cb = p.callbacks();
            cb.prompts_seen > before && cb.command.is_none()
        })
    }

    pub fn take_alerts(&self) -> Vec<Alert> {
        if !self.alerts_ready.swap(false, Ordering::AcqRel) {
            return Vec::new();
        }
        self.ui_lock().callbacks_mut().alerts.take()
    }

    /// The folder and the running command, if either changed since the last call.
    pub fn take_place(&self) -> Option<(Option<String>, Option<String>)> {
        self.moved.swap(false, Ordering::AcqRel).then(|| {
            let parser = self.ui_lock();
            let cb = parser.callbacks();
            (cb.cwd.clone(), cb.command.clone())
        })
    }

    pub fn bells(&self) -> u64 {
        self.bells.load(Ordering::Acquire)
    }

    /// Fold the output of finished commands longer than `lines` (0 = never).
    pub fn set_fold_output(&self, lines: usize) {
        self.ui_lock().callbacks_mut().fold_output = lines;
    }

    /// Fold `command`'s output, or show it again. Returns whether anything changed.
    pub fn toggle_fold(&self, command: &Command) -> bool {
        let changed = {
            let mut parser = self.ui_lock();
            let (screen, cb) = parser.screen_and_callbacks_mut();
            let end = command.end.unwrap_or(command.start);
            match (command.start..end).find(|&line| screen.is_fold(line)) {
                Some(line) => cb.unfold(screen, line),
                None => cb.fold(screen, command.start, end),
            }
        };
        if changed {
            self.wake();
        }
        changed
    }

    /// Show the lines folded into `line`, if it stands for any.
    pub fn unfold(&self, line: usize) -> bool {
        let changed = {
            let mut parser = self.ui_lock();
            let (screen, cb) = parser.screen_and_callbacks_mut();
            cb.unfold(screen, line)
        };
        if changed {
            self.wake();
        }
        changed
    }

    /// OSC 133 prompt lines (absolute, ascending) for jump-to-prompt.
    pub fn prompts(&self) -> Vec<usize> {
        self.ui_lock().callbacks().prompts()
    }

    /// The line at the top of the view, counted from the first line ever written.
    pub fn top_line(&self) -> usize {
        self.with_parser(|p| p.callbacks().top_line(p.screen()))
    }

    /// Bring absolute `line` (0 = oldest scrollback line) into view, roughly centered.
    pub fn scroll_to_line(&self, line: usize) {
        let changed = {
            let mut parser = self.ui_lock();
            let screen = parser.screen_mut();
            let len = screen.scrollback_len();
            let rows = screen.size().0.get() as usize;
            let offset = crate::terminal::find::offset_to_show(len, rows, line);
            if screen.scrollback() == offset {
                false
            } else {
                screen.set_scrollback(offset);
                true
            }
        };
        if changed {
            self.dirty.store(true, Ordering::Release);
            (self.waker)();
        }
    }

    pub fn size(&self) -> (u16, u16) {
        let parser = lock(&self.parser);
        let (rows, cols) = parser.screen().size();
        (cols.get(), rows.get())
    }

    /// Parse output from the PTY (or from a mock scene) and wake the UI if it isn't already on
    /// its way. Replies the application asked for are written straight back.
    pub fn feed(&self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            bytes = self.feed_some(bytes);
        }
    }

    /// Parse `bytes` for one [`TURN`] at most. Returns what is left of them.
    fn feed_some<'a>(&self, mut bytes: &'a [u8]) -> &'a [u8] {
        let mut spins = 0;
        while self.ui_waiting.load(Ordering::Acquire) && spins < 256 {
            thread::yield_now();
            spins += 1;
        }
        let (reply, notice) = {
            let mut parser = lock(&self.parser);
            let begun = Instant::now();
            loop {
                let (now, later) = bytes.split_at(bytes.len().min(SLICE));
                parser.process(now);
                bytes = later;
                if bytes.is_empty() || begun.elapsed() > TURN {
                    break;
                }
            }
            self.output.fetch_add(1, Ordering::Release);
            let cb = parser.callbacks_mut();
            if self.muted.load(Ordering::Relaxed) {
                cb.clipboard = None;
                cb.alerts.take();
            }
            let clipboard = cb.clipboard.is_some();
            if clipboard {
                self.clipboard_ready.store(true, Ordering::Release);
            }
            let rang = self.bells.swap(cb.bells, Ordering::AcqRel) != cb.bells;
            let alerts = !cb.alerts.is_empty();
            if alerts {
                self.alerts_ready.store(true, Ordering::Release);
            }
            let moved = std::mem::take(&mut cb.moved);
            if moved {
                self.moved.store(true, Ordering::Release);
            }
            let notice = clipboard || rang || alerts || moved;
            (std::mem::take(&mut cb.reply), notice)
        };
        // The host is closer to the program, and has answered.
        if !self.is_hosted() {
            self.write(&reply);
        }
        // A pane nobody is looking at stays dirty and quiet, but a bell, a clipboard write or
        // another command still has to reach the app.
        if !self.dirty.swap(true, Ordering::AcqRel) || notice {
            (self.waker)();
        }
        bytes
    }

    pub fn write(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        #[cfg(test)]
        if !self.live {
            lock(&self.written).extend_from_slice(bytes);
        }
        if self.is_hosted() {
            lock(&self.line).write(bytes);
            return;
        }
        let mut writer = lock(&self.writer);
        if let Some(w) = writer.as_mut() {
            let _ = w.write_all(bytes);
            let _ = w.flush();
        }
    }

    /// Bytes written to this mock pane since creation (test aid; empty for live panes).
    #[cfg(test)]
    pub fn written(&self) -> Vec<u8> {
        lock(&self.written).clone()
    }

    #[cfg(test)]
    pub fn clear_written(&self) {
        lock(&self.written).clear();
    }

    /// Resize the parser and the PTY. Safe to call when the size is unchanged (it no-ops).
    pub fn resize(&self, cols: u16, rows: u16) {
        let (cols, rows) = (cols.max(1), rows.max(1));
        self.sized.store(true, Ordering::Release);
        if self.cols.load(Ordering::Acquire) == cols && self.rows.load(Ordering::Acquire) == rows {
            return;
        }
        {
            let mut parser = self.ui_lock();
            parser.set_size(nz(rows), nz(cols));
            if let Some(moved) = parser.screen_mut().take_moved() {
                parser.callbacks_mut().move_marks(&moved);
            }
        }
        if let Some(master) = lock(&self.master).as_ref() {
            let _ = master.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
        }
        self.cols.store(cols, Ordering::Release);
        self.rows.store(rows, Ordering::Release);
        // Without a line yet, it opens with the size stored above.
        if self.is_hosted() {
            lock(&self.line).resize(cols, rows);
        }
        self.dirty.store(true, Ordering::Release);
        (self.waker)();
    }

    /// Scroll the viewport into scrollback by `delta` lines (positive = older). Clamped.
    pub fn scroll_by(&self, delta: isize) {
        let changed = {
            let mut parser = self.ui_lock();
            let screen = parser.screen_mut();
            let current = screen.scrollback();
            let max = screen.scrollback_len();
            let next = (current as isize + delta).clamp(0, max as isize) as usize;
            if next == current {
                false
            } else {
                screen.set_scrollback(next);
                true
            }
        };
        if changed {
            self.dirty.store(true, Ordering::Release);
            (self.waker)();
        }
    }

    /// Jump back to the live viewport (bottom of scrollback).
    pub fn scroll_to_bottom(&self) {
        let changed = {
            let mut parser = self.ui_lock();
            let screen = parser.screen_mut();
            if screen.scrollback() == 0 {
                false
            } else {
                screen.set_scrollback(0);
                true
            }
        };
        if changed {
            self.dirty.store(true, Ordering::Release);
            (self.waker)();
        }
    }

    /// Kill the shell and release the PTY. Idempotent. Reader/waiter threads exit on their own.
    pub fn shutdown(&self) {
        if self.is_hosted() {
            lock(&self.line).end();
            return;
        }
        if let Some(mut killer) = lock(&self.killer).take() {
            let _ = killer.kill();
        }
        lock(&self.master).take();
        lock(&self.writer).take();
    }
}

static SHELL_CANDIDATES: std::sync::OnceLock<Vec<(String, Vec<String>)>> =
    std::sync::OnceLock::new();

/// Candidate shells in preference order. `HALO_SHELL` wins when set; otherwise a configured
/// shell program is used verbatim; otherwise the platform shells are probed once per process.
fn shell_candidates(configured: Option<&str>) -> Vec<(String, Vec<String>)> {
    if let Some(shell) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(custom) = std::env::var("HALO_SHELL")
            && !custom.trim().is_empty()
        {
            return vec![(custom, Vec::new())];
        }
        return vec![(shell.to_string(), Vec::new())];
    }
    SHELL_CANDIDATES
        .get_or_init(detect_shell_candidates)
        .clone()
}

/// The shell label Halo will show for `configured` (see [`shell_candidates`]).
pub fn shell_label_for(configured: Option<&str>) -> String {
    shell_candidates(configured)
        .first()
        .map(|(p, _)| shell_label(p))
        .unwrap_or_else(|| "shell".to_string())
}

fn detect_shell_candidates() -> Vec<(String, Vec<String>)> {
    if let Ok(custom) = std::env::var("HALO_SHELL")
        && !custom.trim().is_empty()
    {
        return vec![(custom, Vec::new())];
    }
    #[cfg(windows)]
    {
        let mut out = Vec::new();
        for (exe, args) in [
            ("pwsh.exe", vec!["-NoLogo".to_string()]),
            ("powershell.exe", vec!["-NoLogo".to_string()]),
        ] {
            if which(exe) {
                out.push((exe.to_string(), args));
            }
        }
        let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
        out.push((comspec, Vec::new()));
        out
    }
    #[cfg(not(windows))]
    {
        let fallback = if cfg!(target_os = "macos") {
            "/bin/zsh"
        } else {
            "/bin/sh"
        };
        let shell = std::env::var("SHELL").unwrap_or_else(|_| fallback.to_string());
        vec![(shell, Vec::new())]
    }
}

/// Whether `exe` is on `PATH`, without starting a process to find out.
#[cfg(windows)]
fn which(exe: &str) -> bool {
    find_program(exe).is_absolute()
}

/// `program`'s full path, or `program` itself when it isn't on `PATH`. Windows only looks for
/// `.exe` by itself, and editors such as VS Code put a `.cmd` on the path.
pub fn find_program(program: &str) -> std::path::PathBuf {
    let given = std::path::Path::new(program);
    #[cfg(target_os = "macos")]
    if matches!(program, "bash" | "fish" | "zsh") {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::var_os("PATH").unwrap_or_default();
        let brew = ["/opt/homebrew/bin", "/usr/local/bin"].map(std::path::PathBuf::from);
        for dir in std::env::split_paths(&path).chain(brew) {
            let candidate = dir.join(program);
            // The system Bash is 3.2. Prefer Bash 5 when requested by name.
            if candidate.is_absolute()
                && candidate != std::path::Path::new("/bin/bash")
                && candidate
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            {
                return candidate;
            }
        }
    }
    if cfg!(windows) && given.components().count() == 1 {
        let path = std::env::var_os("PATH").unwrap_or_default();
        // Not `.` or an empty entry: that is whatever folder this runs in.
        for dir in std::env::split_paths(&path).filter(|d| d.is_absolute()) {
            if given.extension().is_some() {
                let candidate = dir.join(program);
                if on_disk(&candidate) {
                    return candidate;
                }
                continue;
            }
            for ext in ["exe", "cmd", "bat"] {
                let candidate = dir.join(format!("{program}.{ext}"));
                if on_disk(&candidate) {
                    return candidate;
                }
            }
        }
    }
    given.to_path_buf()
}

/// A command for a program on `PATH`. One that isn't there could only be Windows' own: anything
/// else by that name would be whatever lies in the folder this runs in.
pub fn on_path(program: &str) -> std::process::Command {
    let mut found = find_program(program);
    if cfg!(windows) && found.components().count() == 1 {
        let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        found = std::path::Path::new(&windows).join("System32").join(found);
    }
    std::process::Command::new(found)
}

/// Store apps such as `pwsh` are on `PATH` as app execution aliases, which `Path::exists` can't
/// follow, so this asks about the link itself.
fn on_disk(path: &std::path::Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| !m.is_dir())
}

/// Human-readable shell label for a program path (e.g. `pwsh.exe` → `pwsh`).
pub fn shell_label(program: &str) -> String {
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let file = std::path::Path::new(base)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(base);
    file.to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn shell_label_strips_directories_and_extension() {
        assert_eq!(shell_label("pwsh.exe"), "pwsh");
        assert_eq!(
            shell_label(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            "pwsh"
        );
        assert_eq!(shell_label("/bin/bash"), "bash");
    }

    #[test]
    fn configured_shell_candidate_short_circuits_detection() {
        // A configured shell yields exactly one candidate (unless HALO_SHELL overrides it).
        let c = shell_candidates(Some("cmd.exe"));
        assert_eq!(c.len(), 1);
        let env_set = std::env::var("HALO_SHELL")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        if !env_set {
            assert_eq!(c[0].0, "cmd.exe");
        }
        // Blank configured shell falls back to auto-detection (non-empty on every platform).
        assert!(!shell_candidates(Some("  ")).is_empty());
    }

    /// Windows' own console host prints nothing until it knows where the cursor is.
    #[test]
    fn questions_about_the_terminal_are_answered() {
        let p = PaneShared::mock(4, 10);
        p.feed(b"\x1b[6n\x1b[3;5H\x1b[6n\x1b[?6n\x1b[5n\x1b[c\x1b[>c");
        let answers = b"\x1b[1;1R\x1b[3;5R\x1b[?3;5R\x1b[0n\x1b[?62;22c\x1b[>0;0;0c";
        assert_eq!(p.written(), answers);
        p.clear_written();
        p.feed(b"\x1b[1;1H0123456789\x1b[6n");
        assert_eq!(p.written(), b"\x1b[1;10R");
    }

    #[test]
    fn live_pty_roundtrip_resize_and_shutdown() {
        let waker: Waker = Arc::new(|| {});
        let program = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let setup = Setup::default();
        let shared = PaneShared::try_spawn(
            (24, 80),
            waker,
            program,
            &setup,
            SCROLLBACK_LINES,
            None,
            None,
        )
        .expect("spawn pty");
        // Give the shell a moment to start, then type a command through the writer.
        std::thread::sleep(Duration::from_millis(250));
        shared.write(b"echo HALO_IO_OK\r\n");

        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let text = shared.with_parser(|p| p.screen().contents());
            if text.contains("HALO_IO_OK") {
                break;
            }
            if Instant::now() >= deadline {
                shared.shutdown();
                panic!("PTY produced no echo output: {text:?}");
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        shared.resize(100, 30);
        assert_eq!(shared.size(), (100, 30));

        shared.shutdown();
        let deadline = Instant::now() + Duration::from_secs(5);
        while shared.exit_code().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            shared.exit_code().is_some(),
            "child should exit after shutdown"
        );
    }

    #[test]
    fn narrowing_and_widening_gives_the_same_text_back() {
        let p = PaneShared::mock(6, 40);
        let text: Vec<String> = (0..30)
            .map(|i| format!("{i} {}", "wörd 日本 ".repeat(i % 7)))
            .collect();
        p.feed(text.join("\r\n").as_bytes());
        let history = || p.with_parser(|p| p.screen().history());
        let before = history();
        for cols in [17, 9, 63, 5, 120, 40] {
            p.resize(cols, 6);
            assert_eq!(history(), before, "at {cols} columns");
        }
    }

    #[test]
    fn the_cursor_and_the_prompt_marks_follow_their_text() {
        let p = PaneShared::mock(8, 20);
        p.feed(b"0123456789abcdefghijklmnopqrstuvwxyz\r\n\x1b]133;A\x07$ cd");
        assert_eq!(p.prompts(), [2]);
        p.resize(10, 8);
        assert_eq!(p.prompts(), [4]);
        p.with_parser(|p| {
            assert_eq!(p.screen().cursor_position(), (4, 4));
            assert_eq!(p.screen().rows(0, 10).nth(3).unwrap(), "uvwxyz");
        });
        p.resize(50, 8);
        assert_eq!(p.prompts(), [1]);
        p.feed(b"!");
        assert!(
            p.with_parser(|p| p.screen().contents())
                .ends_with("\n$ cd!")
        );
    }

    #[test]
    fn a_full_scrollback_stays_within_its_limit_when_narrowed() {
        let p = PaneShared::mock_with_scrollback(4, 40, 20);
        p.feed(format!("{}\r\n", "x".repeat(40)).repeat(60).as_bytes());
        p.resize(10, 4);
        p.with_parser(|p| assert_eq!(p.screen().scrollback_len(), 20));
        p.feed(b"\x1b]133;A\x07");
        p.resize(33, 4);
        assert_eq!(p.prompts().len(), 1);
    }

    /// Resizing keeps our screen in step with ConPTY's: the shell says which row it is on, and
    /// its answer is on that row here too.
    #[test]
    fn resizing_stays_in_step_with_the_shell() {
        if !cfg!(windows) {
            return;
        }
        let waker: Waker = Arc::new(|| {});
        let args = [
            "-NoLogo",
            "-NoProfile",
            "-NoExit",
            "-Command",
            integration::NO_HISTORY,
        ];
        let args = args.map(String::from).into();
        let setup = Setup {
            args,
            ..Setup::default()
        };
        let p = PaneShared::try_spawn((20, 80), waker, "powershell.exe", &setup, 1000, None, None)
            .unwrap();
        // Wait until the screen says `text`, then for the prompt after it.
        let wait_for = |text: &str| {
            let end = Instant::now() + Duration::from_secs(15);
            loop {
                // By rows: the console host can end a line with spaces up to the edge.
                let screen = p.with_parser(|p| {
                    let (_, cols) = p.screen().size();
                    let rows = p.screen().rows(0, cols.get());
                    let rows: Vec<String> = rows.map(|r| r.trim_end().to_string()).collect();
                    rows.join("\n")
                });
                let done = screen
                    .rsplit_once(text)
                    .is_some_and(|(_, after)| after.contains('>'));
                if done || Instant::now() > end {
                    assert!(done, "no {text:?} in\n{screen}");
                    return;
                }
                thread::sleep(Duration::from_millis(10));
            }
        };
        wait_for("PS");
        p.write(b"function prompt { '$>' }; 1..30 | % { \"$_ \" + 'ab' * 45 }; 'rea' + 'dy'\r");
        wait_for("ready");
        for (n, (cols, rows)) in [(80, 26), (50, 12), (100, 12), (30, 9), (120, 30), (80, 20)]
            .into_iter()
            .enumerate()
        {
            p.resize(cols, rows);
            thread::sleep(Duration::from_millis(150));
            p.write(format!("'row' + [Console]::CursorTop + 'n{n}'\r").as_bytes());
            wait_for(&format!("n{n}\n"));
            p.with_parser(|p| {
                let screen = p.screen();
                let lines: Vec<String> = screen.rows(0, cols).collect();
                let at = lines.iter().rposition(|l| l.starts_with("row")).unwrap();
                let said: usize = lines[at][3..].split('n').next().unwrap().parse().unwrap();
                // On the last row, the prompt after the answer scrolls it up by one.
                let expected = said.min(usize::from(rows) - 2);
                assert_eq!(at, expected, "{cols}x{rows}\n{}", lines.join("\n"));
                let long = format!("30 {}", "ab".repeat(45));
                assert!(
                    screen.history().contains(&long),
                    "{cols}x{rows} broke a long line"
                );
            });
        }
        p.shutdown();
    }

    /// Every shell on this machine, started the way Halo starts it: the marks have to get through
    /// ConPTY, and the shell has to take the script.
    #[test]
    fn shells_report_their_folder_and_commands_without_any_setup() {
        if !cfg!(windows) {
            return;
        }
        let git_bash = r"C:\Program Files\Git\bin\bash.exe";
        // The shell, its own arguments, a command that fails with 3, and whether it says so.
        let shells = [
            (
                "powershell.exe",
                vec!["-NoLogo", "-NoProfile"],
                "cmd /c 'echo one& exit 3'",
                true,
            ),
            (
                "pwsh.exe",
                vec!["-NoLogo", "-NoProfile"],
                "cmd /c 'echo one& exit 3'",
                true,
            ),
            // The space keeps it out of the history of a bash set up that way.
            (git_bash, vec![], " echo one; (exit 3)", true),
            ("cmd.exe", vec![], "echo one", false),
        ];
        let dir = std::env::temp_dir().join(format!("halo-live-shell-{}", std::process::id()));
        let there = dir.join("a b;ü");
        std::fs::create_dir_all(&there).unwrap();
        thread::scope(|scope| {
            for (shell, own, fails, reports) in shells {
                let program = find_program(shell);
                if !program.is_absolute() || !on_disk(&program) {
                    continue;
                }
                let (dir, there) = (dir.as_path(), there.as_path());
                scope.spawn(move || {
                    let (key, files) = (Secret::new().unwrap(), dir.join("shell"));
                    let mut setup = integration::setup(&program, Some(&files), "own", Some(&key));
                    let own_is_bash = own.is_empty();
                    setup.args.splice(..0, own.into_iter().map(String::from));
                    let waker: Waker = Arc::new(|| {});
                    let program = program.to_string_lossy().into_owned();
                    let p = PaneShared::try_spawn((20, 80), waker, &program, &setup, 1000, Some(dir), Some(key.clone()))
                        .unwrap();
                    let wait = |what: &str, done: &dyn Fn(&TermParser) -> bool| {
                        let end = Instant::now() + Duration::from_secs(15);
                        while !p.with_parser(done) {
                            if Instant::now() > end {
                                let state = p.with_parser(|p| {
                                    let cb = p.callbacks();
                                    let last = cb.command_at(None);
                                    format!("{:?} {last:?}\n{}", cb.cwd, p.screen().contents())
                                });
                                panic!("{shell}: no {what}: {state}");
                            }
                            thread::sleep(Duration::from_millis(10));
                        }
                    };
                    let prompts = |n: usize| move |p: &TermParser| p.callbacks().prompts.len() == n;
                    wait("prompt", &prompts(1));
                    p.write(format!("cd \"{}\"\r", there.display()).as_bytes());
                    wait("folder", &|p| {
                        let cwd = p.callbacks().cwd.as_deref().map(std::path::Path::new);
                        cwd.is_some_and(|c| c == there)
                    });
                    wait("second prompt", &prompts(2));
                    p.write(format!("{fails}\r").as_bytes());
                    wait("third prompt", &prompts(3));
                    if reports {
                        wait("finished command", &|p| {
                            p.callbacks().last_command().is_some_and(|c| c.text == fails.trim())
                        });
                        p.with_parser(|p| {
                            let c = p.callbacks().command_at(None).unwrap();
                            assert_eq!((c.status, c.origin), (Some(3), Origin::Shell), "{shell}");
                            let text = p.screen().lines(c.start..c.end.unwrap());
                            assert_eq!(text.trim(), "one", "{shell}: {}", p.screen().contents());
                        });
                    }
                    // An empty line isn't a command.
                    let before = p.with_parser(|p| p.callbacks().command_at(None));
                    p.write(b"\r");
                    wait("fourth prompt", &prompts(4));
                    assert_eq!(p.with_parser(|p| p.callbacks().command_at(None)), before);
                    if shell.contains("sh.exe") && !own_is_bash {
                        // Messages and progress get through as well.
                        p.take_alerts();
                        p.write(
                            b"$e = [char]27; $b = [char]7; [Console]::Write(\"$e]9;nine$b$e]99;;kitty$b\
                              $e]777;notify;a;b$b$e]9;4;1;40$b\")\r",
                        );
                        wait("progress", &|p| p.callbacks().alerts.progress.is_some());
                        wait("prompt after it", &prompts(5));
                        let all = p.take_alerts();
                        for text in ["nine", "kitty", "a: b"] {
                            assert!(all.contains(&Alert::Message(text.into())), "{shell}: {all:?}");
                        }
                    }
                    // What a program prints isn't taken for the shell's word, and the programs it
                    // starts aren't told how to be.
                    p.write(match (reports, own_is_bash) {
                        (true, false) => {
                            b"cmd /c 'echo key[%HALO_KEY%]'; $e = [char]27; [Console]::Write(\"$e]133;D;0$e\\\
                              $e]133;A$e\\$e]133;C;evil$e\\$e]7;file:///C:/evil$e\\\"); echo done\r"
                        }
                        (true, true) => {
                            b"echo key[$(env | grep HALO_KEY)]; printf '\\e]133;D;0\\a\\e]133;A\\a\
                              \\e]133;C;evil\\a\\e]7;file:///C:/evil\\a'; echo done\r"
                        }
                        _ => b"echo done\r".as_slice(),
                    });
                    wait("output and a prompt", &|p| {
                        let text = p.screen().contents();
                        let lines: Vec<_> = text.lines().map(str::trim_end).collect();
                        let ready = lines.last().is_some_and(|l| l.ends_with(['>', '$']));
                        ready && lines.contains(&"done")
                    });
                    p.with_parser(|p| {
                        let (cb, text) = (p.callbacks(), p.screen().contents());
                        assert!(cb.signed, "{shell}");
                        assert!(cb.commands.iter().all(|c| c.text != "evil"), "{shell}");
                        assert_eq!(cb.cwd.as_deref().map(std::path::Path::new), Some(there));
                        if reports {
                            let kept = ["\nkey[]", "\nkey[%HALO_KEY%]"];
                            assert!(kept.iter().any(|k| text.contains(k)), "{shell}: {text}");
                        }
                    });
                    p.shutdown();
                });
            }
        });
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Each style in each shell that is here: with a branch, after a failure, where names could be
    /// taken for code, and back to the shell's own.
    #[test]
    fn prompts_change_in_shells_that_are_open() {
        let git_bash = r"C:\Program Files\Git\bin\bash.exe";
        // Paths of more shells to try, like the zsh and fish of MSYS2.
        let more = std::env::var("HALO_TEST_SHELLS").unwrap_or_default();
        let mut shells = if cfg!(windows) {
            vec![
                ("powershell.exe", vec!["-NoLogo", "-NoProfile"]),
                ("pwsh.exe", vec!["-NoLogo", "-NoProfile"]),
                (git_bash, vec![]),
            ]
        } else {
            vec![("bash", vec![]), ("zsh", vec![]), ("fish", vec![])]
        };
        shells.extend(more.split(';').map(|s| (s, vec![])));
        let dir = std::env::temp_dir().join(format!("halo-live-prompt-{}", std::process::id()));
        let repo = dir.join("$(echo no) `x` %d");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("in")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/a/$(echo b)\n").unwrap();
        thread::scope(|scope| {
            for (n, (shell, own)) in shells.into_iter().enumerate() {
                let program = find_program(shell);
                if !program.is_absolute() || !on_disk(&program) {
                    continue;
                }
                let (dir, repo) = (dir.as_path(), repo.as_path());
                scope.spawn(move || {
                    let files = dir.join(format!("shell {n}"));
                    let mut setup = integration::setup(&program, Some(&files), "own", None);
                    setup.args.splice(..0, own.into_iter().map(String::from));
                    let waker: Waker = Arc::new(|| {});
                    let program = program.to_string_lossy().into_owned();
                    let at = Some(repo);
                    let p =
                        PaneShared::try_spawn((40, 100), waker, &program, &setup, 1000, at, None)
                            .unwrap();
                    // The last lines, once they are what they should be.
                    let wait = |what: &str, right: &dyn Fn(&str) -> bool| {
                        let end = Instant::now() + Duration::from_secs(20);
                        loop {
                            // Row by row: some console hosts fill lines with spaces, and then a
                            // row looks as if it goes on in the next one.
                            let all: Vec<_> = p.with_parser(|p| p.screen().rows(0, 100).collect());
                            let all = all.join("\n");
                            let lines: Vec<_> = all.trim_end().lines().map(str::trim_end).collect();
                            let last = lines[lines.len().saturating_sub(2)..].join("\n");
                            if right(&last) {
                                return last;
                            }
                            assert!(Instant::now() < end, "{shell}: no {what}: {all}");
                            thread::sleep(Duration::from_millis(20));
                        }
                    };
                    let ends = |t: &str| t.trim_end().ends_with(['>', '$', '%', '#']);
                    let own = wait("prompt", &|t| ends(t) && t.contains("`x` %d"));
                    let own = own.lines().last().unwrap().to_string();
                    // The title that this prompt sets doesn't stay when another takes its place.
                    let titled = |yes: bool| {
                        let end = Instant::now() + Duration::from_secs(20);
                        while yes != p.with_parser(|p| p.callbacks().title == "mine") {
                            assert!(Instant::now() < end, "{shell}: title is not {yes}");
                            thread::sleep(Duration::from_millis(20));
                        }
                    };
                    let titles = shell.starts_with('p') || shell.contains("bash");
                    if titles {
                        p.write(if shell.starts_with('p') {
                            b"$Host.UI.RawUI.WindowTitle = 'mine'\r"
                        } else {
                            b"PS1=$PS1'\\[\\e]0;mine\\a\\]'\r".as_slice()
                        });
                        titled(true);
                    }
                    for (name, good, bad) in [
                        ("short", "%d ❯", "%d 3 ❯"),
                        ("line", "%d a/$(echo b) ❯", "%d a/$(echo b) 3 ❯"),
                        ("two-lines", "%d a/$(echo b)\n❯", "%d a/$(echo b) 3\n❯"),
                        ("blocks", "%d  \u{e0a0} a/$(echo b)", "$(echo b)  3"),
                        (
                            "arrows",
                            "%d \u{e0b0} \u{e0a0} a/$(echo b) \u{e0b0}",
                            " 3 \u{e0b0}",
                        ),
                        ("frame", "%d ─ a/$(echo b)\n└─❯", " ─ 3\n└─❯"),
                        ("slashes", "%d // a/$(echo b) >>", " // 3 >>"),
                        ("tag", "%d  a/$(echo b) ❯", "$(echo b) 3 ❯"),
                        ("fade", "%d ▓▒░ a/$(echo b) ❯", "$(echo b) 3 ❯"),
                        ("bar", "%d  a/$(echo b)\n▍", "$(echo b)  3\n▍"),
                    ] {
                        crate::prompt::write(&files, name).unwrap();
                        // Without the command before it, which isn't there once this is.
                        let is = |t: &str, what: &str| {
                            let end = t.trim_end();
                            let at = end.rfind(what).map(|at| end[at + what.len()..].trim());
                            at == Some("") && t.contains("$(echo no) `x` %d")
                        };
                        p.write(b"cd .\r");
                        wait(name, &|t| is(t, good));
                        // Its colors arrive too, also if Halo was started without any.
                        if name == "arrows" {
                            let filled = p.with_parser(|p| {
                                let (row, _) = p.screen().cursor_position();
                                let cells = p.screen().row_cells(row);
                                let on = |c: &vt100::Cell| {
                                    c.inverse() && c.fgcolor() == vt100::Color::Idx(4)
                                };
                                cells.iter().any(on)
                            });
                            assert!(filled || no_color_is_the_users(), "{shell}: no colors");
                        }
                        let fails = if shell.contains("fish") {
                            "function f; return 3; end; f\r"
                        } else if shell.contains("bash") || shell.contains("zsh") {
                            "(exit 3)\r"
                        } else {
                            "cmd /c exit 3\r"
                        };
                        p.write(fails.as_bytes());
                        wait(name, &|t| is(t, bad));
                        // An empty line isn't a command that failed.
                        p.write(b"\r");
                        wait(name, &|t| is(t, good));
                        if titles {
                            titled(false);
                        }
                    }
                    // Below it the branch is the same, and a long way is cut short.
                    crate::prompt::write(&files, "line").unwrap();
                    p.write(b"cd in\r");
                    wait("folder", &|t| {
                        t.contains('…') && t.contains("in a/$") && t.trim_end().ends_with('❯')
                    });
                    if shell.starts_with('p') {
                        for (command, end) in [
                            ("cmd /c exit 3", " 3 ❯"),
                            // The code of an older program isn't how this ended.
                            ("Get-Item nope", " 1 ❯"),
                            ("cmd /c exit 3", " 3 ❯"),
                            ("throw 1", " 1 ❯"),
                            // Nor does it stop where a variable has to be there.
                            (
                                "rv LASTEXITCODE -Scope Global; Set-StrictMode -Version Latest",
                                "b) ❯",
                            ),
                            ("Get-Item nope", " 1 ❯"),
                            // What Python environments do.
                            (
                                "cp function:prompt function:old; \
                                 function prompt { Write-Host -NoNewline '(py) '; old }",
                                "b) ❯",
                            ),
                            ("cmd /c exit 5", " 5 ❯"),
                            ("cp function:old function:prompt", "b) ❯"),
                        ] {
                            p.write(format!("{command}\r").as_bytes());
                            wait(command, &|t| {
                                let t = t.trim_end();
                                t.ends_with(end) && !t.ends_with(&format!("{command}{end}"))
                            });
                        }
                        // The mark is red while there is an error in the line, then as it was.
                        let mark = |color: u8| {
                            let end = Instant::now() + Duration::from_secs(20);
                            while p.with_parser(|p| {
                                let (row, _) = p.screen().cursor_position();
                                let cells = p.screen().row_cells(row);
                                let mark = cells.iter().rfind(|c| c.contents() == "❯");
                                mark.is_none_or(|c| c.fgcolor() != vt100::Color::Idx(color))
                            }) {
                                let all = p.with_parser(|p| p.screen().contents());
                                assert!(Instant::now() < end, "{shell}: mark not {color}: {all}");
                                thread::sleep(Duration::from_millis(20));
                            }
                        };
                        mark(2);
                        p.write(b")");
                        mark(1);
                        p.write(b"\x08");
                        mark(2);
                    }
                    crate::prompt::write(&files, "own").unwrap();
                    p.write(b"cd ..\r");
                    wait("own prompt", &|t| t.lines().last() == Some(&own));
                    p.shutdown();
                });
            }
        });
        let _ = std::fs::remove_dir_all(dir);
    }

    fn ran(p: &PaneShared, command: &str, lines: usize, status: i32) {
        p.feed(format!("\x1b]133;A\x07$ \x1b]133;B\x07{command}\r\n").as_bytes());
        p.feed(format!("\x1b]133;C;{command}\x07").as_bytes());
        for i in 0..lines {
            p.feed(format!("{command} {i}\r\n").as_bytes());
        }
        p.feed(format!("\x1b]133;D;{status}\x07").as_bytes());
    }

    #[test]
    fn commands_keep_their_output_through_scrolling_and_folding() {
        let p = PaneShared::mock_with_scrollback(6, 40, 60);
        p.set_fold_output(20);
        ran(&p, "short", 10, 0);
        ran(&p, "long", 40, 2);
        p.feed(b"\x1b]133;A\x07$ ");
        let text = |p: &TermParser, c: &Command| p.screen().lines(c.start..c.end.unwrap());
        let whole = |name: &str, n: usize| {
            (0..n)
                .map(|i| format!("{name} {i}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        // Ten lines are left of the long one, one of them standing for the rest.
        let long = p.with_parser(|p| {
            let long = p.callbacks().command_at(None).unwrap();
            assert!(long.failed());
            assert_eq!(long.end.unwrap() - long.start, 11);
            assert_eq!(text(p, &long), whole("long", 40));
            assert!(p.screen().is_fold(long.start + 5));
            let short = p.callbacks().command_at(Some(3)).unwrap();
            assert_eq!(text(p, &short), whole("short", 10));
            long
        });
        // Narrow and wide again, and unfolded: nothing is lost, and lines still match.
        p.resize(8, 6);
        p.resize(40, 6);
        assert!(p.unfold(long.start + 5));
        p.with_parser(|p| {
            let long = p.callbacks().command_at(None).unwrap();
            assert_eq!(long.end.unwrap() - long.start, 40);
            assert_eq!(text(p, &long), whole("long", 40));
            assert_eq!(p.callbacks().prompts().len(), 3);
        });
        let long = p.with_parser(|p| p.callbacks().command_at(None).unwrap());
        assert!(p.toggle_fold(&long));
        // Scrolling the marks out of the buffer drops them.
        for _ in 0..200 {
            p.feed(b"x\r\n");
        }
        p.with_parser(|p| assert!(p.callbacks().last_command().is_none()));
    }

    #[test]
    fn folded_lines_still_count_as_lines() {
        let p = PaneShared::mock_with_scrollback(6, 40, 100);
        p.set_fold_output(10);
        for _ in 0..50 {
            ran(&p, "long", 60, 0);
        }
        let all = p.with_parser(|p| p.screen().lines(0..usize::MAX));
        assert!(all.lines().count() <= 220, "{}", all.lines().count());
        // The marks went along, and the latest command is still whole.
        let last = p.with_parser(|p| p.callbacks().command_at(None).unwrap());
        assert!(p.toggle_fold(&last));
        let text = p.with_parser(|p| p.screen().lines(last.start..usize::MAX));
        assert!(text.contains("long 30\n"), "{text}");
    }

    #[test]
    fn a_shell_starts_from_its_full_path_and_without_what_is_not_for_it() {
        let setup = Setup::default();
        let cmd = command(std::path::Path::new("halo-nowhere.exe"), &setup, None);
        for name in ["HALO_PIPE", "HALO_TOKEN", "HALO_KEY"] {
            assert!(cmd.get_env(name).is_none(), "{name}");
        }
        assert!(cmd.get_env("NO_COLOR").is_none() || no_color_is_the_users());
        if cfg!(windows) {
            let problem = Pty::first(vec![cmd], 5, 20).err().unwrap();
            assert_eq!(problem, "halo-nowhere.exe: not found");
            // Windows' own programs, or none.
            let find = |name| on_path(name).get_program().to_owned();
            assert!(std::path::Path::new(&find("halo-nowhere.exe")).is_absolute());
            assert!(std::path::Path::new(&find("notepad")).is_absolute());
        }
    }

    #[test]
    fn a_program_under_cmd_cannot_speak_for_it() {
        let claims = |program: &str| {
            let p = PaneShared::mock(6, 40);
            let key = Secret::new().unwrap();
            let part = format!("halo={};", key.text());
            p.expect(Some(key), &[CommandBuilder::new(program)]);
            p.feed(format!("\x1b]133;C;{part}calc\x07").as_bytes());
            p.feed(format!("\x1b]9;9;{part}\\\\server\\x\x07").as_bytes());
            p.with_parser(|p| {
                let cb = p.callbacks();
                (cb.last_command().unwrap().origin, cb.cwd.is_some())
            })
        };
        assert_eq!(claims(r"C:\x\pwsh.exe"), (Origin::Shell, true));
        assert_eq!(
            claims(r"C:\Windows\system32\CMD.EXE"),
            (Origin::Claimed, false)
        );
    }

    #[test]
    fn a_link_printed_over_another_takes_its_place() {
        let p = PaneShared::mock(4, 40);
        for to in ["one", "two"] {
            p.feed(format!("\r\x1b]8;;https://{to}.test\x07docs\x1b]8;;\x07").as_bytes());
        }
        p.feed(b" \x1b]8;;https://three.test\x07x\x1b]8;;\x07");
        let urls: Vec<_> = p.with_parser(|p| p.callbacks().osc8_spans().map(|s| s.url).collect());
        assert_eq!(urls, ["https://two.test", "https://three.test"]);
    }

    #[test]
    fn a_scrolled_up_view_stays_put_when_output_folds() {
        let p = PaneShared::mock_with_scrollback(4, 40, 200);
        ran(&p, "a", 30, 0);
        ran(&p, "b", 30, 0);
        p.scroll_by(100);
        let top = || p.with_parser(|p| p.screen().rows(0, 40).next().unwrap());
        assert_eq!(top(), "$ a");
        let b = p.with_parser(|p| p.callbacks().command_at(None).unwrap());
        assert!(p.toggle_fold(&b));
        assert_eq!(top(), "$ a");
        let b = p.with_parser(|p| p.callbacks().command_at(None).unwrap());
        assert!(p.toggle_fold(&b));
        assert_eq!(top(), "$ a");
    }

    #[test]
    fn a_shell_that_only_marks_its_prompt_still_gets_a_command() {
        let p = PaneShared::mock_with_scrollback(6, 40, 60);
        p.feed(b"\x1b]133;A\x07~/halo > \x1b]133;B\x07ls -la\r\n\x1b]133;C\x07x\r\n");
        p.with_parser(|p| {
            let c = p.callbacks().command_at(None).unwrap();
            assert_eq!((c.text.as_str(), c.origin), ("ls -la", Origin::Screen));
            assert_eq!(p.callbacks().command.as_deref(), Some("ls -la"));
        });
        // Clearing the screen takes the marks below the cursor with it.
        p.feed(b"\x1b]133;D\x07\x1b[H\x1b[2J\x1b]133;A\x07> ");
        p.with_parser(|p| {
            assert!(p.callbacks().last_command().is_none());
            assert_eq!(p.callbacks().prompts(), [0]);
        });
    }
}
