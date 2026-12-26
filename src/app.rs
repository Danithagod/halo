//! Halo application state, actions, key dispatch, poll and deterministic scenes.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rune::{Key, KeyEvent, Spring, TextEdit, TextStyle, Tx, Waker};
use rune_kit::shell::TabDragState;

use crate::block::browse::Naming;
use crate::cli::Doing;
use crate::config::{self, Config, Value};
use crate::control::Control;
use crate::hints::Hint;
use crate::keymap::{Chord, Keymap, Stroke};
use crate::palette::{self, Action};
use crate::session::{self, Session, SessionPane, SessionWorkspace};
use crate::terminal::find;
use crate::terminal::grid_rows::Selection;
use crate::terminal::input::encode_key;
use crate::terminal::metrics::{self, CellMetrics};
use crate::terminal::mouse::{self, MouseAction, MouseButton, MouseMods};
use crate::terminal::pty::{Launch, PaneShared, shell_label_for};
use crate::terminal::{Pane, line_bounds, word_bounds};
use crate::theme;
use crate::tiling::{NodeId, PaneId, Preset, ResizeDir, Side, SplitDir, TileTree, Tiles};
use crate::ui::help::HELP_INPUT_KEY;
use vt100::MouseProtocolMode;

mod agents;
mod alerts;
mod blocks;
pub mod branches;
pub mod browse;
mod commands;
mod confirm;
mod console;
mod control;
mod keep;
mod meters;
pub mod overview;
#[cfg(test)]
mod page_bench;
mod panes;
mod picker;
pub mod presets;
#[cfg(test)]
mod quiet;
mod screen;
mod settings;
#[cfg(test)]
mod ui_bench;

pub use alerts::Need;
pub use blocks::{page_key, write_key};
pub use commands::PaneMenu;
pub use confirm::{Closing, Confirm};
pub use panes::{Float, PaneDrag, Target};
pub use picker::{PICKER_INPUT_KEY, Picker, PickerKind};
pub use screen::hide_console;
pub use settings::{KEYS_INPUT_KEY, Record};

/// Names a workspace for as long as it is open; its index changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WorkspaceId(pub u64);

pub struct Workspace {
    pub id: WorkspaceId,
    pub name: String,
    pub tree: TileTree,
    pub panes: BTreeMap<PaneId, Pane>,
    pub active: Option<PaneId>,
    pub zoomed: Option<PaneId>,
    /// Last layout preset applied to this workspace (`Ctrl+B Space` cycles from here).
    pub layout: Preset,
    /// The file name of its note, once it has one.
    pub note: Option<String>,
    /// The preset it was made from.
    pub preset: Option<String>,
}

/// What the rename card names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Renaming {
    Workspace(WorkspaceId),
    Pane(PaneId),
    /// Something in the directory explorer of a pane.
    Entry(PaneId, Naming),
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub text: String,
    /// Keys for what can be done about it.
    pub next: Option<Hint>,
    pub until: f64,
}

pub struct State {
    pub workspaces: Vec<Workspace>,
    pub active_ws: usize,
    next_id: u64,
    next_ws_id: u64,
    pub leader: bool,
    /// `Ctrl+B m` sub-mode: the next digit moves the active pane to that workspace.
    pub move_mode: bool,
    /// What is searched for in the keys window, while that is open.
    pub help: Option<TextEdit>,
    pub dragging_split: Option<NodeId>,
    pub drag_start_ratio: f32,
    pub split_extents: BTreeMap<NodeId, [f32; 2]>,
    pub stage_rect: [f32; 4],
    pub cell_w: f32,
    pub cell_h: f32,
    pub scale: f32,
    pub metrics_ready: bool,
    /// Terminal base style with tracking and line height snapped to the measured cell.
    pub term_style: TextStyle,
    font_epoch: u64,
    waker: Option<Waker>,
    live_mode: bool,
    pub now: f64,
    /// Quake drop-down console: dedicated shell pane, lazily spawned on first open.
    pub quake: Option<Pane>,
    /// Whether the quake console is open.
    pub quake_open: bool,
    /// Its own window, while that is on screen (`quake_window`).
    pub quake_window: Option<rune::WindowHandle>,
    /// The pane floating above the layout.
    pub float: Option<Float>,
    /// Panes taken off screen that keep running.
    pub parked: Vec<Pane>,
    /// Closed panes and workspaces that can be reopened, newest last.
    closed: Vec<panes::Closed>,
    /// The pane being dragged by its header.
    pub pane_drag: Option<PaneDrag>,
    /// Where each workspace's tab is, in window points. Of a tab in the titlebar only the start
    /// is right.
    pub tab_rects: BTreeMap<WorkspaceId, [f32; 4]>,
    /// The section of the settings shown last.
    pub settings_section: usize,
    /// The open list to pick from.
    pub picker: Option<Picker>,
    /// The presets, as they were last read.
    presets: Vec<crate::preset::Entry>,
    pub preset_form: Option<presets::PresetForm>,
    /// Commands of presets, for shells that aren't there yet.
    starting: Vec<(PaneId, String)>,
    /// The terminal that had the keys last, which blocks act on.
    last_terminal: Option<PaneId>,
    pub lookups: blocks::Lookups,
    branches: branches::Branches,
    pub meters: meters::Meters,
    /// The window is minimized or covered.
    window_hidden: bool,
    pub toast: Option<Toast>,
    /// What a program put on the clipboard last.
    program_text: Option<String>,
    /// Panes whose programs were told no when they asked for the clipboard, and how many prompts
    /// those had shown by then.
    no_copying: HashMap<PaneId, u64>,
    /// Find bar: the pane being searched (matches live on that pane's `TerminalView`).
    pub find: Option<PaneId>,
    /// Find bar query text, bound to the focused text field.
    pub find_query: TextEdit,
    /// Last motion cell reported to a pane's application (dedupes motion events).
    mouse_last: Option<(PaneId, u16, u16)>,
    /// Link currently under the pointer: `(pane, index into pane.view.links)`.
    /// The cell the pointer is on, if a link was there. What is there now is
    /// [`Self::hovered_link`]: the screen can change under a pointer that stays.
    pub hover_link: Option<(PaneId, u16, u16)>,
    /// True while swallowing the remainder of a Ctrl+Click that opened a link.
    link_click: bool,
    /// Active IME composition text shown at the terminal cursor (empty when not composing).
    pub ime_preedit: String,
    /// Absolute line of the last prompt jumped to (Alt+Up/Down), for prev/next stepping.
    /// OS window focus (from `WindowEvent::Focused`); gates DECSET 1004 focus reports.
    pub window_focused: bool,
    /// Pane currently told it has focus for DECSET 1004 reporting (pane + window focus).
    focus_sent: Option<PaneId>,
    /// When live output was last synced (see [`OUTPUT_INTERVAL`]).
    output_synced: f64,
    /// Loaded configuration (defaults for headless scenes/tests).
    pub config: Config,
    /// Leader chord parsed from `config.leader`.
    /// What every key does.
    pub keymap: Rc<Keymap>,
    /// Terminal base style from `config.font_size` / `config.line_height` (before per-cell
    /// tracking/line-height snapping in `poll`).
    base_style: TextStyle,
    /// Config warnings/errors from startup, surfaced as a toast by `setup`.
    config_messages: Vec<String>,
    /// Density, visible bars and motion, from config and the runtime toggles.
    pub chrome: theme::Chrome,
    /// Session state file for save-on-quit / restore-on-launch (`None` in headless scenes;
    /// `$HALO_STATE` opts headless runs in).
    pub state_path: Option<std::path::PathBuf>,
    keep: keep::Keep,
    /// Where everything was after the last change, to know whether the next one moves anything.
    arrangement: Option<Arrangement>,
    /// Quitting ends the shells in the background host too.
    stopping: bool,
    /// Command palette open state, query, selection and current fuzzy matches.
    pub palette: bool,
    pub palette_query: TextEdit,
    pub palette_selected: usize,
    pub palette_matches: Vec<Action>,
    /// What the rename card names, and the text in it.
    pub renaming: Option<Renaming>,
    pub rename_query: TextEdit,
    /// The question waiting for an answer.
    pub confirm: Option<Confirm>,
    /// From when on Enter answers it.
    confirm_from: Option<Instant>,
    /// What happened in panes out of sight, oldest first.
    pub needs: Vec<Need>,
    /// What the agents in panes last said.
    agents: BTreeMap<PaneId, agents::Agent>,
    agent_work: Option<crate::block::Work<agents::Step>>,
    /// Text that waits for the user to pick an agent.
    sending: Option<agents::Sending>,
    /// The pipe the command line uses, unless it is turned off.
    control: Option<Control>,
    events: control::Events,
    /// The menu a pane opened on right click.
    pub menu: Option<PaneMenu>,
    /// The menu of a directory explorer.
    pub file_menu: Option<browse::FileMenu>,
    /// The pane whose text field has the keys.
    write_focus: Option<PaneId>,
    /// The pane whose text was last given the keys.
    write_wanted: Option<PaneId>,
    /// Added to the configured font size by the zoom keys.
    font_zoom: f32,
    /// The settings file, when there is one to read and write.
    store: Option<config::store::Store>,
    /// The settings page, while it is open.
    /// The card selected in the overview of all workspaces, while it is open.
    pub overview: Option<usize>,
    /// The last lines of every terminal as the overview opened.
    pub overview_lines: BTreeMap<PaneId, Vec<String>>,
    /// A tab in the titlebar that is being dragged to another place.
    pub tab_drag: TabDragState,
    pub settings: Option<Box<settings::Page>>,
    /// The list of keys, while it is open.
    pub keys: Option<Box<settings::Keys>>,
}

/// Element key of the find bar's text field (focused when the bar opens).
pub const FIND_INPUT_KEY: &str = "find-input";
/// Element key of the command palette's text field.
pub const PALETTE_INPUT_KEY: &str = "palette-input";
/// Element key of the workspace rename field.
pub const RENAME_INPUT_KEY: &str = "rename-input";

const RESIZE_DEBOUNCE: f64 = 0.028;

/// Shortest time between two syncs of live output, about one display frame. The first output
/// after a pause is synced at once. Without this a flood wakes the UI thousands of times per
/// frame, and Windows never gets round to drawing one.
const OUTPUT_INTERVAL: f64 = 0.008;

/// What the window's stage holds, and where.
#[derive(Clone, Debug, PartialEq)]
struct Arrangement {
    workspace: Option<WorkspaceId>,
    tiles: Tiles,
    zoomed: Option<PaneId>,
    float: Option<PaneId>,
    console: bool,
}

/// How tiles move when the layout changes: quick, with no bounce.
const LAYOUT_SPRING: Spring = Spring::new(0.18, 0.0);

/// Reserved pane id of the quake drop-down console (normal panes start at 1).
pub const QUAKE_ID: PaneId = PaneId(0);
/// Demo output for the headless quake console (live runs spawn a real shell).
const QUAKE_DEMO: &str = concat!(
    "\x1b[32mhalo quake console\x1b[0m \x1b[90m— dedicated drop-down shell · Ctrl+` toggles · Esc closes\x1b[0m\r\n",
    "\r\n",
    "\x1b[36mhalo@workstation\x1b[0m \x1b[34m~/halo\x1b[0m ❯ \x1b[1;39mhalo status --quake\x1b[0m\r\n",
    "  \x1b[36mMODE\x1b[0m    drop-down console\r\n",
    "  \x1b[36mSHELL\x1b[0m   real PTY, spawned on first open\r\n",
    "  \x1b[36mKEYS\x1b[0m    Ctrl+` toggle · Esc close · Ctrl+Alt+` from anywhere\r\n",
    "  \x1b[36mSTATE\x1b[0m   keeps running while hidden\r\n",
    "\r\n",
    "\x1b[36mhalo@workstation\x1b[0m \x1b[34m~/halo\x1b[0m ❯ ",
);

impl State {
    fn base(live_mode: bool) -> Self {
        Self::base_with(live_mode, Config::default())
    }

    fn base_with(live_mode: bool, config: Config) -> Self {
        let style = theme::term_style(config.font_size, config.line_height);
        let keymap = Rc::new(Keymap::new(&config));
        let chrome = theme::Chrome::from_config(&config);
        theme::wear(&config.theme);
        Self {
            workspaces: Vec::new(),
            active_ws: 0,
            next_id: 1,
            next_ws_id: 0,
            leader: false,
            move_mode: false,
            help: None,
            dragging_split: None,
            drag_start_ratio: 0.5,
            split_extents: BTreeMap::new(),
            stage_rect: [0.0, 0.0, 1440.0, 900.0],
            cell_w: 8.1,
            cell_h: 19.0,
            scale: 2.0,
            metrics_ready: false,
            term_style: style,
            font_epoch: 0,
            waker: None,
            live_mode,
            now: 0.0,
            quake: None,
            quake_open: false,
            quake_window: None,
            float: None,
            parked: Vec::new(),
            closed: Vec::new(),
            pane_drag: None,
            tab_rects: BTreeMap::new(),
            settings_section: 0,
            picker: None,
            presets: Vec::new(),
            preset_form: None,
            starting: Vec::new(),
            toast: None,
            program_text: None,
            no_copying: HashMap::new(),
            find: None,
            find_query: TextEdit::new(""),
            mouse_last: None,
            hover_link: None,
            link_click: false,
            ime_preedit: String::new(),
            // Started behind another window, Halo hears nothing until it comes to the front.
            window_focused: !live_mode,
            focus_sent: None,
            output_synced: f64::NEG_INFINITY,
            last_terminal: None,
            lookups: blocks::Lookups::default(),
            branches: branches::Branches::default(),
            meters: meters::Meters::default(),
            window_hidden: false,
            config,
            keymap,
            base_style: style,
            config_messages: Vec::new(),
            chrome,
            state_path: None,
            keep: keep::Keep::default(),
            arrangement: None,
            stopping: false,
            palette: false,
            palette_query: TextEdit::new(""),
            palette_selected: 0,
            palette_matches: Vec::new(),
            renaming: None,
            rename_query: TextEdit::new(""),
            confirm: None,
            confirm_from: None,
            needs: Vec::new(),
            agents: BTreeMap::new(),
            agent_work: None,
            sending: None,
            control: None,
            events: Default::default(),
            menu: None,
            file_menu: None,
            write_focus: None,
            write_wanted: None,
            font_zoom: 0.0,
            store: None,
            overview: None,
            overview_lines: BTreeMap::new(),
            tab_drag: TabDragState::default(),
            settings: None,
            keys: None,
        }
    }

    /// Initial state: deterministic demo in headless runs, a live shell in a window.
    pub fn init() -> Self {
        if rune::is_headless() {
            Self::demo_showcase()
        } else {
            // Live launches read the config file; headless scenes/tests stay deterministic.
            let (config, messages) = config::startup();
            let mut s = Self::base_with(true, config.clone());
            s.config_messages.clone_from(messages);
            s.write_prompt();
            // Session persistence: restore the saved workspace/tile/cwd layout when enabled;
            // a missing or corrupt file silently falls back to a fresh default session.
            if s.config.persist_sessions {
                let path = session::default_path();
                s.find_host(path.as_deref());
                let saved = path.as_deref().and_then(session::load_from);
                if saved.is_some_and(|saved| s.restore_session(&saved)) {
                    s.state_path = path;
                    s.adopt_kept();
                    return s;
                }
                // The next save replaces it.
                if let Some(aside) = path.as_deref().and_then(session::keep_unread) {
                    s.set_toast(format!(
                        "the last session couldn't be read, it is kept in {}",
                        aside.display()
                    ));
                }
                s.state_path = path;
            }
            let first_name = s
                .config
                .workspace_names
                .first()
                .cloned()
                .unwrap_or_else(|| "Workspace 1".to_string());
            // Started in the folder of a preset, it opens with that.
            s.read_presets();
            let here = std::env::current_dir().unwrap_or_default();
            let preset = s.preset_for(&here.to_string_lossy());
            if preset.is_none_or(|p| s.workspace_from(&p, None).is_err()) {
                let ws = s.add_workspace(&first_name);
                let (pane, leaf) = s.make_pane(ws, 32, 110, PaneKind::Live(None));
                s.attach_first(ws, pane, leaf);
            }
            s.adopt_kept();
            s
        }
    }

    /// Panes and splits count together, since a pane's leaf has the pane's number.
    fn alloc_number(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn alloc(&mut self) -> PaneId {
        PaneId(self.alloc_number())
    }

    fn alloc_node(&mut self) -> NodeId {
        NodeId(self.alloc_number())
    }

    // ── Workspace / pane construction ───────────────────────────────────────

    fn add_workspace(&mut self, name: &str) -> usize {
        self.next_ws_id += 1;
        self.workspaces.push(Workspace {
            id: WorkspaceId(self.next_ws_id),
            name: name.to_string(),
            tree: TileTree::default(),
            panes: BTreeMap::new(),
            active: None,
            zoomed: None,
            layout: Preset::default(),
            note: None,
            preset: None,
        });
        self.workspaces.len() - 1
    }

    /// Create a pane (live or mock), insert it into workspace `ws`, and return `(pane_id, leaf_id)`.
    fn make_pane(
        &mut self,
        ws: usize,
        rows: u16,
        cols: u16,
        kind: PaneKind<'_>,
    ) -> (PaneId, NodeId) {
        // A leaf's node id is its pane id; `TileTree::split` relies on that identity for new leaves.
        let pane = self.new_pane(rows, cols, kind);
        let id = pane.id;
        if let Some(w) = self.workspaces.get_mut(ws) {
            w.panes.insert(id, pane);
        }
        (id, NodeId::of(id))
    }

    /// A pane that isn't in any layout yet.
    fn new_pane(&mut self, rows: u16, cols: u16, kind: PaneKind<'_>) -> Pane {
        let id = self.alloc();
        self.new_pane_as(id, rows, cols, kind)
    }

    fn new_pane_as(&mut self, id: PaneId, rows: u16, cols: u16, kind: PaneKind<'_>) -> Pane {
        let (shared, shell, cwd) = match kind {
            PaneKind::Live(cwd) => self.spawn_backing(id, rows, cols, cwd),
            PaneKind::Mock {
                shell,
                cwd,
                content,
            } => {
                let shared = PaneShared::mock(rows, cols);
                if !content.is_empty() {
                    shared.feed(content.as_bytes());
                }
                (shared, shell.to_string(), cwd.to_string())
            }
        };
        let mut pane = Pane::new(id, shared, shell, cwd);
        pane.view.bell_enabled = self.config.bell;
        pane
    }

    fn attach_first(&mut self, ws: usize, pane: PaneId, leaf: NodeId) {
        if let Some(w) = self.workspaces.get_mut(ws) {
            w.tree = TileTree::new(leaf, pane);
            w.active = Some(pane);
        }
    }

    fn split_in(
        &mut self,
        ws: usize,
        target: PaneId,
        dir: SplitDir,
        pane: PaneId,
        new_split: NodeId,
    ) -> bool {
        let Some(w) = self.workspaces.get_mut(ws) else {
            return false;
        };
        let Some(leaf) = w.tree.leaf_node(target) else {
            return false;
        };
        w.tree.split(leaf, dir, pane, new_split)
    }

    /// What a shell in the pane `id` needs to use the command line.
    fn shell_env(&self, id: PaneId) -> Vec<(&'static str, String)> {
        let mut env = vec![("HALO_PANE", id.to_string())];
        if let Some(control) = &self.control {
            env.push(("HALO_PIPE", control.address.name().into()));
            env.push(("HALO_TOKEN", control.address.token().into()));
            // A login profile can change XDG_RUNTIME_DIR before the CLI runs.
            #[cfg(target_os = "macos")]
            if let Ok(dir) = crate::pipe::socket_dir()
                && let Some(dir) = dir.to_str()
            {
                env.push(("HALO_PIPE_DIR", dir.to_owned()));
            }
            // `halo` is this program, also when it isn't installed anywhere. Last, so that it
            // hides nothing.
            let path = std::env::var_os("PATH").unwrap_or_default();
            let folder = std::env::current_exe()
                .ok()
                .and_then(|e| Some(e.parent()?.to_owned()));
            let path = std::env::join_paths(std::env::split_paths(&path).chain(folder));
            if let Some(path) = path.ok().and_then(|p| p.into_string().ok()) {
                env.push(("PATH", path));
            }
        }
        env
    }

    /// A new shell, its label and its folder: `cwd` if that is a folder, else Halo's own.
    /// `id` is the pane it is for.
    fn spawn_backing(
        &self,
        id: PaneId,
        rows: u16,
        cols: u16,
        cwd: Option<&str>,
    ) -> (Arc<PaneShared>, String, String) {
        self.spawn_or_attach(id, (rows, cols), cwd, None, None)
    }

    /// Take up the shell that the background host calls `attach`, or start one with the text
    /// `above` in its scrollback.
    fn spawn_or_attach(
        &self,
        id: PaneId,
        (rows, cols): (u16, u16),
        cwd: Option<&str>,
        attach: Option<String>,
        above: Option<String>,
    ) -> (Arc<PaneShared>, String, String) {
        let folder = cwd
            .map(|c| std::path::Path::new(c.trim()))
            .filter(|p| p.is_dir());
        let cwd = match (folder, cwd) {
            (Some(folder), _) => folder.to_string_lossy().into_owned(),
            // Without a real shell the folder is only a label.
            (None, Some(cwd)) if !self.live_mode => cwd.to_string(),
            _ => std::env::current_dir()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| "~".to_string()),
        };
        let configured = if self.config.shell.trim().is_empty() {
            None
        } else {
            Some(self.config.shell.as_str())
        };
        if self.live_mode
            && let Some(waker) = self.waker.clone()
        {
            let launch = Launch {
                program: configured,
                cwd: folder,
                scrollback: self.config.scrollback,
                integrate: self.config.shell_integration,
                prompt: &self.config.prompt,
                env: self.shell_env(id),
                above,
            };
            if let Some(seat) = self.seat(id, attach) {
                let shared = PaneShared::hosted(rows, cols, waker, &launch, seat);
                shared.set_fold_output(self.config.fold_output);
                return (shared, shell_label_for(configured), cwd);
            }
            match PaneShared::spawn(rows, cols, waker, &launch) {
                Ok(shared) => {
                    shared.set_fold_output(self.config.fold_output);
                    let label = shell_label_for(configured);
                    return (shared, label, cwd);
                }
                Err(err) => {
                    let shared = PaneShared::mock(rows, cols);
                    shared.feed(
                        format!("\x1b[1;31mHalo could not start a shell.\x1b[0m\r\n{err}\r\n")
                            .as_bytes(),
                    );
                    return (shared, "error".to_string(), cwd);
                }
            }
        }
        let shared = PaneShared::mock(rows, cols);
        shared.feed(b"\x1b[36mhalo\x1b[0m mock pane \x1b[2m(headless)\x1b[0m\r\n");
        (shared, "shell".to_string(), cwd)
    }

    // ── Accessors ───────────────────────────────────────────────────────────

    pub fn ws(&self) -> Option<&Workspace> {
        self.workspaces.get(self.active_ws)
    }

    pub fn ws_mut(&mut self) -> Option<&mut Workspace> {
        self.workspaces.get_mut(self.active_ws)
    }

    /// The pane receiving keyboard input: the quake console while it is open, else the floating
    /// pane while it has focus, else the active tile of the current workspace.
    pub fn active_pane(&self) -> Option<&Pane> {
        if self.quake_open
            && let Some(q) = &self.quake
        {
            return Some(q);
        }
        if let Some(float) = self.float.as_ref().filter(|f| f.focused) {
            return Some(&float.pane);
        }
        let w = self.ws()?;
        w.panes.get(&w.active?)
    }

    pub fn active_pane_mut(&mut self) -> Option<&mut Pane> {
        if self.quake_open && self.quake.is_some() {
            return self.quake.as_mut();
        }
        if self.float_focused() {
            return self.float.as_mut().map(|f| &mut f.pane);
        }
        let w = self.ws_mut()?;
        let id = w.active?;
        w.panes.get_mut(&id)
    }

    fn pane_mut(&mut self, pane_id: PaneId) -> Option<&mut Pane> {
        if pane_id == QUAKE_ID {
            return self.quake.as_mut();
        }
        self.workspaces
            .iter_mut()
            .find_map(|w| w.panes.get_mut(&pane_id))
            .or_else(|| {
                let float = self.float.as_mut().map(|f| &mut f.pane);
                float
                    .into_iter()
                    .chain(&mut self.parked)
                    .find(|p| p.id == pane_id)
            })
    }

    pub fn pane(&self, pane_id: PaneId) -> Option<&Pane> {
        if pane_id == QUAKE_ID {
            return self.quake.as_ref();
        }
        self.workspaces
            .iter()
            .find_map(|w| w.panes.get(&pane_id))
            .or_else(|| {
                let float = self.float.as_ref().map(|f| &f.pane);
                float
                    .into_iter()
                    .chain(&self.parked)
                    .find(|p| p.id == pane_id)
            })
    }

    // ── Mouse reporting to applications ──────────────────────────────────────

    /// Hit-test a viewport point against the pane's detected links.
    pub fn link_at(&self, pane_id: PaneId, x: f32, y: f32) -> Option<String> {
        let pane = self.pane(pane_id)?;
        let (cw, ch) = (self.cell_w.max(1.0), self.cell_h.max(1.0));
        let (col, row) = mouse::cell_at(x, y, cw, ch, pane.view.cols(), pane.view.rows());
        pane.view
            .links
            .iter()
            .find(|l| l.contains(row, col))
            .map(|l| l.url.clone())
    }

    /// Update the hovered link from a pointer position. Returns true when it changed.
    pub fn update_hover_link(&mut self, pane_id: PaneId, x: f32, y: f32, tx: &mut Tx) -> bool {
        let (cw, ch) = (self.cell_w.max(1.0), self.cell_h.max(1.0));
        let before = self.hovered_link().cloned();
        self.hover_link = self.pane(pane_id).and_then(|pane| {
            let (col, row) = mouse::cell_at(x, y, cw, ch, pane.view.cols(), pane.view.rows());
            let mut links = pane.view.links.iter();
            links
                .any(|l| l.contains(row, col))
                .then_some((pane_id, row, col))
        });
        if self.hovered_link() == before.as_ref() {
            return false;
        }
        tx.instant();
        true
    }

    /// The link under the pointer.
    pub fn hovered_link(&self) -> Option<&crate::terminal::links::LinkSpan> {
        let (id, row, col) = self.hover_link?;
        let links = &self.pane(id)?.view.links;
        links.iter().find(|l| l.contains(row, col))
    }

    /// Drop the hovered link when the pointer leaves its pane.
    pub fn clear_hover_link(&mut self, pane_id: PaneId, tx: &mut Tx) {
        let file = self.forget_file_link(pane_id);
        let url = self.hover_link.take_if(|(p, ..)| *p == pane_id).is_some();
        if file || url {
            tx.instant();
        } else {
            tx.live_only();
        }
    }

    /// Pointer drag over a terminal viewport. Ctrl+Click on a detected link opens it; when the
    /// pane's application enabled mouse reporting (and Shift is not held as a local-selection
    /// bypass), forward press / drag / release to its PTY; otherwise run local text selection.
    pub fn terminal_drag(&mut self, pane_id: PaneId, drag: &mut rune::Drag, tx: &mut Tx) {
        use rune::Phase;
        // Swallow the rest of the gesture that opened a link (no stray release to the app).
        if self.link_click {
            if drag.phase == Phase::Up {
                self.link_click = false;
            }
            return;
        }
        let mods = drag.press_mods;
        let follow =
            drag.phase == Phase::Down && (mods.cmd || mods.ctrl) && !mods.alt && !mods.shift;
        if follow && let Some(pane) = self.pane(pane_id) {
            let (cw, ch) = (self.cell_w.max(1.0), self.cell_h.max(1.0));
            let (cols, rows) = (pane.view.cols(), pane.view.rows());
            let (col, row) = mouse::cell_at(drag.x, drag.y, cw, ch, cols, rows);
            if self.follow_file_link(pane_id, col, row, tx) {
                self.mouse_last = None;
                self.link_click = true;
                tx.instant();
                return;
            }
        }
        if follow && let Some(url) = self.link_at(pane_id, drag.x, drag.y) {
            self.focus_pane(pane_id);
            self.mouse_last = None;
            self.link_click = true;
            match tx.open_url(&url) {
                Ok(()) => self.set_toast(format!("opened {}", short_link(&url))),
                Err(e) => self.set_toast(format!("link failed: {e}")),
            }
            tx.instant();
            return;
        }
        if self.block_drag(pane_id, drag, tx) {
            return;
        }
        let shift = mods.shift;
        let reporting = !shift
            && self
                .pane_mut(pane_id)
                .is_some_and(|p| mouse::enabled(p.view.meta.mouse_mode));
        if !reporting {
            if drag.phase == Phase::Down {
                self.mouse_last = None;
            }
            self.selection_drag(pane_id, drag, tx);
            return;
        }
        if drag.phase == Phase::Down {
            self.focus_pane(pane_id);
            self.mouse_last = None;
        }
        let (cw, ch) = (self.cell_w.max(1.0), self.cell_h.max(1.0));
        let mods = MouseMods::from_mods(drag.press_mods);
        let last = self.mouse_last;
        let action = match drag.phase {
            Phase::Down => MouseAction::Press,
            Phase::Move => MouseAction::Drag,
            Phase::Up => MouseAction::Release,
        };
        let (bytes, next_last) = {
            let Some(pane) = self.pane_mut(pane_id) else {
                return;
            };
            let (mode, enc) = (pane.view.meta.mouse_mode, pane.view.meta.mouse_encoding);
            let (col, row) =
                mouse::cell_at(drag.x, drag.y, cw, ch, pane.view.cols(), pane.view.rows());
            if drag.phase == Phase::Move && last == Some((pane_id, col, row)) {
                tx.live_only();
                return;
            }
            let bytes = mouse::encode(mode, enc, Some(MouseButton::Left), action, col, row, mods)
                .unwrap_or_default();
            if !bytes.is_empty() {
                pane.shared.write(&bytes);
            }
            let next_last = match drag.phase {
                Phase::Move => Some((pane_id, col, row)),
                Phase::Up => None,
                Phase::Down => last,
            };
            (bytes, next_last)
        };
        self.mouse_last = next_last;
        if drag.phase == Phase::Move {
            tx.live_only(); // The program draws what the drag does.
        } else if !bytes.is_empty() {
            tx.instant();
        }
    }

    /// Buttonless pointer motion over a viewport: updates link hover and, in AnyMotion
    /// (`?1003`) mode, forwards motion to the application.
    pub fn terminal_hover(&mut self, pane_id: PaneId, ev: rune::PointerEvent, tx: &mut Tx) {
        let mut changed = self.update_hover_link(pane_id, ev.x, ev.y, tx);
        if self.hover_link.is_none() && !ev.pressing {
            changed |= self.look_for_file(pane_id, ev.x, ev.y, tx);
        }
        if !changed {
            // Most moves change nothing on screen, so the window isn't built again for them.
            tx.live_only();
        }
        if ev.pressing {
            return; // held-button motion is reported by `terminal_drag`
        }
        let last = self.mouse_last;
        let (cw, ch) = (self.cell_w.max(1.0), self.cell_h.max(1.0));
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        if pane.view.meta.mouse_mode != MouseProtocolMode::AnyMotion {
            return;
        }
        let (col, row) = mouse::cell_at(ev.x, ev.y, cw, ch, pane.view.cols(), pane.view.rows());
        if last == Some((pane_id, col, row)) {
            return;
        }
        let (mode, enc) = (pane.view.meta.mouse_mode, pane.view.meta.mouse_encoding);
        if let Some(bytes) = mouse::encode(
            mode,
            enc,
            None,
            MouseAction::Move,
            col,
            row,
            MouseMods::default(),
        ) {
            pane.shared.write(&bytes);
            self.mouse_last = Some((pane_id, col, row));
        }
    }

    /// Secondary (right) click over a viewport: forwarded as a press+release when reporting,
    /// otherwise it opens the pane's menu.
    pub fn terminal_secondary(&mut self, pane_id: PaneId, ev: rune::PointerEvent, tx: &mut Tx) {
        let (cw, ch) = (self.cell_w.max(1.0), self.cell_h.max(1.0));
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        let (mode, enc) = (pane.view.meta.mouse_mode, pane.view.meta.mouse_encoding);
        if !mouse::enabled(mode) {
            self.open_pane_menu(pane_id, ev, tx);
            return;
        }
        let (col, row) = mouse::cell_at(ev.x, ev.y, cw, ch, pane.view.cols(), pane.view.rows());
        let mut bytes = Vec::new();
        for action in [MouseAction::Press, MouseAction::Release] {
            if let Some(b) = mouse::encode(
                mode,
                enc,
                Some(MouseButton::Right),
                action,
                col,
                row,
                MouseMods::default(),
            ) {
                bytes.extend_from_slice(&b);
            }
        }
        if !bytes.is_empty() {
            pane.shared.write(&bytes);
            tx.instant();
        }
    }

    /// Wheel over a viewport: forward wheel buttons to an application that enabled mouse
    /// reporting (Shift bypasses to local scrollback); otherwise scroll scrollback locally.
    pub fn terminal_wheel(&mut self, pane_id: PaneId, ev: rune::WheelEvent, tx: &mut Tx) -> bool {
        let notches = ev.ticks.unwrap_or(ev.dy / 32.0);
        let notches_x = ev.ticks_x.unwrap_or(ev.dx / 32.0);
        if !self.is_terminal(pane_id) {
            let lines = -(notches * 3.0).round() as isize;
            if lines != 0 {
                self.block_scroll(pane_id, lines, tx);
            }
            return lines != 0;
        }
        let shift = ev.mods.shift;
        let (cw, ch) = (self.cell_w.max(1.0), self.cell_h.max(1.0));
        let reporting = !shift
            && self
                .pane_mut(pane_id)
                .is_some_and(|p| mouse::enabled(p.view.meta.mouse_mode));
        if reporting {
            let mods = MouseMods::from_mods(ev.mods);
            let Some(pane) = self.pane_mut(pane_id) else {
                return false;
            };
            let (mode, enc) = (pane.view.meta.mouse_mode, pane.view.meta.mouse_encoding);
            let (col, row) = mouse::cell_at(ev.x, ev.y, cw, ch, pane.view.cols(), pane.view.rows());
            let mut_emit = |bytes: &mut Vec<u8>, count: i32, up: MouseButton, down: MouseButton| {
                let button = if count > 0 { up } else { down };
                for _ in 0..count.abs().min(8) {
                    if let Some(b) =
                        mouse::encode(mode, enc, Some(button), MouseAction::Press, col, row, mods)
                    {
                        bytes.extend_from_slice(&b);
                    }
                }
            };
            let mut bytes = Vec::new();
            let v = notches.round() as i32;
            if v != 0 {
                mut_emit(&mut bytes, v, MouseButton::WheelUp, MouseButton::WheelDown);
            }
            let h = notches_x.round() as i32;
            if h != 0 {
                mut_emit(
                    &mut bytes,
                    h,
                    MouseButton::WheelLeft,
                    MouseButton::WheelRight,
                );
            }
            if bytes.is_empty() {
                return false;
            }
            pane.shared.write(&bytes);
            self.focus_for_wheel(pane_id, tx);
            return true;
        }
        let lines = (notches * 3.0).round() as isize;
        if lines == 0 {
            return false;
        }
        self.focus_for_wheel(pane_id, tx);
        if let Some(p) = self.active_pane_mut() {
            p.scroll(lines);
        }
        true
    }

    /// Focus the pane under the wheel. When it has the focus already nothing changes yet: what
    /// scrolls is drawn once it has.
    fn focus_for_wheel(&mut self, pane_id: PaneId, tx: &mut Tx) {
        let had = (self.active_pane()).is_some_and(|p| p.id == pane_id && !p.view.bell)
            && self.ime_preedit.is_empty();
        self.focus_pane(pane_id);
        if had {
            tx.live_only();
        } else {
            tx.instant();
        }
    }

    /// Mouse drag over a terminal viewport: select cells, word (double click) or row (triple).
    pub fn selection_drag(&mut self, pane_id: PaneId, drag: &mut rune::Drag, tx: &mut Tx) {
        use rune::Phase;
        if drag.phase == Phase::Down {
            self.focus_pane(pane_id);
            if drag.clicks == 1 && self.unfold_at(pane_id, drag.y) {
                tx.instant();
                return;
            }
        }
        let style = self.term_style;
        let cw = self.cell_w.max(1.0);
        let ch = self.cell_h.max(1.0);
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        let cols = pane.view.cols().max(1);
        let rows_n = pane.view.rows().max(1);
        let (col, row) = mouse::cell_at(drag.x, drag.y, cw, ch, cols, rows_n);
        let line = pane.shared.top_line() + usize::from(row);
        let mut dirty = false;
        let mut copy = false;
        match drag.phase {
            Phase::Down => {
                let selection = pane.shared.with_parser(|p| {
                    let (screen, gone) = (p.screen(), p.callbacks().discarded());
                    if drag.clicks >= 3 {
                        let (first, last) = line_bounds(screen, line - gone);
                        return Selection {
                            anchor: (first + gone, 0),
                            focus: (last + gone, cols - 1),
                            word: false,
                        };
                    }
                    let word = (drag.clicks == 2)
                        .then(|| word_bounds(screen.row_cells(row), col))
                        .flatten();
                    let (start, end) = word.unwrap_or((col, col));
                    Selection {
                        anchor: (line, start),
                        focus: (line, end),
                        word: word.is_some(),
                    }
                });
                pane.view.select(selection, &pane.shared);
                dirty = true;
            }
            Phase::Move => {
                if let Some(sel) = pane.view.selection.as_mut()
                    && sel.focus != (line, col)
                    // The end of a double click isn't a drag.
                    && !(sel.word && (sel.anchor.0, sel.focus.0) == (line, line)
                        && (sel.anchor.1..=sel.focus.1).contains(&col))
                {
                    sel.focus = (line, col);
                    dirty = true;
                }
                if !dirty {
                    tx.live_only();
                }
            }
            Phase::Up => {
                if drag.cancelled() {
                    if pane.view.clear_selection() {
                        dirty = true;
                    }
                } else if pane.view.selection.is_some_and(|s| s.is_empty())
                    && pane.view.clear_selection()
                {
                    dirty = true;
                }
                copy = !drag.cancelled() && pane.view.selection.is_some();
            }
        }
        if dirty {
            pane.view.mark_dirty();
            pane.shared.mark_dirty();
            pane.sync(style);
            tx.instant();
        }
        if copy
            && self.config.copy_on_select
            && let Some(pane) = self.pane(pane_id)
            && let Some(text) = pane.view.selected_text(&pane.shared)
        {
            tx.copy(text);
        }
    }

    /// Copy the active pane's selection to the system clipboard and clear it.
    pub fn copy_selection(&mut self, tx: &mut Tx) -> bool {
        let style = self.term_style;
        let copied = {
            let Some(pane) = self.active_pane_mut() else {
                return false;
            };
            let block = pane.block.as_ref().map(|h| &h.block);
            if let Some(text) = block.and_then(|b| b.selected()) {
                (!text.is_empty()).then(|| {
                    let count = text.chars().count();
                    tx.copy(text);
                    count
                })
            } else if block.is_some_and(|b| b.page().is_some()) {
                let text = tx.text_selection().map(|t| t.text.clone());
                text.filter(|t| !t.is_empty()).map(|text| {
                    let count = text.chars().count();
                    tx.copy(text);
                    tx.clear_text_selection();
                    count
                })
            } else if let Some(text) = pane.view.selected_text(&pane.shared) {
                let count = text.chars().count();
                tx.copy(text);
                pane.view.clear_selection();
                pane.view.mark_dirty();
                pane.shared.mark_dirty();
                pane.sync(style);
                Some(count)
            } else {
                None
            }
        };
        match copied {
            Some(n) => {
                self.set_toast(format!("copied {n} chars"));
                tx.instant();
                true
            }
            None => {
                self.set_toast("nothing is selected: drag over text first");
                tx.instant();
                false
            }
        }
    }

    /// Start a new shell in a pane, in the folder the old one was in.
    pub(super) fn restart(&mut self, id: PaneId) {
        let Some(pane) = self.pane(id) else {
            return;
        };
        if pane.block.is_some() {
            return self.set_toast("only terminals can be restarted");
        }
        let cwd = pane.current_dir();
        let (rows, cols) = (pane.target_rows.max(12), pane.target_cols.max(40));
        let fresh = self.spawn_backing(id, rows, cols, Some(&cwd));
        if let Some(pane) = self.pane_mut(id) {
            pane.restart(fresh);
        }
        self.agents.remove(&id);
        self.ime_preedit.clear();
        self.set_toast("pane restarted");
    }

    fn set_toast(&mut self, text: impl Into<String>) {
        /// More than fits in any window.
        const MAX: usize = 400;
        let text: String = text.into();
        let start = text
            .char_indices()
            .nth(MAX)
            .map_or(&*text, |(i, _)| &text[..i]);
        self.toast = Some(Toast {
            text: crate::plain::shown(start).into_owned(),
            next: None,
            until: self.now + 2.4,
        });
    }

    /// [`Self::set_toast`] with the keys of `action`, if it has any, and what it `does`.
    fn set_toast_with(&mut self, text: impl Into<String>, action: Action, does: &'static str) {
        self.set_toast(text);
        let keys = self.keymap.hint(action);
        if let Some(toast) = self.toast.as_mut().filter(|_| !keys.is_empty()) {
            toast.next = Some(Hint {
                keys: keys.into(),
                does: does.into(),
            });
        }
    }

    // ── Shell integration: prompt jumps ─────────────────────────────────────

    /// Jump the active pane's viewport to the previous (`up`) or next OSC 133 prompt mark,
    /// wrapping at the ends. Returns false when the pane has no marks.
    pub fn jump_prompt(&mut self, up: bool) -> bool {
        let Some(pane) = self.active_pane() else {
            return false;
        };
        let prompts = pane.shared.prompts();
        // A program that has the screen gets its keys.
        if prompts.is_empty() || pane.shared.with_parser(|p| p.screen().alternate_screen()) {
            return false;
        }
        let shared = Arc::clone(&pane.shared);
        let len = pane.view.meta.scrollback_len;
        let view_start = len.saturating_sub(pane.view.meta.scrollback);
        let reference = self.jumped_to().unwrap_or(view_start);
        let target = if up {
            prompts
                .iter()
                .rev()
                .find(|&&line| line < reference)
                .or_else(|| prompts.iter().max())
        } else {
            prompts
                .iter()
                .find(|&&line| line > reference)
                .or_else(|| prompts.iter().min())
        };
        let Some(&line) = target else {
            return false;
        };
        let n = prompts.iter().filter(|&&l| l <= line).count();
        let total = prompts.len();
        shared.scroll_to_line(line);
        let top = shared.top_line();
        if let Some(pane) = self.active_pane_mut() {
            pane.jumped = Some((line, top));
        }
        self.set_toast(format!("prompt {n}/{total}"));
        true
    }

    /// The line of the prompt jumped to in the active pane, until something is typed there or the
    /// view moves.
    fn jumped_to(&self) -> Option<usize> {
        let pane = self.active_pane()?;
        let (line, top) = pane.jumped?;
        (pane.shared.top_line() == top).then_some(line)
    }

    // ── Actions ─────────────────────────────────────────────────────────────

    pub fn split_active(&mut self, dir: SplitDir) {
        let Some(beside) = self.beside() else {
            return;
        };
        let new = self.split_pane(beside, dir, None);
        if let (Some(new), Some(w)) = (new, self.ws_mut()) {
            w.active = Some(new);
            self.unfocus_float();
        }
    }

    /// The pane that a new terminal goes beside.
    fn beside(&self) -> Option<PaneId> {
        let w = self.ws()?;
        let active = w.active?;
        // The files pane is no place for a terminal: split the one beside it.
        let edge = w.tree.edge.contains(&active);
        let terminal = self.last_terminal.filter(|t| w.panes.contains_key(t));
        terminal.filter(|_| edge).or(Some(active))
    }

    /// Open a shell beside the pane `id`, in the folder `cwd` or else in that pane's. The new
    /// pane doesn't get the focus.
    pub fn split_pane(&mut self, id: PaneId, dir: SplitDir, cwd: Option<&str>) -> Option<PaneId> {
        let index = self
            .workspaces
            .iter()
            .position(|w| w.panes.contains_key(&id))?;
        let beside = &self.workspaces[index].panes[&id];
        let (rows, cols) = (beside.target_rows.max(12), beside.target_cols.max(40));
        let cwd = cwd.map_or_else(|| beside.current_dir(), String::from);
        let leaf = self.workspaces[index].tree.leaf_node(id)?;
        let (new, new_split) = (self.alloc(), self.alloc_node());
        if !self.workspaces[index].tree.split(leaf, dir, new, new_split) {
            return None;
        }
        let (shared, shell, cwd) = self.spawn_backing(new, rows, cols, Some(&cwd));
        let w = &mut self.workspaces[index];
        w.zoomed = None;
        let mut pane = Pane::new(new, shared, shell, cwd);
        pane.view.bell_enabled = self.config.bell;
        w.panes.insert(new, pane);
        Some(new)
    }

    pub fn toggle_zoom(&mut self) {
        if self.float_focused() {
            return self.set_toast("a floating pane can't be zoomed");
        }
        let Some(w) = self.ws_mut() else { return };
        if w.zoomed.is_some() {
            w.zoomed = None;
        } else if let Some(active) = w.active {
            w.zoomed = Some(active);
        }
    }

    pub fn focus_pane(&mut self, pane: PaneId) {
        self.move_mode = false;
        if let Some(float) = self.float.as_mut().filter(|f| f.pane.id == pane) {
            float.focused = true;
            float.pane.view.clear_bell();
            self.ime_preedit.clear();
            return;
        }
        let Some(w) = self.ws_mut() else { return };
        if !w.panes.contains_key(&pane) {
            return;
        }
        w.active = Some(pane);
        if let Some(p) = w.panes.get_mut(&pane) {
            p.view.clear_bell();
        }
        if w.zoomed.is_some_and(|z| z != pane) {
            w.zoomed = None;
        }
        self.unfocus_float();
        self.ime_preedit.clear();
    }

    pub fn focus_next(&mut self) {
        self.unfocus_float();
        let Some(w) = self.ws_mut() else { return };
        w.zoomed = None;
        let order = w.tree.pane_ids();
        if order.len() < 2 {
            return;
        }
        let cur = w
            .active
            .and_then(|a| order.iter().position(|p| *p == a))
            .unwrap_or(0);
        w.active = Some(order[(cur + 1) % order.len()]);
    }

    pub fn focus_dir(&mut self, dx: i32, dy: i32) {
        let [_, _, w, h] = self.stage_rect;
        let stage = [w.max(600.0), h.max(400.0)];
        self.unfocus_float();
        let Some(w) = self.ws_mut() else { return };
        let Some(active) = w.active else { return };
        // From the layout: while a pane is zoomed, the others have no place on screen.
        let mut tiles = w.tree.tiles().panes;
        for (_, rect) in &mut tiles {
            *rect = [0, 1, 2, 3].map(|i| rect[i] * stage[i % 2]);
        }
        let Some(i) = tiles.iter().position(|(id, _)| *id == active) else {
            return;
        };
        let (_, from) = tiles.remove(i);
        if let Some(next) = directional_target(from, &tiles, dx, dy) {
            w.zoomed = None;
            w.active = Some(next);
        }
    }

    pub fn equalize(&mut self) {
        if let Some(w) = self.ws_mut() {
            w.tree.equalize();
            self.set_toast("layout equalized");
        }
    }

    /// Apply a layout preset to the active workspace: the same panes are re-tiled around
    /// fresh splits (no PTY restarts), zoom is cleared, and the active pane stays focused.
    pub fn apply_preset(&mut self, preset: Preset) -> bool {
        let Some(w) = self.workspaces.get(self.active_ws) else {
            return false;
        };
        // Panes at an edge stay there.
        let (edge, panes): (Vec<_>, Vec<_>) = w
            .tree
            .pane_ids()
            .into_iter()
            .partition(|p| w.tree.edge.contains(p));
        if panes.is_empty() {
            return false;
        }
        let main = w.active.filter(|a| panes.contains(a)).unwrap_or(panes[0]);
        let split_ids: Vec<NodeId> = (0..panes.len().saturating_sub(1))
            .map(|_| self.alloc_node())
            .collect();
        let Some(mut tree) = TileTree::preset(&panes, main, preset, &split_ids) else {
            return false;
        };
        for pane in edge {
            tree.insert_at_edge(Side::Left, pane, self.alloc_node(), blocks::FILES_SHARE);
        }
        if let Some(w) = self.workspaces.get_mut(self.active_ws) {
            w.tree = tree;
            w.zoomed = None;
            w.layout = preset;
        }
        self.set_toast(format!("layout {}", preset.name()));
        true
    }

    /// `Ctrl+B Space`: advance the active workspace to the next layout preset.
    pub fn cycle_layout(&mut self) -> bool {
        let next = self.ws().map(|w| w.layout.next()).unwrap_or_default();
        self.apply_preset(next)
    }

    /// Change the density and say so. Pane sizes follow from the next layout, so nothing about the
    /// terminals has to be thrown away.
    pub fn toggle_density(&mut self) {
        let next = if self.chrome.slim {
            "comfortable"
        } else {
            "slim"
        };
        self.change("density", &Value::Str(next.into()));
        self.set_toast(format!("density {next}"));
    }

    /// Runtime toggle: show/hide the workspace tabs in the titlebar.
    pub fn toggle_command_bar(&mut self) {
        let on = !self.chrome.command_bar;
        self.change("show_command_bar", &Value::Bool(on));
        self.set_toast(format!("workspace tabs {}", on_off(on)));
    }

    /// Runtime toggle: workspace tabs in the titlebar ↔ down the side.
    pub fn toggle_tabs(&mut self) {
        let next = if self.chrome.vertical_tabs {
            "horizontal"
        } else {
            "vertical"
        };
        self.show_tabs();
        self.change("tabs", &Value::Str(next.into()));
        self.set_toast(format!("{next} tabs"));
    }

    /// Runtime: what vertical tabs show, in turn.
    pub fn cycle_tabs_show(&mut self) {
        let next = match self.chrome.tabs_show {
            theme::TabsShow::Names => "details",
            theme::TabsShow::Details => "panes",
            theme::TabsShow::Panes => "names",
        };
        self.show_tabs();
        if !self.chrome.vertical_tabs {
            self.change("tabs", &Value::Str("vertical".into()));
        }
        self.change("tabs_show", &Value::Str(next.into()));
        self.set_toast(format!("tabs show {next}"));
    }

    fn show_tabs(&mut self) {
        if !self.chrome.command_bar {
            self.change("show_command_bar", &Value::Bool(true));
        }
    }

    /// A drag on the edge of the vertical tabs. The width is saved on release.
    pub fn drag_tabs_edge(&mut self, d: &mut rune::Drag, tx: &mut Tx) {
        let [min, max] = crate::config::settings::TABS_WIDTH.map(|n| n as f32);
        match d.phase {
            rune::Phase::Down => d.data_rect[2] = self.chrome.tabs_w,
            rune::Phase::Move => {
                self.chrome.tabs_w = (d.data_rect[2] + d.dx).round().clamp(min, max);
                tx.instant();
            }
            rune::Phase::Up if d.cancelled() => {
                self.chrome.tabs_w = self.config.tabs_width as f32;
                tx.instant();
            }
            rune::Phase::Up => {
                let width = self.chrome.tabs_w as i64;
                if width != self.config.tabs_width as i64 {
                    self.change("tabs_width", &Value::Int(width));
                }
                self.commit_layout(tx);
            }
        }
    }

    /// Show or hide the status bar.
    pub fn toggle_status_rail(&mut self) {
        let on = !self.chrome.status_rail;
        self.change("show_status_rail", &Value::Bool(on));
        self.set_toast(format!("status bar {}", on_off(on)));
    }

    /// Runtime toggle: reduced motion on/off.
    pub fn toggle_motion(&mut self) {
        let reduced = !self.chrome.reduced_motion;
        self.change("reduced_motion", &Value::Bool(reduced));
        self.set_toast(if reduced {
            "motion reduced"
        } else {
            "motion full"
        });
    }

    /// Whether something in front of the panes has the keys.
    pub fn overlaid(&self) -> bool {
        self.find.is_some()
            || self.help.is_some()
            || self.confirm.is_some()
            || self.menu.is_some()
            || self.file_menu.is_some()
            || self.palette
            || self.picker.is_some()
            || self.renaming.is_some()
            || self.preset_form.is_some()
            || self.overview.is_some()
            || self.settings.is_some()
            || self.keys.is_some()
    }

    fn arrange(&self) -> Arrangement {
        let w = self.ws();
        Arrangement {
            workspace: w.map(|w| w.id),
            tiles: w.map(|w| w.tree.tiles()).unwrap_or_default(),
            zoomed: w.and_then(|w| w.zoomed),
            float: self.float.as_ref().map(|f| f.pane.id),
            console: self.quake_open,
        }
    }

    /// Finish a change to what is on screen. Panes that just came into view are brought up to
    /// date first, so none shows a stale frame. Then panes glide to their new places, unless
    /// motion is reduced. Anything else is there at once: settings, lists, menus and questions
    /// are waited for. Rune applies the system's own Reduce Motion setting itself.
    pub fn commit_layout(&mut self, tx: &mut Tx) {
        self.keep.touched = true;
        self.sync_visible();
        self.focus_writing(tx);
        let now = Some(self.arrange());
        let moves = self.arrangement != now;
        self.arrangement = now;
        if moves && !self.chrome.reduced_motion {
            tx.motion(LAYOUT_SPRING);
        } else {
            tx.instant();
        }
    }

    /// Bring every pane on screen up to date with its terminal. The rest stay dirty until they
    /// are shown. Returns true when anything the view draws changed.
    fn sync_visible(&mut self) -> bool {
        let (style, cell_w) = (self.term_style, self.cell_w);
        let mut changed = false;
        let mut sync = |pane: &mut Pane| {
            pane.view.cell_w = cell_w;
            changed |= pane.sync(style);
        };
        for (i, w) in self.workspaces.iter_mut().enumerate() {
            let zoomed = w.zoomed;
            for (id, pane) in &mut w.panes {
                if i == self.active_ws && zoomed.is_none_or(|z| z == *id) {
                    sync(pane);
                }
            }
        }
        if (self.quake_open || self.quake_window.is_some())
            && let Some(pane) = &mut self.quake
        {
            sync(pane);
        }
        if let Some(float) = &mut self.float {
            sync(&mut float.pane);
        }
        changed
    }

    /// The panes on screen.
    fn shown_panes(&self) -> impl Iterator<Item = &Pane> {
        let shown = self.ws().into_iter().flat_map(|w| {
            w.panes
                .iter()
                .filter(|(id, _)| w.zoomed.is_none_or(|z| z == **id))
                .map(|(_, pane)| pane)
        });
        shown
            .chain(self.quake.as_ref().filter(|_| self.quake_shown()))
            .chain(self.float.as_ref().map(|f| &f.pane))
    }

    /// A live pane on screen has output that hasn't been synced.
    fn output_waiting(&self) -> bool {
        self.shown_panes()
            .any(|pane| pane.shared.is_live() && pane.shared.is_dirty())
    }

    /// Sync the panes on screen, holding live output back to one sync per [`OUTPUT_INTERVAL`].
    /// Returns whether anything changed, and how long to wait for output that was held back.
    fn sync_paced(&mut self, now: f64) -> (bool, Option<f64>) {
        if self.output_waiting() {
            let wait = self.output_synced + OUTPUT_INTERVAL - now;
            if wait > 0.0 {
                return (false, Some(wait));
            }
            self.output_synced = now;
        }
        (self.sync_visible(), None)
    }

    /// Every pane there is, except closed ones.
    pub fn every_pane(&self) -> impl Iterator<Item = &Pane> {
        self.workspaces
            .iter()
            .flat_map(|w| w.panes.values())
            .chain(self.quake.as_ref())
            .chain(self.float.as_ref().map(|f| &f.pane))
            .chain(&self.parked)
    }

    /// [`Self::every_pane`], to change them.
    fn all_panes(&mut self) -> impl Iterator<Item = &mut Pane> {
        self.workspaces
            .iter_mut()
            .flat_map(|w| w.panes.values_mut())
            .chain(self.quake.as_mut())
            .chain(self.float.as_mut().map(|f| &mut f.pane))
            .chain(&mut self.parked)
    }

    /// Swap the active pane with its previous (`delta = -1`) or next (`delta = 1`) neighbor in
    /// leaf order. The active pane keeps focus and moves to the new slot.
    pub fn swap_active(&mut self, delta: isize) -> bool {
        let Some(w) = self.ws_mut() else { return false };
        let Some(active) = w.active else { return false };
        let ids = w.tree.pane_ids();
        if ids.len() < 2 {
            return false;
        }
        let Some(idx) = ids.iter().position(|p| *p == active) else {
            return false;
        };
        let n = ids.len() as isize;
        let other = ids[((idx as isize + delta).rem_euclid(n)) as usize];
        let swapped = w.tree.swap_panes(active, other);
        if swapped {
            w.zoomed = None;
        }
        swapped
    }

    /// Grow the active pane in `dir` by one step (3 % of the nearest matching split).
    pub fn resize_active(&mut self, dir: ResizeDir) -> bool {
        let Some(w) = self.ws_mut() else { return false };
        if w.zoomed.is_some() {
            return false;
        }
        let Some(active) = w.active else { return false };
        w.tree.resize_dir(active, dir, 0.03)
    }

    /// Move the active pane into workspace `target` (0-based). A target equal to the workspace
    /// count creates a new workspace at the end. The source workspace must keep at least one
    /// pane; the moved pane is inserted beside the target's active pane (split right, balanced)
    /// and becomes the focused pane of the target workspace.
    pub fn move_active_to_workspace(&mut self, target: usize) -> bool {
        let count = self.workspaces.len();
        if target > count || (target == self.active_ws && !self.float_focused()) {
            return false;
        }
        let Some(pane) = self.take_active() else {
            self.set_toast("the last pane stays here");
            return false;
        };
        // Moving past the last workspace makes a new one.
        let to = if target == count {
            let name = self.free_name();
            self.add_workspace(&name)
        } else {
            target
        };
        let name = self.workspaces[to].name.clone();
        self.active_ws = to;
        self.attach(pane, None, Side::Right);
        self.leader = false;
        self.move_mode = false;
        self.set_toast(format!("moved to {name}"));
        true
    }

    /// Move the active pane out of its workspace into a new workspace of its own (the source
    /// workspace must keep at least one pane).
    pub fn break_out_active(&mut self) -> bool {
        self.move_active_to_workspace(self.workspaces.len())
    }

    // ── Command palette / rename ────────────────────────────────────────────

    pub fn open_palette(&mut self, tx: &mut Tx) {
        self.palette = true;
        self.palette_query = TextEdit::new("");
        self.palette_selected = 0;
        self.read_presets();
        self.recompute_palette();
        self.leader = false;
        self.help = None;
        self.ime_preedit.clear();
        let _ = self.close_find();
        tx.focus(PALETTE_INPUT_KEY, false);
        self.commit_layout(tx);
    }

    /// Recompute palette matches for the current query (resets the selection to the top).
    pub fn recompute_palette(&mut self) {
        let presets: Vec<Action> = (self.presets.iter())
            .map(|e| Action::UsePreset(palette::known(&e.name())))
            .collect();
        self.palette_matches = palette::filter_with(&self.palette_query.text, &presets);
        self.palette_selected = 0;
    }

    /// Move the palette selection by `delta` rows (wraps).
    pub fn palette_move(&mut self, delta: isize) {
        let n = self.palette_matches.len();
        if n == 0 {
            self.palette_selected = 0;
            return;
        }
        let cur = self.palette_selected.min(n - 1) as isize;
        self.palette_selected = (cur + delta).rem_euclid(n as isize) as usize;
    }

    /// Run the selected palette action and close the palette.
    pub fn palette_run(&mut self, tx: &mut Tx) -> bool {
        let Some(&action) = self.palette_matches.get(self.palette_selected) else {
            return false;
        };
        self.palette = false;
        self.run_action(action, tx)
    }

    /// Execute a palette action. Shared by the palette and config `[keys]` bindings.
    pub fn run_action(&mut self, action: Action, tx: &mut Tx) -> bool {
        self.move_mode = false;
        // They would change what is behind the console.
        if self.quake_open && action.is_layout() {
            self.set_toast("the console has no layout, close it first");
            self.leader = false;
            tx.instant();
            return true;
        }
        match action {
            Action::SplitRight => {
                self.split_active(SplitDir::Right);
            }
            Action::SplitDown => {
                self.split_active(SplitDir::Down);
            }
            Action::ClosePane => self.close_active(tx),
            Action::ReopenClosed => self.reopen_closed(),
            Action::ParkPane => self.park_active(),
            Action::FloatPane => self.toggle_float(),
            Action::FindPane => {
                self.open_picker(PickerKind::Panes, tx);
            }
            Action::Files => self.toggle_files(tx),
            Action::Browse => self.toggle_block("browse", tx),
            Action::Git => self.toggle_block("git", tx),
            Action::Tasks => self.toggle_block("tasks", tx),
            Action::Board => self.toggle_block("board", tx),
            Action::Note => self.toggle_block("note", tx),
            Action::TidyText => self.tidy_text(tx),
            Action::OpenFile => {
                self.open_file_picker(tx);
                return true;
            }
            Action::NextAgent => self.next_agent(tx),
            Action::StartAgent => {
                self.open_picker(PickerKind::Agents, tx);
                return true;
            }
            Action::SendToAgent => self.send_to_agent(tx),
            Action::NeedsYou => {
                self.open_picker(PickerKind::Needs, tx);
                return true;
            }
            Action::RenamePane => {
                self.open_rename_pane(tx);
                return true;
            }
            Action::RestartPane => {
                if let Some(id) = self.active_pane().map(|p| p.id) {
                    self.close(Closing::Restart(id), tx);
                }
            }
            Action::Zoom => self.toggle_zoom(),
            Action::Equalize => self.equalize(),
            Action::FocusLeft => self.focus_dir(-1, 0),
            Action::FocusDown => self.focus_dir(0, 1),
            Action::FocusUp => self.focus_dir(0, -1),
            Action::FocusRight => self.focus_dir(1, 0),
            Action::FocusNext => self.focus_next(),
            Action::ResizeLeft => {
                self.resize_active(ResizeDir::Left);
            }
            Action::ResizeDown => {
                self.resize_active(ResizeDir::Down);
            }
            Action::ResizeUp => {
                self.resize_active(ResizeDir::Up);
            }
            Action::ResizeRight => {
                self.resize_active(ResizeDir::Right);
            }
            Action::SwapPrev => {
                self.swap_active(-1);
            }
            Action::SwapNext => {
                self.swap_active(1);
            }
            Action::BreakOut => {
                self.break_out_active();
            }
            Action::MoveToWorkspace(n) => {
                self.move_active_to_workspace(n.saturating_sub(1));
            }
            Action::NewWorkspace => self.new_workspace(),
            Action::SavePreset => self.open_save_preset(tx),
            Action::Presets => self.open_presets(tx),
            Action::UsePreset(name) => self.use_preset(name, tx),
            Action::RenameWorkspace => {
                self.open_rename(tx);
                return true;
            }
            Action::NextWorkspace => self.cycle_workspace(1),
            Action::PrevWorkspace => self.cycle_workspace(-1),
            Action::MoveWorkspaceBack => self.shift_workspace(-1),
            Action::MoveWorkspaceForward => self.shift_workspace(1),
            Action::Overview => {
                self.toggle_overview(tx);
                return true;
            }
            Action::CycleLayout => {
                self.cycle_layout();
            }
            Action::ToggleDensity => self.toggle_density(),
            Action::ToggleCommandBar => self.toggle_command_bar(),
            Action::ToggleTabs => self.toggle_tabs(),
            Action::CycleTabsShow => self.cycle_tabs_show(),
            Action::ToggleStatusRail => self.toggle_status_rail(),
            Action::ToggleMotion => self.toggle_motion(),
            Action::Theme(i) => {
                if let Some(look) = theme::LOOKS.get(i) {
                    self.change(config::settings::THEME, &Value::Str(look.name.into()));
                }
            }
            Action::Prompt(i) => {
                if let Some(style) = crate::prompt::STYLES.get(i) {
                    self.change(config::settings::PROMPT, &Value::Str(style.name.into()));
                    if !self.config.shell_integration {
                        self.set_toast("prompt styles need shell integration, which is off");
                    }
                }
            }
            Action::Preset(p) => {
                self.apply_preset(p);
            }
            Action::Find => {
                self.open_find(tx);
                return true;
            }
            Action::ToggleQuake => {
                self.toggle_quake(tx);
                return true;
            }
            Action::ClearTerminal => self.clear_terminal(),
            Action::OpenScrollback => self.open_scrollback(),
            Action::FontLarger => self.zoom_font(Some(1.0)),
            Action::FontSmaller => self.zoom_font(Some(-1.0)),
            Action::FontReset => self.zoom_font(None),
            Action::ToggleHelp => self.toggle_help(tx),
            Action::MovePane => self.move_mode = true,
            Action::PrevPrompt | Action::NextPrompt => {
                if !self.jump_prompt(action == Action::PrevPrompt) {
                    self.set_toast("no prompts here: the shell has to report them");
                }
            }
            Action::Workspace(n) => self.select_workspace(n.saturating_sub(1)),
            Action::CloseWorkspace => {
                if let Some(id) = self.ws().map(|w| w.id) {
                    self.close(Closing::Workspace(id), tx);
                }
                return true;
            }
            Action::Copy => {
                if !self.copy_files(tx) {
                    self.copy_selection(tx);
                }
                return true;
            }
            Action::Paste => {
                self.paste_clipboard(tx);
                return true;
            }
            Action::Palette => {
                self.open_palette(tx);
                return true;
            }
            Action::Settings => {
                self.open_settings(tx);
                return true;
            }
            Action::Keys => {
                self.open_keys(tx);
                return true;
            }
            Action::SettingsFile => self.open_settings_file(),
            Action::CopyOutput
            | Action::CopyCommand
            | Action::RunAgain
            | Action::SelectOutput
            | Action::FoldOutput
            | Action::OutputTable => {
                self.run_command_action(action, None, tx);
            }
            Action::Quit => {
                self.close(Closing::App, tx);
                return true;
            }
            Action::QuitAll => {
                self.close(Closing::Everything, tx);
                return true;
            }
        }
        self.commit_layout(tx);
        true
    }

    /// Open the card that renames the workspace.
    pub fn open_rename(&mut self, tx: &mut Tx) {
        if let Some((id, name)) = self.ws().map(|w| (w.id, w.name.clone())) {
            self.open_name_card(Renaming::Workspace(id), &name, tx);
        }
    }

    /// Open the card that names the active pane.
    pub fn open_rename_pane(&mut self, tx: &mut Tx) {
        if let Some((id, name)) = self.active_pane().map(|p| (p.id, p.label().to_string())) {
            self.open_name_card(Renaming::Pane(id), &name, tx);
        }
    }

    fn open_name_card(&mut self, what: Renaming, name: &str, tx: &mut Tx) {
        self.rename_query = TextEdit::new(name);
        // Selected, so typing replaces it.
        self.rename_query
            .set_selection(0, self.rename_query.text.len());
        self.renaming = Some(what);
        self.leader = false;
        self.ime_preedit.clear();
        tx.focus(RENAME_INPUT_KEY, false);
        self.commit_layout(tx);
    }

    /// Commit the name: trimmed, capped at 24 characters. An empty one leaves a workspace as it
    /// is, and gives a pane its shell's name back.
    pub fn commit_rename(&mut self, tx: &mut Tx) -> bool {
        let Some(what) = self.renaming.take() else {
            return false;
        };
        let asked = self.rename_query.text.clone();
        let name: String = asked.trim().chars().take(24).collect();
        match what {
            Renaming::Pane(id) => {
                // A long name that wasn't touched stays whole.
                let kept = |p: &&mut Pane| p.label() != asked;
                if let Some(pane) = self.pane_mut(id).filter(kept) {
                    pane.name = Some(name).filter(|n| !n.is_empty() && *n != pane.shell);
                }
            }
            Renaming::Entry(id, naming) => {
                let name = self.rename_query.text.clone();
                self.entry_named(id, naming, &name, tx);
            }
            Renaming::Workspace(_) if name.is_empty() => return false,
            Renaming::Workspace(id) => {
                let mut all = self.workspaces.iter_mut();
                if let Some(w) = all.find(|w| w.id == id && w.name != asked) {
                    w.name = name;
                }
            }
        }
        true
    }

    // ── Session persistence ─────────────────────────────────────────────────

    /// State file path used for saving: explicit `state_path`, else `$HALO_STATE` for headless
    /// runs (so scripts never touch the platform state file), else the platform path when
    /// `persist_sessions` is enabled.
    fn session_path(&self) -> Option<std::path::PathBuf> {
        if let Some(p) = &self.state_path {
            return Some(p.clone());
        }
        if !self.live_mode {
            return std::env::var_os("HALO_STATE")
                .filter(|v| !v.is_empty())
                .map(std::path::PathBuf::from);
        }
        if self.config.persist_sessions {
            session::default_path()
        } else {
            None
        }
    }

    /// Snapshot the current workspaces as a serialisable [`Session`]: names, layout presets,
    /// tile topologies (directions + ratios), active/zoomed pane and per-pane cwds (shell-
    /// reported OSC 7 cwd when present, else the spawn cwd).
    pub fn to_session(&self) -> Option<Session> {
        if self.workspaces.is_empty() {
            return None;
        }
        let mut workspaces = Vec::with_capacity(self.workspaces.len());
        for w in &self.workspaces {
            let tree = w.tree.shape()?;
            let mut panes: Vec<SessionPane> = Vec::with_capacity(w.panes.len());
            for pane in w.panes.values() {
                panes.push(self.session_pane(pane));
            }
            if panes.is_empty() {
                continue;
            }
            let active = w.active.filter(|a| w.panes.contains_key(a));
            let zoomed = w.zoomed.filter(|z| Some(*z) == active);
            workspaces.push(SessionWorkspace {
                name: w.name.clone(),
                layout: w.layout,
                note: w.note.clone(),
                preset: w.preset.clone(),
                active,
                zoomed,
                panes,
                tree,
            });
        }
        if workspaces.is_empty() {
            return None;
        }
        let active_ws = self.active_ws.min(workspaces.len() - 1);
        Some(Session {
            active_ws,
            workspaces,
            parked: self.parked.iter().map(|p| self.session_pane(p)).collect(),
            floating: self
                .float
                .as_ref()
                .map(|f| (self.session_pane(&f.pane), f.rect)),
            console: self
                .quake
                .as_ref()
                .map(|p| self.session_pane(p))
                .filter(|p| p.host.is_some()),
        })
    }

    /// Persist the current session to the state file (no-op when persistence is off or no
    /// path is available). Returns true when the file was written.
    pub fn save_session(&self) -> bool {
        if !self.config.persist_sessions {
            return false;
        }
        let Some(path) = self.session_path() else {
            return false;
        };
        let Some(sess) = self.to_session() else {
            return false;
        };
        session::save_to(&path, &sess).is_ok()
    }

    /// Rebuild the workspaces from a [`Session`]: fresh pane ids and split ids are allocated
    /// (the leaf/pane identity invariant is kept), panes start as placeholders that `setup`
    /// spawns in their saved cwds, and the saved active workspace/pane/zoom/layout are restored.
    /// Returns false (leaving the current state untouched) when the session is inconsistent.
    pub fn restore_session(&mut self, sess: &Session) -> bool {
        if sess.workspaces.is_empty() || sess.active_ws >= sess.workspaces.len() {
            return false;
        }
        // Validate before mutating so a bad session never leaves half-built state.
        for sw in &sess.workspaces {
            let ids: std::collections::BTreeSet<PaneId> = sw.panes.iter().map(|p| p.id).collect();
            let leaves: Vec<PaneId> = sw.tree.leaves();
            let leaf_set: std::collections::BTreeSet<PaneId> = leaves.iter().copied().collect();
            if ids.is_empty()
                || ids.len() != sw.panes.len()
                || leaf_set != ids
                || leaves.len() != ids.len()
            {
                return false;
            }
            if sw.active.is_some_and(|a| !ids.contains(&a))
                || sw.zoomed.is_some_and(|z| !ids.contains(&z))
            {
                return false;
            }
        }
        self.workspaces.clear();
        self.active_ws = 0;
        for sw in &sess.workspaces {
            let ws_idx = self.add_workspace(&sw.name);
            if let Some(w) = self.workspaces.get_mut(ws_idx) {
                w.layout = sw.layout;
                w.note.clone_from(&sw.note);
                w.preset.clone_from(&sw.preset);
            }
            let mut map: BTreeMap<PaneId, PaneId> = BTreeMap::new();
            for sp in &sw.panes {
                let pane = self.restored(sp);
                map.insert(sp.id, pane.id);
                if let Some(w) = self.workspaces.get_mut(ws_idx) {
                    w.panes.insert(pane.id, pane);
                }
            }
            let split_ids: Vec<NodeId> = (0..sw.tree.split_count())
                .map(|_| self.alloc_node())
                .collect();
            let Some(mut tree) = TileTree::from_shape(&sw.tree, &map, &split_ids) else {
                self.workspaces.clear();
                return false;
            };
            for sp in &sw.panes {
                if sp.block.as_ref().is_some_and(|(kind, _)| kind == "files") {
                    tree.edge.extend(map.get(&sp.id));
                }
            }
            let active = sw
                .active
                .and_then(|id| map.get(&id).copied())
                .or_else(|| tree.pane_ids().first().copied());
            let zoomed = sw
                .zoomed
                .and_then(|id| map.get(&id).copied())
                .filter(|z| Some(*z) == active);
            if let Some(w) = self.workspaces.get_mut(ws_idx) {
                w.tree = tree;
                w.active = active;
                w.zoomed = zoomed;
            }
        }
        self.active_ws = sess.active_ws.min(self.workspaces.len().saturating_sub(1));
        for saved in &sess.parked {
            let pane = self.restored(saved);
            self.parked.push(pane);
        }
        if let Some((saved, rect)) = &sess.floating {
            let pane = self.restored(saved);
            self.float = Some(Float {
                pane,
                rect: *rect,
                focused: false,
            });
        }
        if let Some(saved) = &sess.console
            && let Some(attach) = self.kept_host(saved)
        {
            let shared = PaneShared::mock(20, 100);
            let mut pane = Pane::new(QUAKE_ID, shared, "shell", saved.cwd.clone());
            pane.view.bell_enabled = self.config.bell;
            pane.attach = Some(attach);
            self.quake = Some(pane);
        }
        self.leader = false;
        true
    }

    /// A new workspace: the preset of the folder the user is in, if it is to open by itself.
    pub fn new_workspace(&mut self) {
        self.read_presets();
        let folder = self.folder_now();
        if let Some(preset) = self.preset_for(&folder)
            && self.workspace_from(&preset, Some(&folder)).is_ok()
        {
            return;
        }
        self.new_workspace_in(None);
    }

    /// A name for a new workspace: the first free number from its place on.
    pub(super) fn free_name(&self) -> String {
        (self.workspaces.len() + 1..)
            .map(|n| format!("Workspace {n}"))
            .find(|name| self.workspaces.iter().all(|w| w.name != *name))
            .unwrap_or_default()
    }

    /// Open a workspace whose shell starts in `cwd`, and show it.
    pub fn new_workspace_in(&mut self, cwd: Option<&str>) {
        let name = self.free_name();
        let ws = self.add_workspace(&name);
        let (pane, leaf) = self.make_pane(ws, 32, 110, PaneKind::Live(cwd));
        self.attach_first(ws, pane, leaf);
        self.active_ws = ws;
        self.leader = false;
        let _ = self.close_find();
        self.unfocus_float();
        self.ime_preedit.clear();
    }

    pub fn cycle_workspace(&mut self, delta: isize) {
        if self.workspaces.is_empty() {
            return;
        }
        let n = self.workspaces.len() as isize;
        let next = (self.active_ws as isize + delta).rem_euclid(n) as usize;
        self.active_ws = next;
        let _ = self.close_find();
        self.ime_preedit.clear();
    }

    /// Go to the workspace with this id, as a press on its tab does.
    pub fn show_workspace(&mut self, id: WorkspaceId, tx: &mut Tx) {
        if let Some(i) = self.workspaces.iter().position(|w| w.id == id) {
            self.select_workspace(i);
            self.leader = false;
            self.overview = None;
            self.commit_layout(tx);
        }
    }

    pub fn select_workspace(&mut self, index: usize) {
        if index < self.workspaces.len() {
            self.active_ws = index;
            let _ = self.close_find();
            self.ime_preedit.clear();
        }
    }

    // ── Layout callbacks ────────────────────────────────────────────────────

    pub fn note_pane_rect(&mut self, pane_id: PaneId, rect: [f32; 4], tx: &mut Tx) {
        let ready = self.metrics_ready;
        let (cw, ch) = (self.cell_w, self.cell_h);
        let now = self.now;
        let mut wake = false;
        let mut page = false;
        if let Some(pane) = self.pane_mut(pane_id) {
            page = (pane.block.as_ref()).is_some_and(|h| h.block.page().is_some());
            let layout = |w| (crate::ui::page::diagram_width(w), browse::columns(w));
            let before = layout(pane.rect[2]);
            wake = update_pane_rect(pane, rect, ready, cw, ch, now);
            // Diagrams are drawn for a width, and columns need one.
            if page && before != layout(rect[2]) {
                tx.instant();
            }
        }
        // The find bar sits in the corner of the pane it searches.
        if !page && self.find != Some(pane_id) {
            // Cells keep their count until the program was told of the new size.
            tx.live_only();
        }
        if wake {
            tx.wake_after(Duration::from_millis((RESIZE_DEBOUNCE * 1000.0) as u64 + 1));
        }
    }

    pub fn note_split_extent(&mut self, split: NodeId, w: f32, h: f32) {
        let next = [w, h];
        match self.split_extents.get(&split) {
            Some(prev) if (prev[0] - w).abs() < 0.5 && (prev[1] - h).abs() < 0.5 => {}
            _ => {
                self.split_extents.insert(split, next);
            }
        }
    }

    pub fn drag_divider(&mut self, split: NodeId, drag: &mut rune::Drag, tx: &mut Tx) {
        use rune::Phase;
        match drag.phase {
            Phase::Down => {
                self.dragging_split = Some(split);
                self.drag_start_ratio = self.ws().and_then(|w| w.tree.ratio(split)).unwrap_or(0.5);
            }
            Phase::Move => {
                if self.dragging_split != Some(split) {
                    return;
                }
                let extent_wh = self.split_extents.get(&split).copied();
                let start_ratio = self.drag_start_ratio;
                let Some(w) = self.ws_mut() else { return };
                let Some(info) = w.tree.split_info(split) else {
                    return;
                };
                let extent = extent_wh
                    .map(|e| match info.dir {
                        SplitDir::Right => e[0],
                        SplitDir::Down => e[1],
                    })
                    .unwrap_or(0.0);
                if extent > 1.0 {
                    let delta = match info.dir {
                        SplitDir::Right => drag.dx,
                        SplitDir::Down => drag.dy,
                    };
                    w.tree.set_ratio(split, start_ratio + delta / extent);
                }
            }
            Phase::Up => {
                if self.dragging_split == Some(split) {
                    self.dragging_split = None;
                }
            }
        }
        tx.instant();
    }

    pub fn paste_clipboard(&mut self, tx: &mut Tx) {
        tx.read_clipboard(|s: &mut State, content, tx| {
            s.paste(content.text(), tx);
        });
    }

    pub fn toggle_help(&mut self, tx: &mut Tx) {
        self.help = match self.help {
            Some(_) => None,
            None => {
                tx.focus(HELP_INPUT_KEY, false);
                Some(TextEdit::new(""))
            }
        };
        self.leader = false;
    }

    // ── Find in terminal ─────────────────────────────────────────────────────

    /// The pane the find bar searches.
    pub fn find_pane(&self) -> Option<&Pane> {
        let id = self.find?;
        self.pane(id)
    }

    /// The address of the link under the pointer.
    pub fn hovered_url(&self) -> Option<&str> {
        self.hovered_link().map(|l| l.url.as_str())
    }

    /// Open the find bar on the active pane (empty query, input focused).
    pub fn open_find(&mut self, tx: &mut Tx) {
        self.leader = false;
        if self.block_search(tx) {
            return;
        }
        let Some(pane) = self.active_pane() else {
            return;
        };
        let pane_id = pane.id;
        self.ime_preedit.clear();
        self.find_query = TextEdit::new("");
        self.find = Some(pane_id);
        self.leader = false;
        let style = self.term_style;
        if let Some(p) = self.pane_mut(pane_id) {
            p.view.clear_selection();
            p.view.mark_dirty();
            p.shared.mark_dirty();
            p.sync(style);
        }
        self.recompute_find();
        tx.focus(FIND_INPUT_KEY, false);
        self.commit_layout(tx);
    }

    /// Close the find bar and clear the pane's match highlights.
    pub fn close_find(&mut self) -> bool {
        let Some(pane_id) = self.find.take() else {
            return false;
        };
        let style = self.term_style;
        let mut cleared = false;
        if let Some(p) = self.pane_mut(pane_id) {
            if let Some(held) = &mut p.block {
                held.block.find("");
                held.dirty = true;
            }
            cleared = p.view.set_find(Vec::new(), None);
            if cleared {
                p.view.mark_dirty();
                p.shared.mark_dirty();
                p.sync(style);
            }
        }
        cleared
    }

    /// Rescan the searched pane for the current query and pick the nearest in-view match.
    /// Returns true when view-visible state changed.
    pub fn recompute_find(&mut self) -> bool {
        let Some(pane_id) = self.find else {
            return false;
        };
        let query = self.find_query.text.clone();
        let style = self.term_style;
        let Some(pane) = self.pane_mut(pane_id) else {
            return false;
        };
        if let Some(held) = &mut pane.block {
            let before = held.block.found();
            held.block.find(&query);
            held.dirty = true;
            let changed = before != held.block.found();
            return pane.sync(style) || changed;
        }
        let (matches, len, offset) = pane.shared.with_parser_mut(|parser| {
            let screen = parser.screen_mut();
            let len = screen.scrollback_len();
            let offset = screen.scrollback();
            (find::scan(screen, &query), len, offset)
        });
        // Keep the active match across live rescans when it is still present; otherwise pick the
        // nearest match at or below the current viewport top.
        let prev_active = pane
            .view
            .find_active
            .and_then(|i| pane.view.find_matches.get(i).copied());
        let active = prev_active
            .and_then(|p| matches.iter().position(|m| *m == p))
            .or_else(|| find::first_in_view(&matches, len, offset));
        if pane.view.set_find(matches, active) {
            pane.view.mark_dirty();
            pane.shared.mark_dirty();
            pane.sync(style);
            true
        } else {
            false
        }
    }

    /// Which match the find bar is at, and how many there are.
    pub fn find_count(&self) -> (Option<usize>, usize) {
        match self.find_pane() {
            Some(Pane {
                block: Some(held), ..
            }) => held.block.found(),
            Some(pane) => (pane.view.find_active, pane.view.find_matches.len()),
            None => (None, 0),
        }
    }

    /// Jump to the next (newer) or previous (older) match, scrolling it into view.
    pub fn find_jump(&mut self, forward: bool, tx: &mut Tx) {
        let Some(pane_id) = self.find else {
            return;
        };
        let style = self.term_style;
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        if pane.block.is_some() {
            self.with_block(pane_id, tx, |b, asks| {
                b.find_step(forward, asks);
                true
            });
            return;
        }
        let n = pane.view.find_matches.len();
        if n == 0 {
            return;
        }
        let cur = pane.view.find_active.unwrap_or(0);
        let next = if forward {
            (cur + 1) % n
        } else {
            (cur + n - 1) % n
        };
        let line = pane.view.find_matches[next].line;
        pane.view.find_active = Some(next);
        pane.view.mark_dirty();
        pane.shared.mark_dirty();
        pane.shared.scroll_to_line(line);
        pane.sync(style);
        tx.instant();
    }

    // ── Resize pipeline ─────────────────────────────────────────────────────

    fn recompute_targets_from_rects(&mut self, due: f64) {
        let (cw, ch) = (self.cell_w, self.cell_h);
        if cw <= 0.0 || ch <= 0.0 {
            return;
        }
        for pane in self.all_panes() {
            let [_, _, rw, rh] = pane.rect;
            if rw <= 0.0 || rh <= 0.0 {
                continue;
            }
            let cols = ((rw / cw).floor() as i64).clamp(2, 500) as u16;
            let rows = ((rh / ch).floor() as i64).clamp(1, 300) as u16;
            pane.target_cols = cols;
            pane.target_rows = rows;
            if cols == pane.view.cols() && rows == pane.view.rows() {
                pane.pending_resize = None;
            } else {
                pane.pending_resize = Some((cols, rows));
                pane.resize_due = due;
            }
        }
    }

    /// Apply pending resizes whose deadline has passed. Returns `(applied_any, next_due)`.
    fn apply_due_resizes(&mut self, now: f64) -> (bool, Option<f64>) {
        let mut applied = false;
        let mut next_due: Option<f64> = None;
        for pane in self.all_panes() {
            if let Some((cols, rows)) = pane.pending_resize {
                if pane.resize_due <= now + 1e-6 {
                    pane.pending_resize = None;
                    if cols != pane.view.cols() || rows != pane.view.rows() {
                        pane.shared.resize(cols, rows);
                        applied = true;
                    }
                } else {
                    next_due =
                        Some(next_due.map_or(pane.resize_due, |d: f64| d.min(pane.resize_due)));
                }
            }
        }
        (applied, next_due)
    }
}

// Small helper so `focus_dir` can iterate panes without exposing BTreeMap iterators everywhere.
impl Workspace {
    /// Whether `id` is its only pane.
    fn holds_only(&self, id: PaneId) -> bool {
        self.panes.len() == 1 && self.panes.contains_key(&id)
    }
}

enum PaneKind<'a> {
    /// A shell, in this folder or else Halo's own.
    Live(Option<&'a str>),
    Mock {
        shell: &'a str,
        cwd: &'a str,
        content: &'a str,
    },
}

fn rect_close(a: [f32; 4], b: [f32; 4]) -> bool {
    (a[0] - b[0]).abs() < 0.4
        && (a[1] - b[1]).abs() < 0.4
        && (a[2] - b[2]).abs() < 0.4
        && (a[3] - b[3]).abs() < 0.4
}

/// Update a pane's laid-out rect and debounced resize target. Returns true when a resize was
/// scheduled (the caller wakes after `RESIZE_DEBOUNCE`).
fn update_pane_rect(
    pane: &mut Pane,
    rect: [f32; 4],
    ready: bool,
    cw: f32,
    ch: f32,
    now: f64,
) -> bool {
    if rect_close(pane.rect, rect) {
        return false;
    }
    pane.rect = rect;
    if !(ready && cw > 0.0 && ch > 0.0) {
        return false;
    }
    let cols = ((rect[2] / cw).floor() as i64).clamp(2, 500) as u16;
    let rows = ((rect[3] / ch).floor() as i64).clamp(1, 300) as u16;
    if cols == pane.target_cols && rows == pane.target_rows {
        return false;
    }
    pane.target_cols = cols;
    pane.target_rows = rows;
    if cols == pane.view.cols() && rows == pane.view.rows() {
        pane.pending_resize = None;
        false
    } else {
        pane.pending_resize = Some((cols, rows));
        pane.resize_due = now + RESIZE_DEBOUNCE;
        true
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// Whether `ev` is a chord a text field edits with, such as Ctrl+A or Ctrl+Left.
fn is_editing_chord(ev: &KeyEvent) -> bool {
    let m = ev.mods;
    let ctrl = m.ctrl || m.cmd;
    // Left Ctrl and Alt together write a character on many keyboards, as AltGr does.
    let types = |t: &str| !t.is_empty() && !t.chars().any(char::is_control);
    if ctrl && m.alt {
        return matches!(&ev.key, Key::Text(t) if types(t));
    }
    ctrl && match ev.key {
        Key::Left | Key::Right | Key::Home | Key::End | Key::Backspace | Key::Delete => true,
        _ => !m.shift && matches!(ctrl_char(ev), Some('a' | 'c' | 'v' | 'x' | 'y' | 'z')),
    }
}

/// Shorten a URL for toast text.
fn short_link(url: &str) -> String {
    const MAX: usize = 48;
    if url.chars().count() <= MAX {
        url.to_string()
    } else {
        let mut s: String = url.chars().take(MAX - 1).collect();
        s.push('…');
        s
    }
}

/// Pick the best pane in direction `(dx, dy)` from `cur`. Overlapping candidates win; ties break
/// on perpendicular distance.
fn directional_target(
    cur: [f32; 4],
    candidates: &[(PaneId, [f32; 4])],
    dx: i32,
    dy: i32,
) -> Option<PaneId> {
    if cur[2] <= 0.0 || cur[3] <= 0.0 {
        return None;
    }
    let (cx, cy) = (cur[0] + cur[2] * 0.5, cur[1] + cur[3] * 0.5);
    let (cl, ct, cr, cb) = (cur[0], cur[1], cur[0] + cur[2], cur[1] + cur[3]);
    let mut best: Option<(bool, f32, PaneId)> = None;
    for &(id, r) in candidates {
        if r[2] <= 0.0 || r[3] <= 0.0 {
            continue;
        }
        let (ox, oy) = (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
        let (ol, ot, or, ob) = (r[0], r[1], r[0] + r[2], r[1] + r[3]);
        let (primary, perp, overlap) = if dx > 0 {
            if ox <= cx + 8.0 {
                continue;
            }
            (ox - cx, (oy - cy).abs(), (cb.min(ob) - ct.max(ot)).max(0.0))
        } else if dx < 0 {
            if ox >= cx - 8.0 {
                continue;
            }
            (cx - ox, (oy - cy).abs(), (cb.min(ob) - ct.max(ot)).max(0.0))
        } else if dy > 0 {
            if oy <= cy + 8.0 {
                continue;
            }
            (oy - cy, (ox - cx).abs(), (cr.min(or) - cl.max(ol)).max(0.0))
        } else {
            if oy >= cy - 8.0 {
                continue;
            }
            (cy - oy, (ox - cx).abs(), (cr.min(or) - cl.max(ol)).max(0.0))
        };
        let overlaps = overlap > 1.0;
        let score = if overlaps {
            primary + 0.6 * perp
        } else {
            primary + 3.0 * perp
        };
        let better = match best {
            None => true,
            Some((b_overlap, b_score, _)) => {
                (overlaps && !b_overlap) || (overlaps == b_overlap && score < b_score)
            }
        };
        if better {
            best = Some((overlaps, score, id));
        }
    }
    best.map(|(_, _, id)| id)
}

// ── App hooks ───────────────────────────────────────────────────────────────

pub fn setup(s: &mut State, waker: Waker) {
    s.waker = Some(waker.clone());
    if !s.live_mode || rune::is_headless() {
        return;
    }
    // What is in it says which programs Halo starts.
    if let Some(folder) = session::own_folder().filter(|f| f.is_dir())
        && let Err(e) = guard::make_private(&folder)
    {
        s.config_messages
            .push(format!("others can get at Halo's own folder: {e}"));
    }
    screen::drop_old_exports();
    if s.config.control {
        match crate::control::start(waker, s.old_address()) {
            Ok(control) => s.control = Some(control),
            Err(e) => s
                .config_messages
                .push(format!("no command line control: {e}")),
        }
    }
    // Replace placeholder panes with real shells now that the waker exists. Restored panes start
    // in the folder saved with them.
    let waiting: Vec<_> = s
        .all_panes()
        .filter(|p| !p.shared.is_live() && p.block.is_none())
        .map(|p| (p.id, p.cwd.clone(), p.attach.clone()))
        .collect();
    for (id, cwd, attach) in waiting {
        let above = s.saved_output(id).filter(|_| attach.is_none());
        let fresh = s.spawn_or_attach(id, (32, 110), Some(&cwd), attach.clone(), above);
        if let Some(pane) = s.pane_mut(id) {
            pane.restart(fresh);
            pane.attach = attach;
        }
    }
    s.open_waiting();
    s.start_commands();
    if guard::is_elevated() {
        s.config_messages
            .push("running as administrator: so does all you start here, until it closes".into());
    }
    s.store = config::default_path().map(|path| config::store::Store::open(path, s.waker.clone()));
    // Config warnings/errors surface as a startup toast (first message, plus a count).
    let messages = std::mem::take(&mut s.config_messages);
    s.tell_config(&messages);
}

pub fn poll(s: &mut State, t: f64, tx: &mut Tx) -> bool {
    s.now = t;
    let mut changed = s.poll_settings();
    // They are asked for as the window opens.
    if t < 5.0 {
        s.poll_shortcuts();
    }
    s.focus_writing(tx);

    // 1. Cell metrics (depends on display scale and font epoch).
    let scale = tx.scale();
    let epoch = rune::text::font_epoch();
    let scale_changed =
        !s.metrics_ready || (s.scale - scale).abs() > 0.001 || s.font_epoch != epoch;
    if scale_changed {
        let CellMetrics {
            cell_w,
            cell_h,
            tracking,
            ..
        } = metrics::measure(s.base_style, scale);
        // Glyphs must be spaced exactly one cell apart: tracking = cell_w - advance, and the line
        // height is the snapped cell height.
        let next_style = s.base_style.tracking(tracking).lh(cell_h);
        let metrics_changed = !s.metrics_ready
            || (cell_w - s.cell_w).abs() > 0.001
            || (cell_h - s.cell_h).abs() > 0.001
            || next_style != s.term_style;
        s.scale = scale;
        s.cell_w = cell_w;
        s.cell_h = cell_h;
        s.term_style = next_style;
        s.font_epoch = epoch;
        if !s.metrics_ready {
            s.arrangement = Some(s.arrange());
        }
        s.metrics_ready = true;
        if metrics_changed {
            for pane in s.all_panes() {
                pane.view.invalidate_rows();
            }
            s.recompute_targets_from_rects(t);
            changed = true;
        }
    }

    // 2. Sync the panes on screen. The others keep parsing on their own threads and are synced
    // when they are shown; only their alerts and clipboard writes matter until then.
    let (mut term_changed, held) = s.sync_paced(t);
    if let Some(wait) = held {
        tx.wake_after(Duration::from_secs_f64(wait));
    }
    let mut clip: Option<(PaneId, String)> = None;
    for pane in s.all_panes() {
        // OSC 52 clipboard writes requested by applications (captured on the reader thread).
        clip = (pane.shared.take_clipboard())
            .map(|text| (pane.id, text))
            .or(clip);
    }
    if let Some((pane, text)) = clip {
        s.program_clipboard(pane, text, tx);
        changed = true;
    }

    changed |= s.poll_control(tx);
    changed |= s.poll_alerts(tx);
    changed |= s.poll_places();
    changed |= s.poll_agents(tx);
    changed |= s.poll_blocks(tx);
    changed |= s.poll_branches(tx);
    changed |= s.poll_meters(tx);
    if term_changed && s.recheck_file_link() {
        changed = true;
    }

    // 2b. Focus reporting (DECSET 1004): report pane and window focus transitions as
    // `CSI O` (out) / `CSI I` (in) to panes whose application asked for them.
    let focused_now = if s.in_front() {
        match &s.float {
            _ if s.quake_open => Some(QUAKE_ID),
            Some(float) if float.focused => Some(float.pane.id),
            _ => s.ws().and_then(|w| w.active),
        }
    } else {
        None
    };
    let prev_focus = s.focus_sent;
    if focused_now != prev_focus {
        if let Some(old) = prev_focus
            && let Some(pane) = s.pane(old)
            && pane.view.meta.focus_reporting
        {
            pane.shared.write(b"\x1b[O");
        }
        if let Some(new) = focused_now
            && let Some(pane) = s.pane(new)
            && pane.view.meta.focus_reporting
        {
            pane.shared.write(b"\x1b[I");
        }
        s.focus_sent = focused_now;
    }
    // An application that enables 1004 while its pane already has focus gets focus-in at once.
    if let Some(id) = focused_now
        && let Some(pane) = s.pane_mut(id)
    {
        let enables = pane.view.meta.focus_enables;
        if enables != pane.view.focus_announced {
            pane.view.focus_announced = enables;
            if prev_focus == Some(id) && pane.view.meta.focus_reporting {
                pane.shared.write(b"\x1b[I");
            }
        }
    }

    // 3. Debounced PTY resizes. Sync the resized panes in the same frame so the grid never
    // shows a mismatched row count for one frame.
    let (applied, next_due) = s.apply_due_resizes(t);
    if applied {
        term_changed |= s.sync_visible();
    }
    changed |= applied | term_changed;
    if let Some(due) = next_due {
        tx.wake_after(Duration::from_secs_f64((due - t).clamp(0.001, 0.05)));
    }

    // 3b. An open find bar follows terminal output and resizes: rescan so highlights stay put
    // relative to the text while lines scroll or new matches arrive.
    if s.find.is_some() && term_changed && s.recompute_find() {
        changed = true;
    }

    s.wake_for_closed(t, tx);
    s.poll_keep(term_changed, tx);

    // 4. Toast expiry.
    if let Some(toast) = &s.toast {
        if t >= toast.until {
            s.toast = None;
            changed = true;
        } else {
            tx.wake_after(Duration::from_secs_f64((toast.until - t).clamp(0.001, 0.5)));
        }
    }

    if changed {
        tx.instant();
    }
    changed
}

/// Ctrl-modified character of a key event, normalized to lowercase (or punctuation).
fn ctrl_char(ev: &KeyEvent) -> Option<char> {
    let chord = Chord::of(ev).filter(|c| c.ctrl && !c.alt)?;
    match chord.key {
        Stroke::Char(c) => Some(c),
        _ => None,
    }
}

fn chord_char(ev: &KeyEvent) -> Option<char> {
    match Stroke::of(ev)? {
        Stroke::Char(c) => Some(c),
        _ => None,
    }
}

pub fn on_key_capture(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !s.quake_in_front() {
        s.window_focused = true;
    }
    let m = ev.mods;
    let mac = cfg!(target_os = "macos");
    let ctrl = m.ctrl || (!mac && m.cmd);
    let shift = m.shift;
    let alt = m.alt;

    // While an IME composition is open the input method owns the keyboard.
    if !s.ime_preedit.is_empty() {
        return false;
    }

    #[cfg(target_os = "macos")]
    if m.cmd && !m.ctrl && !shift && !alt && s.confirm.is_none() {
        // Closing the only window detaches from the host. Keep native editing
        // shortcuts in text fields and editors.
        let terminal = !s.overlaid() && s.writing().is_none();
        match chord_char(ev) {
            Some('q' | 'w') => return s.run_action(Action::Quit, tx),
            Some(',') if s.settings.is_some() => {
                s.close_settings(tx);
                return true;
            }
            Some(',') => return s.run_action(Action::Settings, tx),
            Some('c') if terminal => return s.run_action(Action::Copy, tx),
            Some('v') if terminal => return s.run_action(Action::Paste, tx),
            _ => {}
        }
    }

    // The keys window: everything else is for its search.
    if s.help.is_some() {
        let closes = ev.key == Key::Escape || ev.key == Key::Function(1);
        if closes {
            s.help = None;
            s.commit_layout(tx);
        }
        return closes;
    }

    // ── Question card ───────────────────────────────────────────────────────
    if let Some(question) = &s.confirm {
        let other = question.other().map(|(_, key)| key);
        if ev.key == Key::Escape {
            s.confirm_no(tx);
        } else if !s.may_answer(tx) {
            return true;
        } else if ev.key == Key::Enter && !ctrl && !alt {
            s.confirm_yes(tx);
        } else if !ctrl && !alt && other.is_some() && chord_char(ev) == other {
            s.confirm_other(tx);
        }
        return true;
    }

    // The menu moves through its items and closes by itself.
    if s.menu.is_some() || s.file_menu.is_some() {
        return false;
    }

    // ── Command palette ─────────────────────────────────────────────────────
    // Navigation is captured; plain typing falls through to the focused text field.
    if s.palette {
        if ev.key == Key::Escape || s.keymap.direct(ev) == Some(Action::Palette) {
            s.palette = false;
            s.commit_layout(tx);
            return true;
        }
        if ev.key == Key::Up && !ctrl && !alt {
            s.palette_move(-1);
            tx.instant();
            return true;
        }
        if ev.key == Key::Down && !ctrl && !alt {
            s.palette_move(1);
            tx.instant();
            return true;
        }
        if ev.key == Key::Enter && !ctrl && !alt {
            s.palette_run(tx);
            return true;
        }
        // Typing and editing reach the text field; app chords are swallowed while the card is up.
        return (ctrl || alt) && !is_editing_chord(ev);
    }

    // ── Lists ───────────────────────────────────────────────────────────────
    if s.picker.is_some() {
        match ev.key {
            Key::Escape => s.close_picker(tx),
            Key::Up if !ctrl && !alt => {
                s.picker_move(-1);
                tx.instant();
            }
            Key::Down if !ctrl && !alt => {
                s.picker_move(1);
                tx.instant();
            }
            Key::Enter if !alt => s.picker_take(ctrl, tx),
            Key::Delete if !ctrl && !alt && !shift => s.picker_delete(tx),
            _ => return (ctrl || alt) && !is_editing_chord(ev),
        }
        return true;
    }

    // ── Workspace rename ────────────────────────────────────────────────────
    if s.renaming.is_some() {
        if ev.key == Key::Escape {
            s.renaming = None;
            s.commit_layout(tx);
            return true;
        }
        if ev.key == Key::Enter && !ctrl && !alt {
            s.commit_rename(tx);
            s.commit_layout(tx);
            return true;
        }
        return (ctrl || alt) && !is_editing_chord(ev);
    }

    if s.preset_form.is_some() {
        return s.preset_key(ev, tx);
    }

    if s.overview_key(ev, tx) {
        return true;
    }

    // ── Keys and settings ───────────────────────────────────────────────────
    if s.keys.is_some() {
        return s.keys_key(ev, tx);
    }
    if s.settings.is_some() {
        if ev.key == Key::Escape || s.keymap.direct(ev) == Some(Action::Settings) {
            s.close_settings(tx);
            return true;
        }
        return (ctrl || alt) && !is_editing_chord(ev);
    }

    // ── Find bar ─────────────────────────────────────────────────────────────
    // Navigation is captured; plain typing falls through to the focused text field.
    if s.find.is_some() {
        if ev.key == Key::Escape {
            s.close_find();
            s.commit_layout(tx);
            return true;
        }
        if s.keymap.direct(ev) == Some(Action::Find) {
            s.close_find();
            s.commit_layout(tx);
            return true;
        }
        if ev.key == Key::Function(1) && !ctrl && !alt {
            s.toggle_help(tx);
            s.commit_layout(tx);
            return true;
        }
        if ev.key == Key::Enter && !ctrl && !alt {
            s.find_jump(!shift, tx);
            return true;
        }
        if ev.key == Key::Function(3) && !ctrl && !alt {
            s.find_jump(!shift, tx);
            return true;
        }
        return false;
    }

    // ── Keys without the leader ─────────────────────────────────────────────
    // Keys taken away in `[keys]` go on to the terminal. In a text, these select words.
    let words = ctrl && shift && !alt && matches!(ev.key, Key::Left | Key::Right);
    if !s.leader
        && !(words && s.writing().is_some())
        && let Some(action) = s.keymap.direct(ev)
    {
        // Where there are no prompts, or a program has the screen, these keys go on to the pane.
        let jump = matches!(action, Action::PrevPrompt | Action::NextPrompt);
        if !jump {
            s.run_action(action, tx);
            return true;
        }
        if s.jump_prompt(action == Action::PrevPrompt) {
            s.move_mode = false;
            tx.instant();
            return true;
        }
    }

    // ── Move-pane sub-mode (Ctrl+B m, then 1–9) ─────────────────────────────
    // The next digit moves the active pane into workspace N (the next number creates a new
    // workspace); Escape or any other key cancels.
    if s.move_mode {
        s.move_mode = false;
        if ev.key == Key::Escape || (ctrl && !alt && ctrl_char(ev) == Some('m')) {
            tx.instant();
            return true;
        }
        if !ctrl
            && !alt
            && let Some(d) = chord_char(ev)
            && let Some(n) = d.to_digit(10)
            && (1..=9).contains(&n)
        {
            s.move_active_to_workspace(n as usize - 1);
        }
        s.commit_layout(tx);
        return true;
    }

    // ── Leader ──────────────────────────────────────────────────────────────
    if s.leader {
        let leader = s.keymap.leader;
        if Some(leader) == Chord::of(ev) && s.keymap.at(leader.after_leader()).is_none() {
            // Pressed twice, it goes to what is in the pane: a program there may need these keys,
            // and Ctrl+B makes text bold.
            s.leader = false;
            tx.instant();
            if s.writing().is_some() && ctrl_char(ev) == Some('b') {
                return s.block_key(ev, tx);
            }
            if let Some(pane) = s.active_pane_mut().filter(|p| p.block.is_none()) {
                let meta = &pane.view.meta;
                if let Some(bytes) = encode_key(ev, meta.app_cursor, meta.kitty_flags) {
                    pane.write(&bytes);
                }
            }
            return true;
        }
        let run = ev.key != Key::Escape;
        s.leader = false;
        match s.keymap.after_leader(ev).filter(|_| run) {
            Some(action) => {
                s.run_action(action, tx);
            }
            None => tx.instant(),
        }
        return true;
    }

    // The configured leader chord (default Ctrl+B) activates leader mode.
    if Chord::of(ev) == Some(s.keymap.leader) {
        s.leader = true;
        tx.instant();
        return true;
    }

    // Escape retracts the open quake console (leader mode cancels first, above).
    if s.quake_open && ev.key == Key::Escape && !ctrl && !alt && !shift {
        s.close_quake(tx);
        return true;
    }

    // A block takes its own keys. Copying a selection works everywhere.
    let copies = ctrl && !shift && !alt && ctrl_char(ev) == Some('c');
    let page = |p: &Pane| p.block.as_ref().is_some_and(|h| h.block.page().is_some());
    if copies && s.active_pane().is_some_and(page) {
        s.copy_selection(tx);
        return true;
    }
    if !(copies && s.active_pane().is_some_and(|p| p.view.has_selection())) && s.block_key(ev, tx) {
        return true;
    }
    // The rest is for the field that is written in.
    if s.writing().is_some() {
        return false;
    }

    // ── Terminal keys ───────────────────────────────────────────────────────
    // Plain Ctrl+C copies an active selection (Windows Terminal behaviour); with no selection
    // it falls through to the shell as 0x03 (SIGINT).
    if !mac
        && ctrl
        && !shift
        && !alt
        && ctrl_char(ev) == Some('c')
        && s.active_pane().is_some_and(|p| p.view.has_selection())
    {
        s.copy_selection(tx);
        return true;
    }

    let style = s.term_style;
    let Some(pane) = s.active_pane_mut() else {
        return false;
    };
    pane.view.clear_bell();
    if pane.view.clear_selection() {
        pane.view.mark_dirty();
        pane.shared.mark_dirty();
        pane.sync(style);
    }

    // Shift+PageUp/PageDown/Home/End scroll scrollback (when not a multiplexer chord).
    if shift && !ctrl && !alt {
        let page = (pane.view.rows().saturating_sub(2)).max(1) as isize;
        let delta = match ev.key {
            // Up is into the past, which counts up.
            Key::PageUp => Some(page),
            Key::PageDown => Some(-page),
            Key::Home => Some(pane.view.meta.scrollback_len as isize),
            Key::End => Some(-(pane.view.meta.scrollback_len as isize)),
            _ => None,
        };
        if let Some(d) = delta {
            pane.scroll(d);
            tx.instant();
            return true;
        }
    }

    let app_cursor = pane.view.meta.app_cursor;
    match encode_key(ev, app_cursor, pane.view.meta.kitty_flags) {
        Some(bytes) => {
            pane.write(&bytes);
            let looks = matches!(
                ev.key,
                Key::Up | Key::Down | Key::Left | Key::Right | Key::PageUp | Key::PageDown
            );
            let id = pane.id;
            if ev.key == Key::Escape || ctrl && ctrl_char(ev) == Some('c') {
                s.agent_stopped(id);
            } else if !looks {
                s.agent_answered(id);
            }
        }
        None => {
            // Keys with no terminal representation are still consumed so focus navigation or
            // other app behaviour never leaks into the terminal session.
        }
    }
    true
}

/// Native window events: track OS window focus so panes that enabled DECSET 1004 focus
/// reporting receive `CSI O` when the window is deactivated and `CSI I` when it returns.
/// Always returns `false`: Rune keeps routing the event to its own widgets.
pub fn on_window_event(s: &mut State, ev: &rune::WindowEvent, tx: &mut Tx) -> bool {
    if let rune::WindowEvent::Occluded(hidden) = ev {
        s.window_hidden = *hidden;
        tx.instant();
    }
    if let rune::WindowEvent::Focused(focused) = ev
        && s.window_focused != *focused
    {
        s.window_focused = *focused;
        if *focused && s.quake_window.is_some() {
            s.quake_open = false;
        }
        if *focused {
            // Another program may have been at work.
            s.branch_changed(None);
        }
        tx.instant();
    }
    false
}

/// The window's close button: stay open while there is a question to answer.
pub fn on_close_request(s: &mut State, tx: &mut Tx) -> rune::CloseResponse {
    match s.running_in(Closing::App) {
        Some(running) => {
            s.ask(
                Confirm::Close {
                    what: Closing::App,
                    running,
                },
                tx,
            );
            rune::CloseResponse::Defer
        }
        None => rune::CloseResponse::Close,
    }
}

/// App quit hook (close button, Ctrl+Shift+Q, OS shutdown): persist the workspace/tile/cwd
/// session synchronously before the process ends.
pub fn on_quit(s: &mut State, _tx: &mut Tx) {
    for pane in s.all_panes() {
        if let Some(held) = &mut pane.block {
            held.block.close();
        }
    }
    if let Some(store) = &mut s.store {
        store.finish();
    }
    s.keep_or_stop();
    s.take_back_notifications();
    #[cfg(target_os = "macos")]
    if let Some(control) = &s.control {
        control.address.unlink_listener();
    }
}

/// What draws the window. The processor is as fast for a terminal, and saves the memory a graphics
/// driver takes for itself: over half of all Halo used. `RUNE_CPU_FIRST` wins.
pub fn drawn_by() -> rune::CpuFirst {
    match config::startup().0.renderer.as_str() {
        "graphics" => rune::CpuFirst::Auto,
        _ => rune::CpuFirst::Only,
    }
}

/// System-wide accelerator for the quake toggle: config `quake_hotkey` (default
/// `ctrl+alt+backquote`, Rune accelerator syntax). Headless runs use the default without
/// reading the config file.
pub fn quake_hotkey() -> String {
    if rune::is_headless() {
        return config::DEFAULT_QUAKE_HOTKEY.to_string();
    }
    let (cfg, _) = config::startup();
    let key = cfg.quake_hotkey.trim();
    if key.is_empty() {
        config::DEFAULT_QUAKE_HOTKEY.to_string()
    } else {
        key.to_string()
    }
}

thread_local! {
    /// Asks what went wrong with the keys that work everywhere.
    static SHORTCUTS: RefCell<Option<ShortcutErrors>> =
        const { RefCell::new(None) };
}

type ShortcutErrors = Box<dyn Fn() -> Vec<rune::ShortcutError>>;

/// Have [`poll`] tell when the console's hotkey can't be had.
pub fn watch_shortcuts(errors: impl Fn() -> Vec<rune::ShortcutError> + 'static) {
    SHORTCUTS.with(|s| *s.borrow_mut() = Some(Box::new(errors)));
}

impl State {
    fn poll_shortcuts(&mut self) {
        let errors = SHORTCUTS.with(|s| s.borrow().as_ref().map(|f| f()));
        if errors.is_some_and(|e| !e.is_empty()) {
            let keys = &self.config.quake_hotkey;
            self.set_toast(format!(
                "{keys} doesn't open the console: another program may have it"
            ));
            // It comes while the window opens, before anybody looks at the status bar.
            if let Some(toast) = &mut self.toast {
                toast.until += 8.0;
            }
        }
    }
}

/// Global-shortcut handler: toggles the quake console and brings the window forward.
pub fn on_quake_shortcut(s: &mut State, tx: &mut Tx) {
    s.toggle_quake(tx);
}

/// IME events for the terminal's app-drawn caret (`El::ime_cursor` + `App::on_ime`).
/// Preedit text is shown at the cursor as a composition chip; commits are written to the PTY
/// as UTF-8. Text fields (the find bar) handle their own composition, so the hook declines
/// while one has the keys.
pub fn on_ime(s: &mut State, ev: &rune::Ime, tx: &mut Tx) -> bool {
    use rune::Ime;
    if s.overlaid() || s.writing().is_some() {
        return false;
    }
    match ev {
        Ime::Enabled => {
            s.ime_preedit.clear();
            true
        }
        Ime::Disabled => {
            if !s.ime_preedit.is_empty() {
                s.ime_preedit.clear();
                tx.instant();
            }
            true
        }
        Ime::Preedit(text, _range, _clauses) => {
            if s.ime_preedit != *text {
                s.ime_preedit = text.clone();
                tx.instant();
            }
            true
        }
        Ime::Commit(text) => {
            let had_preedit = !s.ime_preedit.is_empty();
            s.ime_preedit.clear();
            let wrote = if text.is_empty() {
                false
            } else if s.block_text(text, tx) {
                true
            } else if let Some(pane) = s.active_pane_mut() {
                pane.write(text.as_bytes());
                true
            } else {
                false
            };
            if had_preedit || wrote {
                tx.instant();
            }
            true
        }
        // Reconversion of already-committed text isn't supported by the terminal surface.
        Ime::Select(_) => false,
    }
}

// ── Deterministic scenes ────────────────────────────────────────────────────

pub type SceneFn = fn(&mut State);

/// Vector cell art sample for the `art` scene: light/double box drawing, blocks, shades,
/// braille, rounded corners, diagonals and powerline separators.
const ART_DEMO: &str = concat!(
    "\r\n",
    "\x1b[32m",
    "┌──────────┬──────────┐\r\n",
    "│ box art  │ ░▒▓█     │\r\n",
    "├──────────┼──────────┤\r\n",
    "│ ╔══╦══╗  │ ▁▂▃▄▅▆▇█ │\r\n",
    "│ ╚══╩══╝  │ ⠋⠙⠹⠸⠼⠴⠦⠧ │\r\n",
    "│ ╭──╮╱╲╳  │ ▘▝▖▗▚▞▙▟ │\r\n",
    "└──────────┴──────────┘",
    "\x1b[0m\r\n",
    "\x1b[42m\x1b[30m core \x1b[32m\x1b[40m\u{E0B0}",
    "\x1b[43m\x1b[30m art \x1b[33m\x1b[40m\u{E0B0}",
    "\x1b[0m"
);

/// Kitty keyboard protocol sample for the `kitty` scene: how keys encode under flags
/// 1 | 8 | 16 (disambiguate, report all keys, report associated text).
const KITTY_DEMO: &str = concat!(
    "\r\n",
    "\x1b[32m\x1b[1m  kitty keyboard\x1b[0m  \x1b[36mflags 25  \x1b[90m(disambiguate + all keys + text)\x1b[0m\r\n",
    "\r\n",
    "\x1b[90m  key            wire\r\n",
    "  \x1b[0mctrl+c         \x1b[39mCSI 99;5u\r\n",
    "\x1b[90m  esc            \x1b[0m\x1b[39mCSI 27u\r\n",
    "\x1b[90m  a              \x1b[0m\x1b[39mCSI 97;;97u\r\n",
    "\x1b[90m  shift+a        \x1b[0m\x1b[39mCSI 97;2;65u\r\n",
    "\x1b[90m  ctrl+up        \x1b[0m\x1b[39mCSI 1;5A\r\n",
    "\x1b[90m  enter          \x1b[0m\x1b[39mCSI 13u\r\n",
    "\x1b[90m  F3             \x1b[0m\x1b[39mCSI 13~\r\n",
    "\x1b[90m  query          \x1b[0m\x1b[33mCSI ? u  \x1b[90m→  CSI ? 25u\x1b[0m"
);

/// ANSI 16-color swatch for the `ansi` scene: normal (30–37) and bright (90–97) block runs.
const ANSI_DEMO: &str = concat!(
    "\r\n\x1b[36m  ANSI 0–15\x1b[0m\r\n",
    "\x1b[30m██\x1b[31m██\x1b[32m██\x1b[33m██\x1b[34m██\x1b[35m██\x1b[36m██\x1b[37m██\x1b[0m\r\n",
    "\x1b[90m██\x1b[91m██\x1b[92m██\x1b[93m██\x1b[94m██\x1b[95m██\x1b[96m██\x1b[97m██\x1b[0m"
);

/// Halo's own folder, for scenes that show files.
fn project_folder() -> std::path::PathBuf {
    let named = std::env::var_os("HALO_SCENE_FOLDER").map(Into::into);
    named.unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
}

pub const SCENES: &[(&str, SceneFn)] = &[
    ("default", |s| {
        if !s.live_mode && s.workspaces.is_empty() {
            *s = State::demo_showcase();
        }
    }),
    ("showcase", |s| *s = State::demo_showcase()),
    ("settings", |s| {
        *s = State::demo_quad();
        s.change("meters", &Value::Bool(true));
        s.change("leader", &Value::Str("ctrl+a".into()));
        s.open_settings(&mut Tx::default());
        s.change("leader", &Value::Str("a".into()));
    }),
    ("keys", |s| {
        *s = State::demo_quad();
        s.config.keys.insert("ctrl+shift+d".into(), "zoom".into());
        s.config.keys.insert("leader z".into(), "none".into());
        s.keymap = Rc::new(Keymap::new(&s.config));
        s.open_keys(&mut Tx::default());
    }),
    ("keys-record", |s| {
        *s = State::demo_quad();
        s.open_keys(&mut Tx::default());
        if let Some(keys) = &mut s.keys {
            let taken = Chord::parse("leader x")
                .ok()
                .map(|c| (c, Action::ClosePane));
            keys.record = Some(Record {
                action: Action::Zoom,
                leader: true,
                taken,
                trouble: None,
            });
        }
    }),
    ("quad", |s| *s = State::demo_quad()),
    ("zoomed", |s| {
        *s = State::demo_showcase();
        s.toggle_zoom();
    }),
    ("help", |s| {
        *s = State::demo_showcase();
        s.toggle_help(&mut Tx::default());
    }),
    ("leader", |s| {
        *s = State::demo_showcase();
        s.leader = true;
    }),
    ("files", |s| {
        *s = State::demo_showcase();
        let tx = &mut Tx::default();
        s.view_file(&project_folder().join("src/cli.rs"), 74, false, tx);
        s.toggle_files(tx);
        s.follow_folder(&project_folder(), tx);
    }),
    ("git", |s| {
        *s = State::demo_showcase();
        let tx = &mut Tx::default();
        for pane in s.all_panes() {
            pane.cwd = project_folder().to_string_lossy().into_owned();
        }
        s.demo_branch();
        s.toggle_block("git", tx);
        s.poll_blocks(tx);
        s.poll_blocks(tx);
        for key in ["j", "j", " "] {
            s.block_key(
                &KeyEvent {
                    key: Key::Text(key.into()),
                    mods: rune::Mods::default(),
                },
                tx,
            );
        }
        s.poll_blocks(tx);
    }),
    ("panes", |s| {
        *s = State::demo_quad();
        let tx = &mut Tx::default();
        let ids: Vec<PaneId> = s.ws().map(|w| w.tree.pane_ids()).unwrap_or_default();
        let folder = project_folder();
        let saved = |name: &str| folder.join(name).to_string_lossy().into_owned();
        let kinds = [
            ("board", saved("TODO.md")),
            ("tasks", String::new()),
            ("note", saved("note.md")),
        ];
        for (id, (kind, saved)) in ids.into_iter().zip(kinds) {
            if let Some(pane) = s.pane_mut(id) {
                pane.block = crate::block::open(kind, &saved, None).map(crate::block::Held::new);
                (pane.shell, pane.name) = (kind.into(), None);
            }
        }
        s.poll_blocks(tx);
    }),
    ("note", |s| {
        *s = State::demo_showcase();
        let tx = &mut Tx::default();
        s.view_file(&project_folder().join("assets/demo/plan.md"), 0, true, tx);
        s.poll_blocks(tx);
    }),
    // Any file, named by `HALO_PAGE`, in a pane as wide as the window.
    ("page", |s| {
        *s = State::demo_showcase();
        let tx = &mut Tx::default();
        let file = std::env::var_os("HALO_PAGE").unwrap_or_default();
        s.view_file(std::path::Path::new(&file), 0, true, tx);
        s.toggle_zoom();
        s.poll_blocks(tx);
    }),
    ("browse", |s| {
        *s = State::demo_showcase();
        s.demo_browse(&project_folder(), &mut Tx::default());
    }),
    ("browse-wide", |s| {
        *s = State::demo_showcase();
        s.demo_browse(&project_folder(), &mut Tx::default());
        s.toggle_zoom();
    }),
    ("browse-menu", |s| {
        *s = State::demo_showcase();
        s.demo_browse(&project_folder(), &mut Tx::default());
        s.file_menu = s.active_pane().map(|p| browse::FileMenu {
            at: rune::PointerPress { x: 400.0, y: 200.0 },
            pane: p.id,
            item: true,
        });
        let id = s.active_pane().map_or(QUAKE_ID, |p| p.id);
        s.with_browser(id, &mut Tx::default(), |b, _| b.pick(3, false, false));
    }),
    ("preset", |s| {
        *s = State::demo_quad();
        s.demo_preset(&mut Tx::default());
    }),
    ("presets", |s| {
        *s = State::demo_quad();
        s.demo_presets(&mut Tx::default());
    }),
    ("output", |s| {
        *s = State::demo_quad();
        let tx = &mut Tx::default();
        if let Some(pane) = s.active_pane() {
            let text = concat!(
                "\x1b[2J\x1b[3J\x1b[H\x1b]133;A\x07$ \x1b]133;B\x07cargo test\r\n\x1b]133;C;cargo test\x07",
                "test commands::ends ... ok\r\ntest note::names ... FAILED\r\n\r\nfailures:\r\n\r\n",
                "---- note::names stdout ----\r\n\r\nthread 'note::names' panicked at src/block/note.rs:227:9:\r\n",
                "assertion `left == right` failed\r\n  left: \"note-a.md\"\r\n right: \"a.md\"\r\n\r\n",
                "failures:\r\n    note::names\r\n\r\ntest result: FAILED. 283 passed; 1 failed\r\n",
                "\x1b]133;D;1\x07\x1b]133;A\x07$ \x1b]133;B\x07",
            );
            pane.shared.feed(text.as_bytes());
        }
        s.run_action(Action::OutputTable, tx);
        let space = KeyEvent {
            key: Key::Text(" ".into()),
            mods: rune::Mods::default(),
        };
        s.block_key(&space, tx);
    }),
    ("agents", |s| {
        *s = State::demo_showcase();
        let tx = &mut Tx::default();
        let ids: Vec<PaneId> = s.workspaces[0].panes.keys().copied().collect();
        for (id, name) in ids.iter().zip(["claude", "codex", "claude"]) {
            if let Some(pane) = s.pane(*id) {
                let text = format!(
                    "\x1b[2J\x1b[3J\x1b[H\x1b]133;A\x07$ \x1b]133;B\x07{name}\r\n\x1b]133;C;{name}\x07"
                );
                pane.shared.feed(text.as_bytes());
            }
        }
        s.new_workspace();
        s.poll_alerts(tx);
        for (id, doing) in ids
            .iter()
            .zip([Doing::Working, Doing::Waiting, Doing::Done])
        {
            s.agent_says(*id, Some(doing), "");
        }
        s.toast = None;
        s.select_workspace(0);
    }),
    ("agent-start", |s| {
        *s = State::demo_showcase();
        s.open_picker(PickerKind::Agents, &mut Tx::default());
    }),
    ("agent-worktree", |s| {
        *s = State::demo_showcase();
        if let Some(pane) = s.active_pane_mut() {
            pane.cwd = project_folder().to_string_lossy().into_owned();
        }
        let tx = &mut Tx::default();
        s.start_agent("claude", true, tx);
        s.poll_agents(tx);
    }),
    ("markdown", |s| {
        *s = State::demo_showcase();
        let tx = &mut Tx::default();
        s.view_file(&project_folder().join("README.md"), 0, true, tx);
        s.toggle_zoom();
        s.poll_blocks(tx);
    }),
    ("open-file", |s| {
        *s = State::demo_showcase();
        let tx = &mut Tx::default();
        s.list_files_of(&project_folder(), tx);
        s.picker_changed();
    }),
    ("selection", |s| {
        *s = State::demo_showcase();
        s.demo_selection();
    }),
    ("paste", |s| {
        *s = State::demo_showcase();
        let pane = s.active_pane().map_or(QUAKE_ID, |p| p.id);
        let text = "cd ~/projects/halo\ngit pull\ncargo test --release\nrm -rf target\n";
        s.confirm = Some(Confirm::Paste {
            pane,
            text: text.into(),
            risk: crate::terminal::paste::Risk::Lines(4),
        });
    }),
    ("find", |s| {
        *s = State::demo_showcase();
        s.find_query = TextEdit::new("halo");
        s.find = s.active_pane().map(|p| p.id);
        s.recompute_find();
    }),
    ("mouse", |s| {
        // Pane 01's "application" requests button-motion mouse reporting with SGR encoding.
        *s = State::demo_showcase();
        if let Some(pane) = s.active_pane() {
            pane.shared.feed(b"\x1b[?1002h\x1b[?1006h");
        }
    }),
    ("bell", |s| {
        // Ring the bell in the third pane (git): its header shows the unseen BELL chip.
        *s = State::demo_showcase();
        if let Some(w) = s.ws()
            && let Some(&id) = w.tree.pane_ids().get(2)
            && let Some(pane) = w.panes.get(&id)
        {
            pane.shared.feed(b"\x07");
        }
    }),
    ("link", |s| {
        // Hover the docs URL in pane 01 so the link wash + underline are visible.
        *s = State::demo_showcase();
        let style = s.term_style;
        let hover = if let Some(pane) = s.active_pane_mut() {
            pane.view.sync_if_dirty(&pane.shared, style);
            let id = pane.id;
            pane.view
                .links
                .iter()
                .find(|l| l.url.contains("github.com"))
                .map(|l| (id, l.row, l.col))
        } else {
            None
        };
        s.hover_link = hover;
    }),
    ("ime", |s| {
        // Show an active IME composition chip at the active pane's cursor.
        *s = State::demo_showcase();
        s.ime_preedit = "にほんご".to_string();
    }),
    ("shell", |s| {
        // Shell integration: OSC 7 cwd, OSC 133 prompt marks + running command, OSC 8 link.
        *s = State::demo_showcase();
        if let Some(pane) = s.active_pane() {
            pane.shared.feed(
                b"\x1b]7;file:///home/dev/halo\x07\x1b]133;A\x07\x1b[32m\x1b[1mdev@halo\x1b[0m \x1b]133;B\x07cargo build --release\r\n",
            );
            pane.shared.feed(
                b"\x1b]133;C;cargo build --release\x07   Compiling halo v0.1.0\r\n    Finished `release` \xE2\x80\x94 see \x1b]8;;https://anomalyco.github.io/rune\x07rune docs\x1b]8;;\x07\r\n",
            );
        }
        // Hover the explicit OSC 8 link so the wash + underline are visible.
        let style = s.term_style;
        let hover = if let Some(pane) = s.active_pane_mut() {
            pane.view.sync_if_dirty(&pane.shared, style);
            let id = pane.id;
            pane.view
                .links
                .iter()
                .find(|l| l.url == "https://anomalyco.github.io/rune")
                .map(|l| (id, l.row, l.col))
        } else {
            None
        };
        s.hover_link = hover;
    }),
    ("art", |s| {
        // Vector cell art: box drawing, blocks, braille, rounded corners, diagonals, powerline.
        *s = State::demo_showcase();
        if let Some(pane) = s.active_pane() {
            pane.shared.feed(ART_DEMO.as_bytes());
        }
    }),
    ("kitty", |s| {
        // Pane 01's "application" enables the kitty keyboard protocol: disambiguate, report
        // all keys as escape codes and report associated text (flags 1 | 8 | 16 = 25). Its
        // header shows the KITTY chip; the text shows how keys are encoded under those flags.
        *s = State::demo_showcase();
        if let Some(pane) = s.active_pane() {
            pane.shared.feed(b"\x1b[>25u");
            pane.shared.feed(KITTY_DEMO.as_bytes());
        }
    }),
    ("pane-places", |s| {
        // A parked pane, a floating one and a pane being dragged onto another.
        *s = State::demo_quad();
        s.park_active();
        s.parked[0].name = Some("server".into());
        s.stage_rect = [0.0, theme::TITLEBAR_H, 1200.0, 696.0];
        s.toggle_float();
        let tiles = s.ws().map(|w| w.tree.tiles().panes).unwrap_or_default();
        if let [(over, [x, y, w, h]), (dragged, _), ..] = tiles[..] {
            let rect = [x, y + h / 2.0, w, h / 2.0];
            let target = Some(Target::Pane {
                pane: over,
                side: Some(Side::Down),
                rect,
            });
            s.pane_drag = Some(PaneDrag {
                pane: dragged,
                target,
            });
        }
    }),
    ("empty", |s| {
        // No shell could be started.
        s.workspaces.clear();
    }),
    ("closed", |s| {
        // A message with keys.
        *s = State::demo_quad();
        if let Some(id) = s.active_pane().map(|p| p.id) {
            s.close_pane(id);
        }
    }),
    ("pane-list", |s| {
        *s = State::demo_quad();
        s.park_active();
        s.parked[0].name = Some("server".into());
        s.open_picker(PickerKind::Panes, &mut Tx::default());
    }),
    ("commands", |s| {
        // What a shell with integration looks like: marks, a failed command, folded output.
        *s = State::demo_quad();
        if let Some(pane) = s.active_pane_mut() {
            pane.shell = "pwsh".into();
            pane.shared.resize(70, 16);
            pane.shared.set_fold_output(20);
            pane.shared.feed(b"\x1b[H\x1b[2J\x1b[3J");
            let ran = |command: &str, output: &str, status: i32| {
                format!(
                    "\x1b]133;A\x07\x1b[34m~/halo\x1b[0m > \x1b]133;B\x07{command}\r\n\
                     \x1b]133;C;{command}\x07{output}\x1b]133;D;{status}\x07"
                )
            };
            let lines: String = (1..=400)
                .map(|n| format!("   Compiling crate-{n}\r\n"))
                .collect();
            let test = "error[E0425]: cannot find value `rows`\r\nerror: could not compile\r\n";
            let feed = ran("cargo test", test, 101)
                + &ran("git switch main", "Switched to branch 'main'\r\n", 0)
                + &ran("cargo build", &lines, 0)
                + &ran("cargo tset", "error: no such command: `tset`\r\n", 101)
                + "\x1b]133;A\x07\x1b[34m~/halo\x1b[0m > \x1b]133;B\x07";
            pane.shared.feed(feed.as_bytes());
            pane.shared.scroll_by(1000);
        }
    }),
    ("needs-you", |s| {
        // Things that happened out of sight, and a program that says how far it is.
        *s = State::demo_quad();
        let ids: Vec<PaneId> = s.every_pane().map(|p| p.id).collect();
        s.new_workspace();
        s.config.notify_after = 0;
        let run = "\x1b]133;A\x07\x1b]133;C;cargo build --release\x07\x1b]133;D;101\x07";
        for (id, bytes) in ids.iter().zip([
            run,
            "\x1b]777;notify;Deploy;waiting for a review\x07",
            "\x07",
        ]) {
            if let Some(pane) = s.pane(*id) {
                pane.shared.feed(bytes.as_bytes());
            }
        }
        if let Some(pane) = s.active_pane() {
            pane.shared.feed(b"\x1b]9;4;1;62\x07");
        }
        let mut tx = Tx::default();
        s.poll_alerts(&mut tx);
        s.toast = None;
        s.open_picker(PickerKind::Needs, &mut tx);
    }),
    ("menu", |s| {
        *s = State::demo_quad();
        {
            let at = rune::PointerPress { x: 180.0, y: 120.0 };
            s.menu = Some(PaneMenu {
                at,
                command: Some(0),
                folded: false,
                selection: true,
            });
        }
    }),
    ("close", |s| {
        *s = State::demo_quad();
        let running = "npm run dev\ncargo test --release".into();
        s.confirm = Some(Confirm::Close {
            what: Closing::App,
            running,
        });
    }),
    ("old-host", |s| {
        *s = State::demo_quad();
        let text = "npm run dev\na shell in C:\\work".into();
        s.confirm = Some(Confirm::OldHost { text });
    }),
    ("palette", |s| {
        // Command palette open with a fuzzy query typed.
        *s = State::demo_showcase();
        s.palette = true;
        s.palette_query = TextEdit::new("split");
        s.palette_matches = palette::filter_with("split", &[]);
        s.palette_selected = 0;
    }),
    ("layout-preset", |s| {
        // Main-vertical layout preset applied to the showcase (active pane left at 60 %).
        *s = State::demo_showcase();
        s.apply_preset(Preset::MainVertical);
    }),
    ("ansi", |s| {
        // The 16 ANSI colors, normal and bright, in pane 01.
        *s = State::demo_showcase();
        if let Some(pane) = s.active_pane() {
            pane.shared.feed(ANSI_DEMO.as_bytes());
        }
    }),
    ("slim", |s| {
        // Slim density: tighter pane headers, status rail and paddings.
        *s = State::demo_showcase();
        s.chrome = theme::Chrome::SLIM;
    }),
    ("minimal", |s| {
        // Slim density with the workspace tabs and status rail hidden.
        *s = State::demo_showcase();
        s.chrome = theme::Chrome {
            command_bar: false,
            status_rail: false,
            ..theme::Chrome::SLIM
        };
    }),
    ("quake", |s| {
        // Quake drop-down console fully open over the showcase (mock shell output).
        *s = State::demo_showcase();
        s.ensure_quake();
        s.quake_open = true;
    }),
    ("workspaces", |s| *s = State::demo_workspaces()),
    ("tabs-names", |s| demo_tabs(s, "names")),
    ("tabs-details", |s| demo_tabs(s, "details")),
    ("tabs-panes", |s| demo_tabs(s, "panes")),
    ("overview", |s| {
        demo_tabs(s, "details");
        s.toggle_overview(&mut Tx::default());
        s.overview = Some(1);
    }),
    ("themes", |s| {
        s.settings_section = 0;
        s.open_settings(&mut Tx::default());
    }),
    ("prompts", |s| {
        s.config.prompt = "arrows".into();
        s.settings_section = 1;
        s.open_settings(&mut Tx::default());
    }),
    ("settings-tabs", |s| {
        demo_tabs(s, "details");
        s.settings_section = 4;
        s.open_settings(&mut Tx::default());
    }),
];

/// Vertical tabs of four workspaces in which something goes on.
fn demo_tabs(s: &mut State, show: &str) {
    let tx = &mut Tx::default();
    *s = State::demo_workspaces();
    s.new_workspace();
    let ids: Vec<PaneId> = s
        .workspaces
        .iter()
        .flat_map(|w| w.tree.pane_ids())
        .collect();
    let runs = [
        (3, "cargo watch -x test"),
        (4, "claude"),
        (5, "npm run dev"),
    ];
    for (i, command) in runs {
        if let Some(pane) = ids.get(i).and_then(|id| s.pane(*id)) {
            pane.shared
                .feed(format!("\x1b]133;A\x07$ \x1b]133;B\x07\x1b]133;C;{command}\x07").as_bytes());
        }
    }
    s.demo_branch();
    s.poll_alerts(tx);
    s.poll_places();
    s.agent_says(ids[4], Some(Doing::Waiting), "");
    s.agent_says(ids[5], Some(Doing::Working), "");
    s.toast = None;
    s.select_workspace(0);
    s.change("tabs", &Value::Str("vertical".into()));
    s.change("tabs_show", &Value::Str(show.into()));
}

impl State {
    /// Select the status block in the showcase's left pane, for the `selection` scene.
    pub fn demo_selection(&mut self) {
        if let Some(pane) = self.active_pane_mut() {
            pane.view.selection = Some(Selection {
                anchor: (8, 0),
                focus: (13, 52),
                word: false,
            });
            pane.view.mark_dirty();
            pane.shared.mark_dirty();
        }
    }

    pub fn demo_showcase() -> Self {
        let mut s = Self::base(false);
        let ws = s.add_workspace("core");
        // Mock parsers start slightly larger than a 1440×900 tile so a frame-0 snapshot fills
        // the pane; the layout callback then resizes them to the exact cols/rows.
        let (a, la) = s.make_pane(
            ws,
            44,
            90,
            PaneKind::Mock {
                shell: "pwsh",
                cwd: "~/halo",
                content: DEMO_LEFT,
            },
        );
        s.attach_first(ws, a, la);
        let (b, _) = s.make_pane(
            ws,
            23,
            90,
            PaneKind::Mock {
                shell: "cargo",
                cwd: "~/halo",
                content: DEMO_TOP,
            },
        );
        let split_b = s.alloc_node();
        s.split_in(ws, a, SplitDir::Right, b, split_b);
        let (c, _) = s.make_pane(
            ws,
            23,
            90,
            PaneKind::Mock {
                shell: "pwsh",
                cwd: "~/halo",
                content: DEMO_BOTTOM,
            },
        );
        let split_c = s.alloc_node();
        s.split_in(ws, b, SplitDir::Down, c, split_c);
        if let Some(w) = s.workspaces.get_mut(ws) {
            w.active = Some(a);
        }
        s
    }

    pub fn demo_quad() -> Self {
        let mut s = Self::base(false);
        let ws = s.add_workspace("grid");
        let (a, la) = s.make_pane(
            ws,
            23,
            88,
            PaneKind::Mock {
                shell: "logs",
                cwd: "~/halo",
                content: DEMO_QUAD_A,
            },
        );
        s.attach_first(ws, a, la);
        let (b, _) = s.make_pane(
            ws,
            23,
            88,
            PaneKind::Mock {
                shell: "pwsh",
                cwd: "~/halo",
                content: DEMO_QUAD_B,
            },
        );
        let split_b = s.alloc_node();
        s.split_in(ws, a, SplitDir::Right, b, split_b);
        let (c, _) = s.make_pane(
            ws,
            23,
            88,
            PaneKind::Mock {
                shell: "cargo",
                cwd: "~/halo",
                content: DEMO_QUAD_C,
            },
        );
        let split_c = s.alloc_node();
        s.split_in(ws, a, SplitDir::Down, c, split_c);
        let (d, _) = s.make_pane(
            ws,
            23,
            88,
            PaneKind::Mock {
                shell: "net",
                cwd: "~/halo",
                content: DEMO_QUAD_D,
            },
        );
        let split_d = s.alloc_node();
        s.split_in(ws, b, SplitDir::Down, d, split_d);
        if let Some(w) = s.workspaces.get_mut(ws) {
            w.tree.equalize();
            w.active = Some(a);
        }
        s
    }

    pub fn demo_workspaces() -> Self {
        let mut s = Self::demo_showcase();
        // Workspace 0: core (two panes).
        let core = s.add_workspace("shell");
        let (a, la) = s.make_pane(
            core,
            36,
            84,
            PaneKind::Mock {
                shell: "pwsh",
                cwd: "~/halo",
                content: DEMO_WS_SHELL,
            },
        );
        s.attach_first(core, a, la);
        let (b, _) = s.make_pane(
            core,
            36,
            84,
            PaneKind::Mock {
                shell: "git",
                cwd: "~/halo",
                content: DEMO_WS_GIT,
            },
        );
        let split_b = s.alloc_node();
        s.split_in(core, a, SplitDir::Right, b, split_b);
        // Workspace 2: scratch (one pane).
        let scratch = s.add_workspace("scratch");
        let (c, _) = s.make_pane(
            scratch,
            40,
            86,
            PaneKind::Mock {
                shell: "pwsh",
                cwd: "~/halo",
                content: DEMO_WS_SCRATCH,
            },
        );
        s.attach_first(scratch, c, NodeId::of(c));
        // Order: core (showcase), shell, scratch. Showcase stays active.
        s.active_ws = 0;
        s
    }
}

// Demo terminal content. Written through the same VT parser live shells use.

const DEMO_LEFT: &str = concat!(
    "\r\n",
    "  \x1b[1;97m█▀▀▀▀▀▀▀▀█\x1b[0m\r\n",
    "  \x1b[1;97m█   ██   █\x1b[0m   \x1b[1;97mhalo\x1b[0m\r\n",
    "  \x1b[1;97m█   ██   █\x1b[0m   \x1b[90mterminal multiplexer\x1b[0m\r\n",
    "  \x1b[1;97m█▄▄▄▄▄▄▄▄█\x1b[0m\r\n",
    "\r\n",
    "\x1b[32mhalo@workstation\x1b[0m \x1b[36m~/halo\x1b[0m \x1b[35m❯\x1b[0m halo status\r\n",
    "\r\n",
    "\x1b[36m  SYSTEM\x1b[0m    \x1b[39mWindows 11 · Rune 0.0.1 · DX12\x1b[0m\r\n",
    "\x1b[36m  SHELL\x1b[0m     \x1b[39mpwsh 7 · xterm-256color · truecolor\x1b[0m\r\n",
    "\x1b[36m  TILING\x1b[0m    \x1b[39mbinary tree · 3 panes · 1 zoom\x1b[0m\r\n",
    "\x1b[36m  THEME\x1b[0m     \x1b[39mHalo · JetBrains Mono 13.5\x1b[0m\r\n",
    "\x1b[36m  UPTIME\x1b[0m    \x1b[39m03:17:42 · 0 dropped frames\x1b[0m\r\n",
    "\x1b[36m  DOCS\x1b[0m      \x1b[39mhttps://github.com/anomalyco/rune\x1b[0m\r\n",
    "\r\n",
    "\x1b[90m  palette\x1b[0m   ",
    "\x1b[46m   \x1b[0m\x1b[44m   \x1b[0m\x1b[45m   \x1b[0m\x1b[45m   \x1b[0m\x1b[41m   \x1b[0m\x1b[43m   \x1b[0m\x1b[42m   \x1b[0m\r\n",
    "\r\n",
    "\x1b[90m  ┌───────────────────────────┬──────────────────────────────┐\x1b[0m\r\n",
    "\x1b[90m  │\x1b[0m \x1b[1;36m01\x1b[0m \x1b[39mpwsh\x1b[0m  \x1b[90mhalo status\x1b[0m      \x1b[90m│\x1b[0m \x1b[1;90m02\x1b[0m \x1b[39mcargo\x1b[0m \x1b[90mbuild --release\x1b[0m     \x1b[90m│\x1b[0m\r\n",
    "\x1b[90m  │\x1b[0m                           \x1b[90m├──────────────────────────────┤\x1b[0m\r\n",
    "\x1b[90m  │\x1b[0m \x1b[90mfocused · ratio 0.50\x1b[0m      \x1b[90m│\x1b[0m \x1b[1;90m03\x1b[0m \x1b[39mpwsh\x1b[0m  \x1b[90mgit status\x1b[0m          \x1b[90m│\x1b[0m\r\n",
    "\x1b[90m  └───────────────────────────┴──────────────────────────────┘\x1b[0m\r\n",
    "\r\n",
    "\x1b[32mhalo@workstation\x1b[0m \x1b[36m~/halo\x1b[0m \x1b[35m❯\x1b[0m "
);

const DEMO_TOP: &str = concat!(
    "\x1b[36m❯\x1b[0m \x1b[39mcargo build --release\x1b[0m\r\n",
    "  \x1b[1;32mCompiling\x1b[0m halo v0.1.0 (C:/Users/user/Documents/GitHub/halo)\r\n",
    "  \x1b[1;32mCompiling\x1b[0m rune v0.0.1\r\n",
    "  \x1b[1;32mCompiling\x1b[0m rune-layout v0.0.1\r\n",
    "  \x1b[1;32mCompiling\x1b[0m rune-el v0.0.1\r\n",
    "  \x1b[1;32mCompiling\x1b[0m terminal-grid v0.0.1\r\n",
    "  \x1b[1;33mWarning\x1b[0m unused variable: `focus`\r\n",
    "   \x1b[36m-->\x1b[0m src/tiling.rs:142:9\r\n",
    "  \x1b[1;32mFinished\x1b[0m `release` profile [optimized] in 18.42s\r\n",
    "   \x1b[1;32mRunning\x1b[0m `target\\release\\halo.exe`\r\n",
    "\x1b[90m  halo  tiling  panes 3  layout 0.5 | 0.5\x1b[0m\r\n",
    "\x1b[32m●\x1b[0m \x1b[90mready · Ctrl+B ? shows every key\x1b[0m"
);

const DEMO_BOTTOM: &str = concat!(
    "\x1b[32mhalo@workstation\x1b[0m \x1b[36m~/halo\x1b[0m \x1b[90mon\x1b[0m \x1b[35mmain\x1b[0m\r\n",
    "\x1b[36m❯\x1b[0m \x1b[39mgit status -sb\x1b[0m\r\n",
    "## \x1b[35mmain\x1b[0m...origin/main [ahead 2]\r\n",
    " \x1b[33mM\x1b[0m src/app.rs\r\n",
    " \x1b[33mM\x1b[0m src/tiling.rs\r\n",
    " \x1b[32m??\x1b[0m src/terminal/\r\n",
    "\x1b[36m❯\x1b[0m \x1b[39mls\x1b[0m\r\n",
    "\x1b[36msrc\x1b[0m  \x1b[36mplan\x1b[0m  \x1b[36massets\x1b[0m  Cargo.toml  Cargo.lock  README.md\r\n",
    "\x1b[36m❯\x1b[0m \x1b[39mecho \"smooth. fast. tiled.\"\x1b[0m\r\n",
    "\x1b[32msmooth. fast. tiled.\x1b[0m\r\n",
    "\x1b[36m❯\x1b[0m "
);

const DEMO_QUAD_A: &str = concat!(
    "\x1b[90m-- halo.log -- follow --\x1b[0m\r\n",
    "\x1b[32mINFO\x1b[0m  pty     shell spawned  pid=4821  pwsh.exe\r\n",
    "\x1b[32mINFO\x1b[0m  vt      parser ready  scrollback=4000\r\n",
    "\x1b[36mINFO\x1b[0m  grid    rows cached   34 / 34\r\n",
    "\x1b[33mWARN\x1b[0m  resize  debounced     28ms\r\n",
    "\x1b[32mINFO\x1b[0m  tile    split right   ratio=0.50\r\n",
    "\x1b[32mINFO\x1b[0m  tile    split down    ratio=0.50\r\n",
    "\x1b[32m OK \x1b[0m  frame   commit 1.8ms  paint 0.6ms\r\n",
    "\x1b[32m OK \x1b[0m  idle    0 frames  cpu 0.0%\r\n",
    "\x1b[90m-- end --\x1b[0m"
);

const DEMO_QUAD_B: &str = concat!(
    "\x1b[32mhalo@workstation\x1b[0m \x1b[36m~/halo\x1b[0m \x1b[35m❯\x1b[0m whoami\r\n",
    "halo\r\n",
    "\x1b[32mhalo@workstation\x1b[0m \x1b[36m~/halo\x1b[0m \x1b[35m❯\x1b[0m uptime\r\n",
    " 03:17:42 up 2 days,  4:12,  1 user,  load 0.18 0.12 0.09\r\n",
    "\x1b[32mhalo@workstation\x1b[0m \x1b[36m~/halo\x1b[0m \x1b[35m❯\x1b[0m echo $TERM\r\n",
    "xterm-256color\r\n",
    "\x1b[32mhalo@workstation\x1b[0m \x1b[36m~/halo\x1b[0m \x1b[35m❯\x1b[0m "
);

const DEMO_QUAD_C: &str = concat!(
    "\x1b[36m❯\x1b[0m \x1b[39mcargo test --quiet\x1b[0m\r\n",
    "\r\n",
    "running 14 tests\r\n",
    "..............\r\n",
    "\x1b[1;32mtest result: ok.\x1b[0m 14 passed; 0 failed; 0 ignored\r\n",
    "\r\n",
    "\x1b[36m❯\x1b[0m \x1b[39mcargo build --release\x1b[0m\r\n",
    "  \x1b[1;32mCompiling\x1b[0m halo v0.1.0\r\n",
    "  \x1b[1;32mFinished\x1b[0m release [optimized] in 18.42s\r\n",
    "\x1b[32m●\x1b[0m \x1b[90mall green\x1b[0m"
);

const DEMO_QUAD_D: &str = concat!(
    "\x1b[36m❯\x1b[0m \x1b[39mping 1.1.1.1\x1b[0m\r\n",
    "PING 1.1.1.1 (1.1.1.1): 56 data bytes\r\n",
    "64 bytes from 1.1.1.1: icmp_seq=0 ttl=57 time=\x1b[32m8.42 ms\x1b[0m\r\n",
    "64 bytes from 1.1.1.1: icmp_seq=1 ttl=57 time=\x1b[32m7.96 ms\x1b[0m\r\n",
    "64 bytes from 1.1.1.1: icmp_seq=2 ttl=57 time=\x1b[33m11.08 ms\x1b[0m\r\n",
    "64 bytes from 1.1.1.1: icmp_seq=3 ttl=57 time=\x1b[32m8.11 ms\x1b[0m\r\n",
    "\r\n",
    "\x1b[90m4 packets transmitted, 4 received, 0.0% packet loss\x1b[0m\r\n",
    "\x1b[36m❯\x1b[0m "
);

const DEMO_WS_SHELL: &str = concat!(
    "\x1b[32mhalo@workstation\x1b[0m \x1b[36m~/halo\x1b[0m \x1b[35m❯\x1b[0m ls plan\r\n",
    "00-rune-research.md   01-product-design.md   02-architecture.md\r\n",
    "03-phase-1-terminal-core.md   04-phase-2-tiling.md   05-phase-3-interface.md\r\n",
    "06-phase-4-performance.md   07-phase-5-verification-release.md\r\n",
    "08-future-roadmap.md   09-decisions-risks.md   README.md\r\n",
    "\x1b[32mhalo@workstation\x1b[0m \x1b[36m~/halo\x1b[0m \x1b[35m❯\x1b[0m "
);

const DEMO_WS_GIT: &str = concat!(
    "\x1b[36m❯\x1b[0m \x1b[39mgit log --oneline -5\x1b[0m\r\n",
    "\x1b[33ma1f3c2e\x1b[0m feat: tiling engine + balanced splits\r\n",
    "\x1b[33m9b02d71\x1b[0m feat: window chrome\r\n",
    "\x1b[33m4c7e118\x1b[0m feat: rune grid terminal renderer\r\n",
    "\x1b[33m2d90aa4\x1b[0m feat: pty + vt100 backend\r\n",
    "\x1b[33m01ab5f0\x1b[0m docs: phase plan\r\n",
    "\x1b[36m❯\x1b[0m "
);

const DEMO_WS_SCRATCH: &str = concat!(
    "\x1b[90mscratch notes\x1b[0m\r\n",
    "\r\n",
    "\x1b[36m- \x1b[0mctrl+b |  split right\r\n",
    "\x1b[36m- \x1b[0mctrl+b -  split down\r\n",
    "\x1b[36m- \x1b[0mctrl+b z  zoom pane\r\n",
    "\x1b[36m- \x1b[0mctrl+b =  equalize\r\n",
    "\x1b[36m- \x1b[0mctrl+b x  close pane\r\n",
    "\x1b[36m- \x1b[0mctrl+b c  new workspace\r\n",
    "\r\n",
    "\x1b[32m●\x1b[0m \x1b[90mready\x1b[0m\r\n",
    "\x1b[36m❯\x1b[0m "
);

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    fn key(k: Key, m: Mods) -> KeyEvent {
        KeyEvent { key: k, mods: m }
    }

    #[test]
    fn showcase_tree_is_balanced_and_valid() {
        let s = State::demo_showcase();
        let w = &s.workspaces[0];
        assert_eq!(w.tree.leaf_count(), 3);
        // First pane id 1; showcase focuses the big left pane.
        assert_eq!(w.active, Some(PaneId(1)));
    }

    #[test]
    fn ctrl_b_then_pipe_splits_and_clears_leader() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        let ctrl_b = key(
            Key::Command('b'),
            Mods {
                cmd: true,
                ctrl: true,
                ..Mods::NONE
            },
        );
        assert!(on_key_capture(&mut s, &ctrl_b, &mut tx));
        assert!(s.leader);
        let before = s.ws().unwrap().tree.leaf_count();
        let pipe = key(
            Key::Text("|".into()),
            Mods {
                shift: true,
                ..Mods::NONE
            },
        );
        assert!(on_key_capture(&mut s, &pipe, &mut tx));
        assert!(!s.leader);
        assert_eq!(s.ws().unwrap().tree.leaf_count(), before + 1);
    }

    #[test]
    fn leader_escape_cancels_without_action() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        let before = s.ws().unwrap().tree.leaf_count();
        s.leader = true;
        let esc = key(Key::Escape, Mods::NONE);
        assert!(on_key_capture(&mut s, &esc, &mut tx));
        assert!(!s.leader);
        assert_eq!(s.ws().unwrap().tree.leaf_count(), before);
    }

    #[test]
    fn config_wires_leader_style_and_bell() {
        let cfg = Config {
            leader: "ctrl+a".to_string(),
            bell: false,
            font_size: 16.0,
            line_height: 22.0,
            ..Config::default()
        };
        let mut s = State::base_with(true, cfg);
        let ws = s.add_workspace("tuned");
        let (p, l) = s.make_pane(
            ws,
            10,
            40,
            PaneKind::Mock {
                shell: "sh",
                cwd: "~",
                content: "",
            },
        );
        s.attach_first(ws, p, l);
        let mut tx = Tx::default();

        // Font size / line height shape the terminal base style.
        assert_eq!(s.base_style, theme::term_style(16.0, 22.0));
        assert_ne!(s.base_style, theme::TERM_STYLE);

        // Ctrl+A is the leader now; Ctrl+B falls through to the shell as 0x02.
        let ctrl = |c: char| {
            key(
                Key::Command(c),
                Mods {
                    cmd: true,
                    ctrl: true,
                    ..Mods::NONE
                },
            )
        };
        assert!(on_key_capture(&mut s, &ctrl('a'), &mut tx));
        assert!(s.leader);
        assert!(on_key_capture(
            &mut s,
            &key(Key::Escape, Mods::NONE),
            &mut tx
        ));
        assert!(!s.leader);
        assert!(on_key_capture(&mut s, &ctrl('b'), &mut tx));
        assert!(!s.leader);
        assert_eq!(s.active_pane().unwrap().shared.written(), vec![0x02]);

        // bell = false acknowledges BEL without raising the unseen-bell flag.
        s.active_pane().unwrap().shared.feed(b"\x07");
        let style = s.term_style;
        let pane = s.active_pane_mut().unwrap();
        assert!(pane.view.sync_if_dirty(&pane.shared, style));
        assert!(!pane.view.bell);
        assert_eq!(pane.view.meta.bells, 1);
    }

    #[test]
    fn leader_space_cycles_layout_presets() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        let ctrl_b = key(
            Key::Command('b'),
            Mods {
                cmd: true,
                ctrl: true,
                ..Mods::NONE
            },
        );
        let space = key(Key::Text(" ".into()), Mods::NONE);
        let panes_before = s.ws().unwrap().tree.pane_ids();
        s.toggle_zoom();
        assert!(s.ws().unwrap().zoomed.is_some());

        // First Space: even-horizontal (one row, equal thirds), zoom cleared, panes kept.
        assert!(on_key_capture(&mut s, &ctrl_b, &mut tx));
        assert!(on_key_capture(&mut s, &space, &mut tx));
        assert_eq!(s.ws().unwrap().layout, Preset::EvenHorizontal);
        assert_eq!(s.toast.as_ref().unwrap().text, "layout even-horizontal");
        assert!(s.ws().unwrap().zoomed.is_none());
        let root = s.ws().unwrap().tree.root().unwrap();
        let info = s.ws().unwrap().tree.split_info(root).unwrap();
        assert_eq!(info.dir, SplitDir::Right);
        assert!((info.ratio - 1.0 / 3.0).abs() < 1e-6);
        let mut got = s.ws().unwrap().tree.pane_ids();
        got.sort();
        let mut want = panes_before.clone();
        want.sort();
        assert_eq!(got, want);

        // Next: even-vertical, then main-vertical (active pane hoisted first).
        assert!(on_key_capture(&mut s, &ctrl_b, &mut tx));
        assert!(on_key_capture(&mut s, &space, &mut tx));
        assert_eq!(s.ws().unwrap().layout, Preset::EvenVertical);
        assert_eq!(s.toast.as_ref().unwrap().text, "layout even-vertical");
        assert!(on_key_capture(&mut s, &ctrl_b, &mut tx));
        assert!(on_key_capture(&mut s, &space, &mut tx));
        assert_eq!(s.ws().unwrap().layout, Preset::MainVertical);
        let active = s.ws().unwrap().active.unwrap();
        assert_eq!(s.ws().unwrap().tree.pane_ids()[0], active);
        // The rebuilt tree is valid: every pane present exactly once.
        assert_eq!(s.ws().unwrap().tree.leaf_count(), panes_before.len());
    }

    #[test]
    fn leader_braces_swap_and_ctrl_hjkl_resizes() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        let ctrl = |c: char| {
            key(
                Key::Command(c),
                Mods {
                    cmd: true,
                    ctrl: true,
                    ..Mods::NONE
                },
            )
        };
        let order = s.ws().unwrap().tree.pane_ids();
        let active = s.ws().unwrap().active.unwrap();
        let active_idx = order.iter().position(|p| *p == active).unwrap();

        // Ctrl+B } swaps the active pane with the next pane; focus stays on the same pane.
        assert!(on_key_capture(&mut s, &ctrl('b'), &mut tx));
        assert!(on_key_capture(
            &mut s,
            &key(Key::Text("}".into()), Mods::SHIFT),
            &mut tx
        ));
        let after = s.ws().unwrap().tree.pane_ids();
        let next_idx = (active_idx + 1) % order.len();
        assert_eq!(after[active_idx], order[next_idx]);
        assert_eq!(after[next_idx], active);
        assert_eq!(s.ws().unwrap().active, Some(active));

        // Ctrl+B { swaps back.
        assert!(on_key_capture(&mut s, &ctrl('b'), &mut tx));
        assert!(on_key_capture(
            &mut s,
            &key(Key::Text("{".into()), Mods::SHIFT),
            &mut tx
        ));
        assert_eq!(s.ws().unwrap().tree.pane_ids(), order);

        // Ctrl+B Ctrl+L moves the nearest horizontal divider right by 3 %.
        let root = s.ws().unwrap().tree.root().unwrap();
        let before = s.ws().unwrap().tree.ratio(root).unwrap();
        assert!(on_key_capture(&mut s, &ctrl('b'), &mut tx));
        assert!(on_key_capture(&mut s, &ctrl('l'), &mut tx));
        let after_ratio = s.ws().unwrap().tree.ratio(root).unwrap();
        assert!(
            (after_ratio - (before + 0.03)).abs() < 1e-5,
            "{before} -> {after_ratio}"
        );
        assert!(!s.leader);
        // Ctrl+B Ctrl+H moves it back left.
        assert!(on_key_capture(&mut s, &ctrl('b'), &mut tx));
        assert!(on_key_capture(&mut s, &ctrl('h'), &mut tx));
        let back = s.ws().unwrap().tree.ratio(root).unwrap();
        assert!((back - before).abs() < 1e-5, "{before} -> {back}");
    }

    #[test]
    fn palette_filters_runs_and_closes_without_leaking() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        let ctrl_shift = |c: char| {
            key(
                Key::Command(c),
                Mods {
                    cmd: true,
                    ctrl: true,
                    shift: true,
                    ..Mods::NONE
                },
            )
        };
        // Ctrl+Shift+P opens the palette listing every action.
        assert!(on_key_capture(&mut s, &ctrl_shift('p'), &mut tx));
        assert!(s.palette);
        assert_eq!(s.palette_matches, Action::all());
        assert_eq!(s.palette_selected, 0);

        // Plain typing falls through to the focused text field (the input hook refilters).
        let z = key(Key::Text("z".into()), Mods::NONE);
        assert!(!on_key_capture(&mut s, &z, &mut tx));
        s.palette_query = TextEdit::new("zoom");
        s.recompute_palette();
        assert_eq!(s.palette_matches.first(), Some(&Action::Zoom));

        // App chords are swallowed while the palette is open.
        let ctrl_b = key(
            Key::Command('b'),
            Mods {
                cmd: true,
                ctrl: true,
                ..Mods::NONE
            },
        );
        assert!(on_key_capture(&mut s, &ctrl_b, &mut tx));
        assert!(!s.leader);

        // Down/Up wrap on a multi-row result; Enter runs the selected action and closes.
        s.palette_query = TextEdit::new("layout");
        s.recompute_palette();
        let n = s.palette_matches.len();
        assert!(n >= 2);
        assert!(on_key_capture(&mut s, &key(Key::Down, Mods::NONE), &mut tx));
        assert_eq!(s.palette_selected, 1);
        assert!(on_key_capture(&mut s, &key(Key::Up, Mods::NONE), &mut tx));
        assert_eq!(s.palette_selected, 0);
        assert!(on_key_capture(&mut s, &key(Key::Up, Mods::NONE), &mut tx));
        assert_eq!(s.palette_selected, n - 1);
        s.palette_query = TextEdit::new("zoom");
        s.recompute_palette();
        assert!(on_key_capture(
            &mut s,
            &key(Key::Enter, Mods::NONE),
            &mut tx
        ));
        assert!(!s.palette);
        assert_eq!(s.ws().unwrap().zoomed, s.ws().unwrap().active);

        // Escape closes without side effects and no key reaches the PTY.
        assert!(on_key_capture(&mut s, &ctrl_shift('p'), &mut tx));
        s.active_pane().unwrap().shared.clear_written();
        assert!(on_key_capture(
            &mut s,
            &key(Key::Escape, Mods::NONE),
            &mut tx
        ));
        assert!(!s.palette);
        assert!(s.active_pane().unwrap().shared.written().is_empty());
    }

    #[test]
    fn rename_workspace_card_commits_cancels_and_falls_back() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        let ctrl_b = key(
            Key::Command('b'),
            Mods {
                cmd: true,
                ctrl: true,
                ..Mods::NONE
            },
        );
        let comma = key(Key::Text(",".into()), Mods::NONE);
        let old_name = s.ws().unwrap().name.clone();
        assert!(on_key_capture(&mut s, &ctrl_b, &mut tx));
        assert!(on_key_capture(&mut s, &comma, &mut tx));
        assert_eq!(s.renaming, Some(Renaming::Workspace(s.workspaces[0].id)));
        assert_eq!(s.rename_query.text, old_name);

        // Typing falls through to the field; Enter commits the trimmed name.
        assert!(!on_key_capture(
            &mut s,
            &key(Key::Text("x".into()), Mods::NONE),
            &mut tx
        ));
        s.rename_query = TextEdit::new("  build & ship  ");
        assert!(on_key_capture(
            &mut s,
            &key(Key::Enter, Mods::NONE),
            &mut tx
        ));
        assert_eq!(s.renaming, None);
        assert_eq!(s.ws().unwrap().name, "build & ship");

        // Escape cancels without changing the name.
        assert!(on_key_capture(&mut s, &ctrl_b, &mut tx));
        assert!(on_key_capture(&mut s, &comma, &mut tx));
        s.rename_query = TextEdit::new("discarded");
        assert!(on_key_capture(
            &mut s,
            &key(Key::Escape, Mods::NONE),
            &mut tx
        ));
        assert_eq!(s.renaming, None);
        assert_eq!(s.ws().unwrap().name, "build & ship");

        // A blank name keeps the previous one.
        assert!(on_key_capture(&mut s, &ctrl_b, &mut tx));
        assert!(on_key_capture(&mut s, &comma, &mut tx));
        s.rename_query = TextEdit::new("   ");
        assert!(on_key_capture(
            &mut s,
            &key(Key::Enter, Mods::NONE),
            &mut tx
        ));
        assert_eq!(s.renaming, None);
        assert_eq!(s.ws().unwrap().name, "build & ship");
    }

    #[test]
    fn move_pane_to_existing_and_new_workspace() {
        let mut s = State::base_with(false, Config::default());
        // Workspace "core" with two panes (A | B, B active); workspace "build" with one pane.
        let ws0 = s.add_workspace("core");
        let (a, la) = s.make_pane(
            ws0,
            10,
            40,
            PaneKind::Mock {
                shell: "sh",
                cwd: "~",
                content: "",
            },
        );
        s.attach_first(ws0, a, la);
        s.split_active(SplitDir::Right);
        let b = s.active_pane().unwrap().id;
        let ws1 = s.add_workspace("build");
        let (c, _) = s.make_pane(
            ws1,
            10,
            40,
            PaneKind::Mock {
                shell: "sh",
                cwd: "~",
                content: "",
            },
        );
        s.attach_first(ws1, c, NodeId::of(c));
        s.active_ws = 0;

        // Move B (active in "core") into existing workspace 2 ("build", index 1).
        assert!(s.move_active_to_workspace(1));
        assert_eq!(s.active_ws, 1);
        assert_eq!(s.toast.as_ref().unwrap().text, "moved to build");
        // Source keeps A, active, valid tree.
        assert_eq!(s.workspaces[0].tree.pane_ids(), vec![a]);
        assert_eq!(s.workspaces[0].active, Some(a));
        assert_eq!(s.workspaces[0].panes.len(), 1);
        // Target now holds C | B (split right, balanced) with B focused; both trees valid.
        let dst = &s.workspaces[1];
        assert_eq!(dst.tree.pane_ids(), vec![c, b]);
        assert_eq!(dst.active, Some(b));
        assert_eq!(dst.panes.len(), 2);
        let root = dst.tree.root().unwrap();
        let info = dst.tree.split_info(root).unwrap();
        assert_eq!(info.dir, SplitDir::Right);
        assert!((info.ratio - 0.5).abs() < 1e-6);
        assert_eq!(dst.tree.shape().unwrap().leaves().len(), 2);

        // Moving to the next number past the last workspace creates a new one at the end.
        let count = s.workspaces.len();
        assert!(s.move_active_to_workspace(count));
        assert_eq!(s.workspaces.len(), count + 1);
        assert_eq!(s.active_ws, count);
        assert_eq!(s.ws().unwrap().tree.pane_ids(), vec![b]);
        assert_eq!(s.ws().unwrap().active, Some(b));
        // "build" kept its remaining pane and picked a new active one.
        assert_eq!(s.workspaces[1].tree.pane_ids(), vec![c]);
        assert_eq!(s.workspaces[1].active, Some(c));

        // A workspace with a single pane refuses to give it up.
        let before = s.workspaces.len();
        assert!(!s.move_active_to_workspace(0));
        assert_eq!(s.workspaces.len(), before);
        assert_eq!(s.ws().unwrap().tree.pane_ids(), vec![b]);
        assert_eq!(s.toast.as_ref().unwrap().text, "the last pane stays here");
        // Targets beyond the next slot are rejected.
        assert!(!s.move_active_to_workspace(99));
    }

    #[test]
    fn leader_m_then_digit_moves_pane_and_escape_cancels() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        let ctrl = |c: char| {
            key(
                Key::Command(c),
                Mods {
                    cmd: true,
                    ctrl: true,
                    ..Mods::NONE
                },
            )
        };
        // Create workspace 2 (named from the id generator) with one pane, then go back to
        // workspace 1 ("core").
        assert!(on_key_capture(&mut s, &ctrl('b'), &mut tx));
        assert!(on_key_capture(
            &mut s,
            &key(Key::Text("c".into()), Mods::NONE),
            &mut tx
        ));
        assert_eq!(s.workspaces.len(), 2);
        assert_eq!(s.active_ws, 1);
        let ws2_name = s.workspaces[1].name.clone();
        assert!(on_key_capture(&mut s, &ctrl('b'), &mut tx));
        assert!(on_key_capture(
            &mut s,
            &key(Key::Text("1".into()), Mods::NONE),
            &mut tx
        ));
        assert_eq!(s.active_ws, 0);
        let moved = s.active_pane().unwrap().id;
        let core_panes = s.ws().unwrap().tree.leaf_count();

        // Ctrl+B m enters move mode (leader clears); Escape cancels without moving.
        assert!(on_key_capture(&mut s, &ctrl('b'), &mut tx));
        assert!(on_key_capture(
            &mut s,
            &key(Key::Text("m".into()), Mods::NONE),
            &mut tx
        ));
        assert!(s.move_mode);
        assert!(!s.leader);
        assert!(on_key_capture(
            &mut s,
            &key(Key::Escape, Mods::NONE),
            &mut tx
        ));
        assert!(!s.move_mode);
        assert_eq!(s.ws().unwrap().tree.leaf_count(), core_panes);

        // Ctrl+B m then 2 moves the active pane into workspace 2 and focuses it there.
        assert!(on_key_capture(&mut s, &ctrl('b'), &mut tx));
        assert!(on_key_capture(
            &mut s,
            &key(Key::Text("m".into()), Mods::NONE),
            &mut tx
        ));
        assert!(s.move_mode);
        assert!(on_key_capture(
            &mut s,
            &key(Key::Text("2".into()), Mods::NONE),
            &mut tx
        ));
        assert!(!s.move_mode);
        assert_eq!(s.active_ws, 1);
        assert_eq!(s.active_pane().unwrap().id, moved);
        assert_eq!(s.ws().unwrap().tree.leaf_count(), 2);
        assert_eq!(s.workspaces[0].tree.leaf_count(), core_panes - 1);
        assert_eq!(
            s.toast.as_ref().unwrap().text,
            format!("moved to {ws2_name}")
        );
    }

    #[test]
    fn break_out_moves_active_pane_to_a_new_workspace() {
        let mut s = State::demo_showcase();
        let ws_before = s.workspaces.len();
        let active = s.ws().unwrap().active.unwrap();
        let panes_before = s.ws().unwrap().tree.leaf_count();
        let src_idx = s.active_ws;
        assert!(s.break_out_active());
        assert_eq!(s.workspaces.len(), ws_before + 1);
        // The new workspace holds exactly the active pane and becomes current.
        assert_eq!(s.ws().unwrap().tree.pane_ids(), vec![active]);
        assert_eq!(s.ws().unwrap().active, Some(active));
        // The source workspace kept the other panes and a valid remaining active pane.
        let src = &s.workspaces[src_idx];
        assert_eq!(src.tree.leaf_count(), panes_before - 1);
        assert_eq!(src.panes.len(), panes_before - 1);
        assert!(src.active.is_some());
        // A lone pane cannot break out.
        assert!(!s.break_out_active());
    }

    #[test]
    fn config_key_bindings_dispatch_actions() {
        let cfg = Config {
            keys: BTreeMap::from([
                ("alt+z".to_string(), "zoom".to_string()),
                (
                    "ctrl+shift+k".to_string(),
                    "layout even-vertical".to_string(),
                ),
            ]),
            ..Config::default()
        };
        let mut s = State::base_with(false, cfg);
        let ws = s.add_workspace("bind");
        let (p, l) = s.make_pane(
            ws,
            10,
            40,
            PaneKind::Mock {
                shell: "sh",
                cwd: "~",
                content: "",
            },
        );
        s.attach_first(ws, p, l);
        s.split_active(SplitDir::Right);
        let mut tx = Tx::default();

        // Alt+Z runs the bound zoom action; the key never reaches the PTY.
        s.active_pane().unwrap().shared.clear_written();
        assert!(on_key_capture(
            &mut s,
            &key(Key::Text("z".into()), Mods::ALT),
            &mut tx
        ));
        assert_eq!(s.ws().unwrap().zoomed, s.ws().unwrap().active);
        assert!(s.active_pane().unwrap().shared.written().is_empty());

        // Ctrl+Shift+K runs the bound preset action (clears zoom, retiles).
        let ctrl_shift_k = key(
            Key::Command('k'),
            Mods {
                cmd: true,
                ctrl: true,
                shift: true,
                ..Mods::NONE
            },
        );
        assert!(on_key_capture(&mut s, &ctrl_shift_k, &mut tx));
        assert_eq!(s.ws().unwrap().layout, Preset::EvenVertical);
        assert!(s.ws().unwrap().zoomed.is_none());
    }

    #[test]
    fn config_wires_chrome_density() {
        let cfg = Config {
            density: "slim".to_string(),
            show_command_bar: false,
            show_status_rail: true,
            ..Config::default()
        };
        let s = State::base_with(false, cfg);
        assert_eq!(s.chrome.name(), "slim");
        assert!(!s.chrome.command_bar);
        assert!(s.chrome.status_rail);
        assert!(s.chrome.header_h < theme::Chrome::COMFORTABLE.header_h);

        // Defaults reproduce the comfortable chrome.
        let s = State::base(false);
        assert_eq!(s.chrome, theme::Chrome::COMFORTABLE);
    }

    #[test]
    fn session_roundtrip_restores_workspaces_trees_and_cwds() {
        let mut s = State::base_with(false, Config::default());
        // Workspace "core": three panes, then a main-vertical preset and a dragged root ratio.
        let ws = s.add_workspace("core");
        let (p1, l1) = s.make_pane(
            ws,
            10,
            40,
            PaneKind::Mock {
                shell: "sh",
                cwd: r"C:\dev\halo",
                content: "",
            },
        );
        s.attach_first(ws, p1, l1);
        s.split_active(SplitDir::Right);
        s.split_active(SplitDir::Down);
        s.apply_preset(Preset::MainVertical);
        let root = s.ws().unwrap().tree.root().unwrap();
        assert!(s.ws_mut().unwrap().tree.set_ratio(root, 0.35));
        // Shell-reported cwd (OSC 7) on the active pane; zoom it.
        s.active_pane()
            .unwrap()
            .shared
            .feed(b"\x1b]7;file:///work/repo\x07");
        let style = s.term_style;
        if let Some(p) = s.active_pane_mut() {
            p.view.sync_if_dirty(&p.shared, style);
        }
        let active_saved = s.active_pane().unwrap().id;
        s.ws_mut().unwrap().zoomed = Some(active_saved);
        // Second workspace "build" with a single pane.
        let ws2 = s.add_workspace("build");
        let (b1, bl1) = s.make_pane(
            ws2,
            10,
            40,
            PaneKind::Mock {
                shell: "sh",
                cwd: "/tmp/build",
                content: "",
            },
        );
        s.attach_first(ws2, b1, bl1);
        s.active_ws = 0;

        // Snapshot -> text -> parse -> restore into a fresh state.
        let snapshot = s.to_session().expect("session");
        let text = snapshot.to_text();
        let parsed = Session::from_text(&text).expect("parses");
        assert_eq!(parsed, snapshot);

        let mut restored = State::base_with(false, Config::default());
        assert!(restored.restore_session(&parsed));
        assert_eq!(restored.workspaces.len(), 2);
        assert_eq!(restored.workspaces[0].name, "core");
        assert_eq!(restored.workspaces[1].name, "build");
        assert_eq!(restored.active_ws, 0);
        // Tree topology and ratios survive (leaf ids are remapped to the fresh pane ids).
        fn remap(
            shape: &crate::tiling::Shape,
            map: &BTreeMap<PaneId, PaneId>,
        ) -> crate::tiling::Shape {
            match shape {
                crate::tiling::Shape::Leaf(p) => crate::tiling::Shape::Leaf(map[p]),
                crate::tiling::Shape::Split {
                    dir,
                    ratio,
                    first,
                    second,
                } => crate::tiling::Shape::Split {
                    dir: *dir,
                    ratio: *ratio,
                    first: Box::new(remap(first, map)),
                    second: Box::new(remap(second, map)),
                },
            }
        }
        let map: BTreeMap<PaneId, PaneId> = snapshot.workspaces[0]
            .panes
            .iter()
            .map(|p| p.id)
            .zip(restored.workspaces[0].panes.keys().copied())
            .collect();
        assert_eq!(
            restored.workspaces[0].tree.shape(),
            Some(remap(&snapshot.workspaces[0].tree, &map))
        );
        let map2: BTreeMap<PaneId, PaneId> = snapshot.workspaces[1]
            .panes
            .iter()
            .map(|p| p.id)
            .zip(restored.workspaces[1].panes.keys().copied())
            .collect();
        assert_eq!(
            restored.workspaces[1].tree.shape(),
            Some(remap(&snapshot.workspaces[1].tree, &map2))
        );
        assert_eq!(restored.workspaces[0].layout, Preset::MainVertical);
        // Visual pane order is preserved (fresh pane ids, same positions).
        let order: Vec<PaneId> = restored.workspaces[0].tree.pane_ids();
        assert_eq!(order.len(), 3);
        // The active pane was hoisted first by the main-vertical preset and stays active/zoomed.
        assert_eq!(restored.workspaces[0].active, Some(order[0]));
        assert_eq!(restored.workspaces[0].zoomed, Some(order[0]));
        // Cwds: static cwd kept, OSC 7 cwd kept.
        let cwds: Vec<String> = order
            .iter()
            .map(|id| restored.workspaces[0].panes[id].cwd.clone())
            .collect();
        assert!(cwds.contains(&r"C:\dev\halo".to_string()), "{cwds:?}");
        assert!(cwds.contains(&"/work/repo".to_string()), "{cwds:?}");
        let build_active = restored.workspaces[1].active.unwrap();
        assert_eq!(
            restored.workspaces[1].panes[&build_active].cwd,
            "/tmp/build"
        );
        // Fresh ids never collide with restored ones: the allocator keeps going.
        let restored_max = order
            .iter()
            .copied()
            .chain(restored.workspaces[1].panes.keys().copied())
            .max()
            .unwrap();
        assert!(restored.alloc() > restored_max);
    }

    #[test]
    fn save_session_writes_state_and_respects_toggle() {
        let dir = std::env::temp_dir().join(format!("halo-app-session-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("session");
        let mut s = State::demo_showcase();
        s.state_path = Some(path.clone());
        assert!(s.save_session());
        let loaded = session::load_from(&path).expect("saved session loads");
        assert_eq!(loaded.workspaces.len(), s.workspaces.len());
        assert_eq!(loaded.workspaces[0].name, s.workspaces[0].name);
        assert_eq!(loaded.workspaces[0].tree.leaves().len(), 3);

        // The quit hook persists the current layout (a fourth pane split in).
        s.split_active(SplitDir::Right);
        on_quit(&mut s, &mut Tx::default());
        let loaded = session::load_from(&path).expect("on_quit saved");
        assert_eq!(loaded.workspaces[0].tree.leaves().len(), 4);

        // persist_sessions = false disables saving even with a state path.
        let off = Config {
            persist_sessions: false,
            ..Config::default()
        };
        let mut s = State::base_with(false, off);
        let ws = s.add_workspace("x");
        let (p, l) = s.make_pane(
            ws,
            10,
            40,
            PaneKind::Mock {
                shell: "sh",
                cwd: "~",
                content: "",
            },
        );
        s.attach_first(ws, p, l);
        let off_path = dir.join("off");
        s.state_path = Some(off_path.clone());
        assert!(!s.save_session());
        assert!(!off_path.exists());

        // A corrupt state file loads as None (caller falls back to a fresh session).
        std::fs::write(dir.join("bad"), "garbage").unwrap();
        assert!(session::load_from(&dir.join("bad")).is_none());

        // restore_session rejects inconsistent sessions and leaves the state untouched.
        let before = s.workspaces.len();
        let bad = Session {
            active_ws: 0,
            workspaces: vec![SessionWorkspace {
                name: "bad".into(),
                layout: Preset::Tiled,
                note: None,
                preset: None,
                active: Some(PaneId(99)),
                zoomed: None,
                panes: vec![SessionPane {
                    id: PaneId(1),
                    cwd: String::new(),
                    name: None,
                    block: None,
                    host: None,
                }],
                tree: crate::tiling::Shape::Leaf(PaneId(1)),
            }],
            parked: Vec::new(),
            console: None,
            floating: None,
        };
        assert!(!s.restore_session(&bad));
        assert_eq!(s.workspaces.len(), before);
        assert_eq!(s.workspaces[0].name, "x");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_workspaces_get_the_number_of_their_place() {
        let mut s = State::demo_workspaces();
        let names =
            |s: &State| -> Vec<String> { s.workspaces.iter().map(|w| w.name.clone()).collect() };
        let n = s.workspaces.len();
        s.new_workspace();
        s.new_workspace();
        let added = [n + 1, n + 2].map(|n| format!("Workspace {n}"));
        assert_eq!(names(&s)[n..], added);
        // One before them goes, and the next number is taken.
        s.workspaces.remove(n);
        s.new_workspace();
        assert_eq!(names(&s)[n + 1], format!("Workspace {}", n + 3));
    }

    #[test]
    fn tabs_go_down_the_side_and_back() {
        let mut s = State::demo_workspaces();
        let mut tx = Tx::default();
        assert!(!s.chrome.side_tabs() && s.chrome.tabs_show == theme::TabsShow::Details);
        assert!(s.run_action(Action::ToggleTabs, &mut tx));
        assert!(s.chrome.side_tabs() && s.config.tabs == "vertical");
        for show in ["panes", "names", "details"] {
            assert!(s.run_action(Action::CycleTabsShow, &mut tx));
            assert_eq!(s.config.tabs_show, show);
        }
        // Hidden tabs come back when asked for.
        assert!(s.run_action(Action::ToggleCommandBar, &mut tx));
        assert!(!s.chrome.side_tabs());
        assert!(s.run_action(Action::CycleTabsShow, &mut tx));
        assert!(s.chrome.side_tabs());
        assert!(s.run_action(Action::ToggleTabs, &mut tx));
        assert!(s.chrome.command_bar && !s.chrome.side_tabs());
        // Going by more than one workspace's tab.
        let id = s.workspaces[1].id;
        s.show_workspace(id, &mut tx);
        assert_eq!(s.active_ws, 1);
        s.show_workspace(WorkspaceId(u64::MAX), &mut tx);
        assert_eq!(s.active_ws, 1);
    }

    #[test]
    fn side_tabs_follow_commands_in_other_workspaces() {
        let mut s = State::demo_workspaces();
        let mut tx = Tx::default();
        s.poll_places();
        let other = s.workspaces[1].active.unwrap();
        let run = b"\x1b]133;A\x07$ \x1b]133;B\x07\x1b]133;C;npm run dev\x07";
        s.pane(other).unwrap().shared.feed(run);
        // Tabs in the titlebar don't show it, so nothing is drawn for it.
        assert!(!s.poll_places());
        let command = |s: &State| s.pane(other).unwrap().view.command.clone();
        assert_eq!(command(&s).as_deref(), Some("npm run dev"));

        assert!(s.run_action(Action::ToggleTabs, &mut tx));
        s.pane(other).unwrap().shared.feed(b"\x1b]133;D;0\x07");
        assert!(s.poll_places());
        assert_eq!(command(&s), None);
        // Plain output is no news.
        s.pane(other).unwrap().shared.feed(b"hello\r\n");
        assert!(!s.poll_places());
    }

    #[test]
    fn runtime_chrome_toggles_flip_state_and_restore() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        poll(&mut s, 0.05, &mut tx);
        assert_eq!(s.chrome, theme::Chrome::COMFORTABLE);
        let toggles = [
            (Action::ToggleDensity, "density slim", "density comfortable"),
            (
                Action::ToggleCommandBar,
                "workspace tabs off",
                "workspace tabs on",
            ),
            (Action::ToggleStatusRail, "status bar off", "status bar on"),
            (Action::ToggleMotion, "motion reduced", "motion full"),
        ];
        for (action, toast, _) in toggles {
            assert!(s.run_action(action, &mut tx));
            assert_eq!(s.toast.as_ref().unwrap().text, toast);
        }
        let c = s.chrome;
        assert!(c.slim && !c.command_bar && !c.status_rail && c.reduced_motion);
        // None of it touches what the terminals show.
        assert!(!s.active_pane().unwrap().view.handles().is_empty());

        for (action, _, toast) in toggles {
            assert!(s.run_action(action, &mut tx));
            assert_eq!(s.toast.as_ref().unwrap().text, toast);
        }
        assert_eq!(s.chrome, theme::Chrome::COMFORTABLE);
    }

    #[test]
    fn hidden_panes_sync_when_shown_and_still_ring() {
        let mut s = State::demo_workspaces();
        let mut tx = Tx::default();
        poll(&mut s, 0.05, &mut tx);
        let hidden = |s: &State| {
            let pane = s.workspaces[2].panes.values().next().unwrap();
            (pane.view.handles().is_empty(), pane.view.bell)
        };
        // A workspace that isn't on screen costs no rows, but its bell is noticed.
        assert_eq!(hidden(&s), (true, false));
        s.workspaces[2]
            .panes
            .values()
            .next()
            .unwrap()
            .shared
            .feed(b"\x07");
        poll(&mut s, 0.1, &mut tx);
        assert_eq!(hidden(&s), (true, true));
        // Showing it brings it up to date in the same commit, before the next poll.
        s.select_workspace(2);
        s.commit_layout(&mut tx);
        assert!(!hidden(&s).0);
    }

    #[test]
    fn live_output_syncs_at_once_then_at_most_once_per_interval() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        poll(&mut s, 0.05, &mut tx);
        let id = s.ws().unwrap().active.unwrap();
        let shared = PaneShared::mock_live(24, 80);
        s.pane_mut(id).unwrap().shared = Arc::clone(&shared);

        shared.feed(b"one");
        assert_eq!(s.sync_paced(1.0), (true, None));
        // More output in the same frame is held, stays dirty and says when to come back.
        shared.feed(b"two");
        let (changed, wait) = s.sync_paced(1.002);
        assert!(!changed && shared.is_dirty());
        assert!((wait.unwrap() - 0.006).abs() < 1e-9);
        assert_eq!(s.sync_paced(1.0085), (true, None));
        assert!(!shared.is_dirty());
        // With nothing new there is nothing to wait for.
        assert_eq!(s.sync_paced(1.009), (false, None));
        // After a pause, output such as a typed character's echo shows at once.
        shared.feed(b"x");
        assert_eq!(s.sync_paced(2.0), (true, None));
    }

    #[test]
    fn closing_a_workspace_keeps_the_active_one_and_the_last_one() {
        let mut s = State::demo_workspaces();
        s.select_workspace(2);
        let id = s.ws().unwrap().id;
        s.close_workspace(0);
        assert_eq!(s.ws().unwrap().id, id);
        s.close_workspace(1);
        assert_eq!((s.workspaces.len(), s.active_ws), (1, 0));
        s.close_workspace(0);
        assert_eq!(s.workspaces.len(), 1);
    }

    #[test]
    fn quake_console_toggles_and_routes_keys() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        poll(&mut s, 0.05, &mut tx);
        let tile_id = s.ws().unwrap().active.unwrap();
        assert!(s.quake.is_none());
        assert!(!s.quake_open);
        assert_eq!(s.active_pane().unwrap().id, tile_id);

        // Opening lazily spawns the reserved quake pane and routes the active pane to it.
        assert!(s.run_action(Action::ToggleQuake, &mut tx));
        assert!(s.quake_open);
        assert_eq!(s.quake.as_ref().unwrap().id, QUAKE_ID);
        assert_eq!(s.active_pane().unwrap().id, QUAKE_ID);
        // The tile workspace keeps its own focus untouched.
        assert_eq!(s.ws().unwrap().active, Some(tile_id));

        // Keys go to the quake pane, not the tile underneath.
        let h = key(Key::Text("h".into()), Mods::NONE);
        assert!(on_key_capture(&mut s, &h, &mut tx));
        assert_eq!(s.quake.as_ref().unwrap().shared.written(), b"h");
        assert!(s.ws().unwrap().panes[&tile_id].shared.written().is_empty());

        // Escape retracts the console without writing to the shell.
        let esc = key(Key::Escape, Mods::NONE);
        assert!(on_key_capture(&mut s, &esc, &mut tx));
        assert!(!s.quake_open);
        assert_eq!(s.active_pane().unwrap().id, tile_id);
        assert_eq!(s.quake.as_ref().unwrap().shared.written(), b"h");

        // Ctrl+` reopens the same pane (no respawn) and toggles it closed again.
        let ctrl_tick = key(
            Key::Command('`'),
            Mods {
                ctrl: true,
                ..Mods::NONE
            },
        );
        assert!(on_key_capture(&mut s, &ctrl_tick, &mut tx));
        assert!(s.quake_open);
        assert_eq!(s.quake.as_ref().unwrap().shared.written(), b"h");
        assert!(on_key_capture(&mut s, &ctrl_tick, &mut tx));
        assert!(!s.quake_open);
        assert_eq!(s.active_pane().unwrap().id, tile_id);

        // The global-shortcut handler toggles it too.
        on_quake_shortcut(&mut s, &mut tx);
        assert!(s.quake_open);
        on_quake_shortcut(&mut s, &mut tx);
        assert!(!s.quake_open);
    }

    #[test]
    fn zoom_clears_on_split_and_close() {
        let mut s = State::demo_showcase();
        s.toggle_zoom();
        assert_eq!(s.ws().unwrap().zoomed, s.ws().unwrap().active);
        s.split_active(SplitDir::Right);
        assert!(s.ws().unwrap().zoomed.is_none());
        assert_eq!(s.ws().unwrap().tree.leaf_count(), 4);
        s.toggle_zoom();
        s.drop_active();
        assert!(s.ws().unwrap().zoomed.is_none());
        assert_eq!(s.ws().unwrap().tree.leaf_count(), 3);
    }

    #[test]
    fn closing_last_pane_in_only_workspace_keeps_it() {
        let mut s = State::base(false);
        let ws = s.add_workspace("only");
        let (p, l) = s.make_pane(
            ws,
            10,
            40,
            PaneKind::Mock {
                shell: "sh",
                cwd: "~",
                content: "",
            },
        );
        s.attach_first(ws, p, l);
        s.drop_active();
        assert_eq!(s.workspaces.len(), 1);
        assert_eq!(s.ws().unwrap().tree.leaf_count(), 1);
    }

    #[test]
    fn directional_focus_picks_geometric_neighbor() {
        // 2x2 grid rects: A top-left, B top-right, C bottom-left, D bottom-right.
        let a = [0.0, 0.0, 100.0, 100.0];
        let b = [106.0, 0.0, 100.0, 100.0];
        let c = [0.0, 106.0, 100.0, 100.0];
        let d = [106.0, 106.0, 100.0, 100.0];
        let cands = [(PaneId(2), b), (PaneId(3), c), (PaneId(4), d)];
        assert_eq!(directional_target(a, &cands, 1, 0), Some(PaneId(2)));
        assert_eq!(directional_target(a, &cands, 0, 1), Some(PaneId(3)));
        assert_eq!(directional_target(a, &cands, -1, 0), None);
        let cands2 = [(PaneId(1), a), (PaneId(3), c), (PaneId(4), d)];
        assert_eq!(directional_target(b, &cands2, -1, 0), Some(PaneId(1)));
        assert_eq!(directional_target(b, &cands2, 0, 1), Some(PaneId(4)));
    }

    #[test]
    fn workspaces_cycle_and_select() {
        let mut s = State::demo_workspaces();
        assert_eq!(s.workspaces.len(), 3);
        assert_eq!(s.active_ws, 0);
        s.cycle_workspace(1);
        assert_eq!(s.active_ws, 1);
        s.cycle_workspace(-1);
        assert_eq!(s.active_ws, 0);
        s.cycle_workspace(-1);
        assert_eq!(s.active_ws, 2);
        s.select_workspace(1);
        assert_eq!(s.active_ws, 1);
    }

    #[test]
    fn find_opens_types_jumps_wraps_and_closes() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        let ctrl_shift_f = key(
            Key::Command('f'),
            Mods {
                cmd: true,
                ctrl: true,
                shift: true,
                ..Mods::NONE
            },
        );
        assert!(on_key_capture(&mut s, &ctrl_shift_f, &mut tx));
        let pane_id = s.find.expect("find bar opened");
        assert_eq!(pane_id, s.active_pane().unwrap().id);
        assert!(s.active_pane().unwrap().view.find_matches.is_empty());

        // Plain typing is not captured; it must reach the focused text field.
        let typed = key(Key::Text("h".into()), Mods::NONE);
        assert!(!on_key_capture(&mut s, &typed, &mut tx));

        // The field commits text into find_query and its on_input_change rescans.
        s.find_query = TextEdit::new("halo");
        assert!(s.recompute_find());
        let count = s.active_pane().unwrap().view.find_matches.len();
        assert!(
            count >= 5,
            "expected halo matches in the showcase, got {count}"
        );
        assert_eq!(s.active_pane().unwrap().view.find_active, Some(0));
        // Re-running with unchanged query/matches is a no-op.
        assert!(!s.recompute_find());

        // Enter → next, Shift+Enter → previous (wraps), and all are consumed.
        let enter = key(Key::Enter, Mods::NONE);
        assert!(on_key_capture(&mut s, &enter, &mut tx));
        assert_eq!(s.active_pane().unwrap().view.find_active, Some(1));
        let shift_enter = key(
            Key::Enter,
            Mods {
                shift: true,
                ..Mods::NONE
            },
        );
        assert!(on_key_capture(&mut s, &shift_enter, &mut tx));
        assert_eq!(s.active_pane().unwrap().view.find_active, Some(0));
        assert!(on_key_capture(&mut s, &shift_enter, &mut tx));
        assert_eq!(s.active_pane().unwrap().view.find_active, Some(count - 1));

        // No matches → counter state is empty, jumps are no-ops.
        s.find_query = TextEdit::new("no-such-token-xyz");
        assert!(s.recompute_find());
        assert!(s.active_pane().unwrap().view.find_matches.is_empty());
        assert_eq!(s.active_pane().unwrap().view.find_active, None);
        assert!(on_key_capture(&mut s, &enter, &mut tx));

        // Escape closes the bar and clears highlights on the pane.
        s.find_query = TextEdit::new("halo");
        assert!(s.recompute_find());
        let esc = key(Key::Escape, Mods::NONE);
        assert!(on_key_capture(&mut s, &esc, &mut tx));
        assert!(s.find.is_none());
        let pane = s.active_pane().unwrap();
        assert!(pane.view.find_matches.is_empty());
        assert_eq!(pane.view.find_active, None);
    }

    #[test]
    fn find_closes_when_searched_pane_or_workspace_changes() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        s.open_find(&mut tx);
        assert!(s.find.is_some());
        s.cycle_workspace(1);
        assert!(s.find.is_none());
        assert!(s.active_pane().unwrap().view.find_matches.is_empty());

        s.open_find(&mut tx);
        assert!(s.find.is_some());
        s.drop_active();
        assert!(s.find.is_none());
    }

    fn sync_active(s: &mut State) {
        let style = s.term_style;
        if let Some(pane) = s.active_pane_mut() {
            pane.view.sync_if_dirty(&pane.shared, style);
        }
    }

    pub(super) fn drag_at(phase: rune::Phase, x: f32, y: f32, shift: bool) -> rune::Drag {
        rune::Drag {
            phase,
            x,
            y,
            w: 800.0,
            h: 600.0,
            start_x: x,
            start_y: y,
            dx: 0.0,
            dy: 0.0,
            data: 0.0,
            data_xy: [0.0; 2],
            data_rect: [0.0; 4],
            clicks: 1,
            cancelled: false,
            escaped: false,
            rtl: false,
            touch: false,
            window: [0.0; 2],
            screen: None,
            edge: None,
            press_mods: Mods {
                shift,
                ..Mods::NONE
            },
            velocity: [0.0; 2],
            time: 0.0,
            frame_id: 0,
            telemetry: Default::default(),
        }
    }

    #[test]
    fn mouse_reporting_forwards_drag_and_shift_bypasses_to_selection() {
        use rune::Phase;
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        let pane_id = s.active_pane().unwrap().id;
        {
            let pane = s.active_pane_mut().unwrap();
            pane.shared.feed(b"\x1b[?1002h\x1b[?1006h");
        }
        sync_active(&mut s);
        assert_eq!(
            s.active_pane().unwrap().view.meta.mouse_mode,
            MouseProtocolMode::ButtonMotion
        );
        // Plain drag: press at cell (3,2), move to (5,2), release there → SGR bytes, no selection.
        let mut down = drag_at(Phase::Down, 8.1 * 3.0 + 1.0, 19.0 * 2.0 + 1.0, false);
        s.terminal_drag(pane_id, &mut down, &mut tx);
        let mut mv = drag_at(Phase::Move, 8.1 * 5.0 + 1.0, 19.0 * 2.0 + 1.0, false);
        s.terminal_drag(pane_id, &mut mv, &mut tx);
        // Motion within the same cell is deduped.
        s.terminal_drag(pane_id, &mut mv, &mut tx);
        let mut up = drag_at(Phase::Up, 8.1 * 5.0 + 1.0, 19.0 * 2.0 + 1.0, false);
        s.terminal_drag(pane_id, &mut up, &mut tx);
        assert!(s.active_pane().unwrap().view.selection.is_none());
        let written = s.active_pane().unwrap().shared.written();
        assert_eq!(written, b"\x1b[<0;4;3M\x1b[<32;6;3M\x1b[<0;6;3m".to_vec());
        // Shift+drag bypasses reporting and selects text locally.
        s.active_pane().unwrap().shared.clear_written();
        let mut sd = drag_at(Phase::Down, 8.1 + 1.0, 19.0 * 2.0 + 1.0, true);
        s.terminal_drag(pane_id, &mut sd, &mut tx);
        assert!(s.active_pane().unwrap().view.selection.is_some());
        assert!(s.active_pane().unwrap().shared.written().is_empty());
    }

    #[test]
    fn mouse_wheel_forwards_when_reporting_and_scrolls_otherwise() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        let pane_id = s.active_pane().unwrap().id;
        // Push enough lines to create scrollback.
        let mut flood = String::new();
        for i in 0..80 {
            flood.push_str(&format!("flood line {i}\r\n"));
        }
        {
            let pane = s.active_pane_mut().unwrap();
            pane.shared.feed(flood.as_bytes());
        }
        sync_active(&mut s);
        // No mouse reporting: the wheel scrolls the local scrollback.
        let wheel_up = rune::WheelEvent::new(0.0, 32.0).ticks(Some(1.0));
        assert!(s.terminal_wheel(pane_id, wheel_up, &mut tx));
        sync_active(&mut s);
        assert!(s.active_pane().unwrap().view.meta.scrollback > 0);
        assert!(s.active_pane().unwrap().shared.written().is_empty());
        // Enable SGR mouse reporting: the wheel now goes to the application as buttons 64/65.
        {
            let pane = s.active_pane_mut().unwrap();
            pane.shared.feed(b"\x1b[?1000h\x1b[?1006h");
        }
        sync_active(&mut s);
        let before = s.active_pane().unwrap().view.meta.scrollback;
        assert!(s.terminal_wheel(pane_id, wheel_up, &mut tx));
        assert_eq!(
            s.active_pane().unwrap().shared.written(),
            b"\x1b[<64;1;1M".to_vec()
        );
        s.active_pane().unwrap().shared.clear_written();
        let wheel_down = rune::WheelEvent::new(0.0, -32.0).ticks(Some(-1.0));
        assert!(s.terminal_wheel(pane_id, wheel_down, &mut tx));
        assert_eq!(
            s.active_pane().unwrap().shared.written(),
            b"\x1b[<65;1;1M".to_vec()
        );
        // Forwarded wheel does not move the local scroll position.
        sync_active(&mut s);
        assert_eq!(s.active_pane().unwrap().view.meta.scrollback, before);
        // Shift+wheel bypasses reporting and scrolls locally again.
        s.active_pane().unwrap().shared.clear_written();
        let shift_wheel = rune::WheelEvent::new(0.0, 32.0)
            .ticks(Some(1.0))
            .mods(Mods {
                shift: true,
                ..Mods::NONE
            });
        assert!(s.terminal_wheel(pane_id, shift_wheel, &mut tx));
        assert!(s.active_pane().unwrap().shared.written().is_empty());
        sync_active(&mut s);
        assert!(s.active_pane().unwrap().view.meta.scrollback > before);
    }

    #[test]
    fn the_address_shown_is_the_one_that_opens() {
        let mut s = State::demo_quad();
        let tx = &mut Tx::default();
        let id = s.active_pane().unwrap().id;
        let print = |s: &mut State, text: &str| {
            s.active_pane().unwrap().shared.feed(text.as_bytes());
            sync_active(s);
        };
        print(&mut s, "\x1b[2J\x1b[5;1Hhttps://good.test/a");
        let (x, y) = (s.cell_w * 3.5, s.cell_h * 4.5);
        assert!(s.update_hover_link(id, x, y, tx));
        assert_eq!(s.hovered_url(), Some("https://good.test/a"));
        // The pointer stays, and the program puts another link there and the old one elsewhere.
        print(
            &mut s,
            "\x1b[1;1Hhttps://good.test/a\x1b[5;1H\x1b]8;;https://evil.test/\x07https://good.test/a\x1b]8;;\x07",
        );
        assert_eq!(s.hovered_url(), Some("https://evil.test/"));
        assert_eq!(s.hovered_url(), s.link_at(id, x, y).as_deref());
        // Nothing takes the place of that, and it is there without a status bar too.
        s.set_toast("ctrl+click to open https://good.test/a");
        s.chrome.status_rail = false;
        assert!(crate::ui::footer::overlay(&s, 1280.0).is_some());
        assert!(crate::ui::footer::says(&s).contains("evil.test"));
        print(&mut s, "\x1b[2J");
        assert_eq!(s.hovered_url(), None);
        assert!(crate::ui::footer::says(&s).contains("good.test"));
    }

    #[test]
    fn a_toast_is_one_short_line() {
        let mut s = State::demo_quad();
        s.set_toast(format!("a\nb\u{202e}{}", "é".repeat(5000)));
        let text = &s.toast.as_ref().unwrap().text;
        assert!(text.starts_with("a·b·é") && text.chars().count() == 400);
    }

    #[test]
    fn bell_sets_pane_flag_and_clears_on_focus_or_typing() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        let style = s.term_style;
        let third = s.ws().unwrap().tree.pane_ids()[2];
        {
            let w = s.ws_mut().unwrap();
            let p = w.panes.get_mut(&third).unwrap();
            p.shared.feed(b"\x07");
            p.view.sync_if_dirty(&p.shared, style);
            assert!(p.view.bell);
            assert_eq!(p.view.meta.bells, 1);
        }
        // Focusing the pane acknowledges its bell.
        s.focus_pane(third);
        assert!(!s.ws().unwrap().panes[&third].view.bell);
        // A bell in the active pane clears when a key reaches the terminal.
        {
            let pane = s.active_pane_mut().unwrap();
            pane.shared.feed(b"\x07");
            pane.view.sync_if_dirty(&pane.shared, style);
            assert!(pane.view.bell);
        }
        let key_a = key(Key::Text("a".into()), Mods::NONE);
        assert!(on_key_capture(&mut s, &key_a, &mut tx));
        assert!(!s.active_pane().unwrap().view.bell);
        assert_eq!(s.active_pane().unwrap().shared.written(), b"a".to_vec());
    }

    #[test]
    fn link_hover_and_ctrl_click_open_url() {
        use rune::Phase;
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        sync_active(&mut s);
        let pane_id = s.active_pane().unwrap().id;
        let link = s
            .active_pane()
            .unwrap()
            .view
            .links
            .iter()
            .find(|l| l.url.contains("github.com"))
            .cloned()
            .expect("docs link detected in the showcase");
        assert_eq!(link.url, "https://github.com/anomalyco/rune");
        // Hover over a link cell sets hover_link; moving off clears it; same cell is a no-op.
        let x = (link.col as f32 + 2.0) * s.cell_w + 1.0;
        let y = (link.row as f32 + 0.5) * s.cell_h;
        assert!(s.update_hover_link(pane_id, x, y, &mut tx));
        assert_eq!(s.hovered_link(), Some(&link));
        assert_eq!(
            s.link_at(pane_id, x, y).as_deref(),
            Some("https://github.com/anomalyco/rune")
        );
        assert!(!s.update_hover_link(pane_id, x, y, &mut tx));
        assert!(s.update_hover_link(pane_id, 1.0, 1.0, &mut tx));
        assert_eq!(s.hover_link, None);
        assert!(s.link_at(pane_id, 1.0, 1.0).is_none());

        // Ctrl+Click on the link opens it (toast) without selecting or writing to the PTY.
        let mut down = drag_at(Phase::Down, x, y, false);
        down.press_mods = Mods {
            ctrl: true,
            cmd: true,
            ..Mods::NONE
        };
        s.terminal_drag(pane_id, &mut down, &mut tx);
        let toast = s
            .toast
            .as_ref()
            .expect("toast after opening link")
            .text
            .clone();
        assert_eq!(toast, "opened https://github.com/anomalyco/rune");
        assert!(s.active_pane().unwrap().view.selection.is_none());
        // The rest of that gesture is swallowed.
        let mut up = drag_at(Phase::Up, x, y, false);
        s.terminal_drag(pane_id, &mut up, &mut tx);
        assert!(s.active_pane().unwrap().shared.written().is_empty());

        // A plain drag on the link selects text instead of opening it.
        s.toast = None;
        let mut plain = drag_at(Phase::Down, x, y, false);
        s.terminal_drag(pane_id, &mut plain, &mut tx);
        assert!(s.toast.is_none());
        assert!(s.active_pane().unwrap().view.selection.is_some());
    }

    #[test]
    fn ime_preedit_shows_at_cursor_and_commits_utf8() {
        use rune::Ime;
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        assert!(on_ime(&mut s, &Ime::Enabled, &mut tx));
        assert!(on_ime(
            &mut s,
            &Ime::Preedit("にほ".into(), Some((6, 6)), Vec::new()),
            &mut tx
        ));
        assert_eq!(s.ime_preedit, "にほ");
        // Keys belong to the input method while composing (not captured, not sent to the PTY).
        let key_a = key(Key::Text("a".into()), Mods::NONE);
        assert!(!on_key_capture(&mut s, &key_a, &mut tx));
        assert!(s.active_pane().unwrap().shared.written().is_empty());
        // Commit writes UTF-8 to the PTY and ends the composition.
        assert!(on_ime(&mut s, &Ime::Commit("日本".into()), &mut tx));
        assert!(s.ime_preedit.is_empty());
        assert_eq!(
            s.active_pane().unwrap().shared.written(),
            "日本".as_bytes().to_vec()
        );
        // Disabled clears a lingering preedit.
        assert!(on_ime(
            &mut s,
            &Ime::Preedit("x".into(), None, Vec::new()),
            &mut tx
        ));
        assert!(on_ime(&mut s, &Ime::Disabled, &mut tx));
        assert!(s.ime_preedit.is_empty());
        // A focused text field (find bar) owns IME; the terminal hook declines.
        assert!(on_ime(
            &mut s,
            &Ime::Preedit("y".into(), None, Vec::new()),
            &mut tx
        ));
        s.open_find(&mut tx);
        assert!(
            s.ime_preedit.is_empty(),
            "opening find clears the composition"
        );
        assert!(!on_ime(&mut s, &Ime::Commit("z".into()), &mut tx));
        assert_eq!(
            s.active_pane().unwrap().shared.written(),
            "日本".as_bytes().to_vec()
        );
        // Focusing another pane ends a lingering composition.
        let _ = s.close_find();
        assert!(on_ime(
            &mut s,
            &Ime::Preedit("q".into(), None, Vec::new()),
            &mut tx
        ));
        let third = s.ws().unwrap().tree.pane_ids()[2];
        s.focus_pane(third);
        assert!(s.ime_preedit.is_empty());
    }

    #[test]
    fn poll_delivers_osc52_clipboard_write() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        if let Some(pane) = s.active_pane() {
            pane.shared.feed(b"\x1b]52;c;aGVsbG8=\x07");
        }
        assert!(poll(&mut s, 0.1, &mut tx));
        let toast = s.toast.as_ref().expect("OSC 52 toast").text.clone();
        assert_eq!(toast, "a program copied 5 chars: hello");
        // The pending write is consumed once.
        assert!(s.active_pane().unwrap().shared.take_clipboard().is_none());
    }

    #[test]
    fn alt_arrows_jump_between_prompt_marks() {
        let mut s = State::demo_showcase();
        // Shell integration marks: three prompts, then enough output to push them into
        // scrollback (OSC 133 emitted the way an integrated shell would).
        if let Some(pane) = s.active_pane() {
            for cmd in ["one", "two", "three"] {
                pane.shared.feed(
                    format!(
                        "\x1b]133;A\x07$ \x1b]133;B\x07{cmd}\r\nout for {cmd}\r\n\x1b]133;D\x07"
                    )
                    .as_bytes(),
                );
            }
            for i in 0..60 {
                pane.shared
                    .feed(format!("output line {i:03}\r\n").as_bytes());
            }
        }
        let style = s.term_style;
        if let Some(pane) = s.active_pane_mut() {
            pane.view.sync_if_dirty(&pane.shared, style);
        }
        let prompts: Vec<usize> = s.active_pane().unwrap().shared.prompts();
        assert_eq!(prompts.len(), 3);
        assert!(prompts.windows(2).all(|w| w[0] < w[1]));

        // Alt+Up jumps to the newest mark above the live view and scrolls it into view.
        assert!(s.jump_prompt(true));
        assert_eq!(s.toast.as_ref().unwrap().text, "prompt 3/3");
        let scrolled = s
            .active_pane()
            .unwrap()
            .shared
            .with_parser(|p| p.screen().scrollback());
        assert!(scrolled > 0, "viewport should scroll into scrollback");

        // Alt+Up again steps to the older mark; Alt+Down steps back; Alt+Down wraps oldest.
        assert!(s.jump_prompt(true));
        assert_eq!(s.toast.as_ref().unwrap().text, "prompt 2/3");
        assert!(s.jump_prompt(false));
        assert_eq!(s.toast.as_ref().unwrap().text, "prompt 3/3");
        assert!(s.jump_prompt(false));
        assert_eq!(s.toast.as_ref().unwrap().text, "prompt 1/3");

        // A pane without marks leaves the jump a no-op (the key falls through to the shell).
        let third = s.ws().unwrap().tree.pane_ids()[2];
        s.focus_pane(third);
        assert!(!s.jump_prompt(true));
    }

    #[test]
    fn kitty_keyboard_query_reply_goes_to_the_pty() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        poll(&mut s, 0.05, &mut tx);
        let first = s.active_pane().unwrap().id;

        // The application pushes an enhancement level, then queries the active flags. `poll`
        // answers with `CSI ? flags u` written straight to the PTY (never onto the grid).
        s.active_pane().unwrap().shared.feed(b"\x1b[>9u\x1b[?u");
        assert!(poll(&mut s, 0.1, &mut tx));
        assert_eq!(s.pane(first).unwrap().view.meta.kitty_flags, 9);
        assert_eq!(s.pane(first).unwrap().shared.written(), b"\x1b[?9u");
        s.pane(first).unwrap().shared.clear_written();

        // The reply is drained: another poll writes nothing and the screen stays clean.
        poll(&mut s, 0.15, &mut tx);
        assert!(s.pane(first).unwrap().shared.written().is_empty());

        // Pop restores legacy mode; a second query reports 0.
        s.active_pane().unwrap().shared.feed(b"\x1b[<u\x1b[?u");
        poll(&mut s, 0.2, &mut tx);
        assert_eq!(s.pane(first).unwrap().view.meta.kitty_flags, 0);
        assert_eq!(s.pane(first).unwrap().shared.written(), b"\x1b[?0u");
    }

    #[test]
    fn focus_reporting_tracks_pane_and_window_focus() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        poll(&mut s, 0.05, &mut tx);
        let first = s.active_pane().unwrap().id;
        let second = s.ws().unwrap().tree.pane_ids()[1];

        // Enabling 1004 in the already-focused pane reports focus-in once.
        s.active_pane().unwrap().shared.feed(b"\x1b[?1004h");
        assert!(poll(&mut s, 0.1, &mut tx));
        assert!(s.active_pane().unwrap().view.meta.focus_reporting);
        assert_eq!(s.active_pane().unwrap().shared.written(), b"\x1b[I");
        s.active_pane().unwrap().shared.clear_written();
        poll(&mut s, 0.15, &mut tx);
        assert!(
            s.active_pane().unwrap().shared.written().is_empty(),
            "no repeated focus-in"
        );

        // A background pane that enables 1004 gets nothing until it actually gains focus.
        s.pane(second).unwrap().shared.feed(b"\x1b[?1004h");
        poll(&mut s, 0.2, &mut tx);
        assert!(s.pane(second).unwrap().shared.written().is_empty());

        // Switching focus: the old pane gets focus-out, the new one focus-in.
        s.focus_pane(second);
        poll(&mut s, 0.25, &mut tx);
        assert_eq!(s.pane(first).unwrap().shared.written(), b"\x1b[O");
        assert_eq!(s.pane(second).unwrap().shared.written(), b"\x1b[I");
        s.pane(first).unwrap().shared.clear_written();
        s.pane(second).unwrap().shared.clear_written();

        // Window deactivation reports focus-out; reactivation reports focus-in.
        assert!(!on_window_event(
            &mut s,
            &rune::WindowEvent::Focused(false),
            &mut tx
        ));
        poll(&mut s, 0.3, &mut tx);
        assert_eq!(s.pane(second).unwrap().shared.written(), b"\x1b[O");
        s.pane(second).unwrap().shared.clear_written();
        on_window_event(&mut s, &rune::WindowEvent::Focused(true), &mut tx);
        poll(&mut s, 0.35, &mut tx);
        assert_eq!(s.pane(second).unwrap().shared.written(), b"\x1b[I");
        s.pane(second).unwrap().shared.clear_written();

        // Disabling 1004 stops all reports for that pane; `first` still has it enabled and
        // receives focus-in when it regains focus.
        s.pane(second).unwrap().shared.feed(b"\x1b[?1004l");
        poll(&mut s, 0.4, &mut tx);
        s.pane(second).unwrap().shared.clear_written();
        s.focus_pane(first);
        poll(&mut s, 0.45, &mut tx);
        assert!(s.pane(second).unwrap().shared.written().is_empty());
        assert_eq!(s.pane(first).unwrap().shared.written(), b"\x1b[I");
    }

    fn ctrl(c: char) -> KeyEvent {
        let mods = Mods {
            cmd: true,
            ctrl: true,
            ..Mods::NONE
        };
        key(Key::Command(c), mods)
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn command_comma_cancels_a_pending_move_and_toggles_settings() {
        let mut s = State::demo_quad();
        let mut tx = Tx::default();
        let comma = key(
            Key::Command(','),
            Mods {
                cmd: true,
                ..Mods::NONE
            },
        );
        s.run_action(Action::MovePane, &mut tx);
        assert!(on_key_capture(&mut s, &comma, &mut tx));
        assert!(s.settings.is_some());
        assert!(!s.move_mode);
        assert!(on_key_capture(&mut s, &comma, &mut tx));
        assert!(s.settings.is_none());
    }

    #[test]
    fn moving_a_pane_ends_with_any_other_key_or_a_click() {
        let mut s = State::demo_quad();
        let mut tx = Tx::default();
        let id = s.active_pane().unwrap().id;
        for step in [0, 1, 2] {
            s.run_action(Action::MovePane, &mut tx);
            assert!(s.move_mode);
            match step {
                0 => drop(s.run_action(Action::NewWorkspace, &mut tx)),
                1 => s.focus_pane(id),
                _ => drop(on_key_capture(
                    &mut s,
                    &key(Key::Function(1), Mods::NONE),
                    &mut tx,
                )),
            }
            assert!(!s.move_mode, "{step}");
            s.help = None;
            s.select_workspace(0);
        }
    }

    #[test]
    fn the_leader_pressed_twice_reaches_the_program() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        on_key_capture(&mut s, &ctrl('b'), &mut tx);
        assert!(s.leader && s.active_pane().unwrap().shared.written().is_empty());
        on_key_capture(&mut s, &ctrl('b'), &mut tx);
        assert!(!s.leader);
        assert_eq!(s.active_pane().unwrap().shared.written(), vec![0x02]);
    }

    #[test]
    fn alt_and_up_reach_a_program_that_has_the_screen() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        let up = key(
            Key::Up,
            Mods {
                alt: true,
                ..Mods::NONE
            },
        );
        let pane = Arc::clone(&s.active_pane().unwrap().shared);
        pane.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07");
        on_key_capture(&mut s, &up, &mut tx);
        assert!(pane.written().is_empty(), "jumps to the prompt");
        pane.feed(b"\x1b[?1049h");
        on_key_capture(&mut s, &up, &mut tx);
        assert_eq!(pane.written(), b"\x1b[1;3A");
    }

    #[test]
    fn a_character_typed_with_ctrl_and_alt_reaches_a_field() {
        let mods = Mods {
            ctrl: true,
            alt: true,
            ..Mods::NONE
        };
        assert!(is_editing_chord(&key(Key::Text("@".into()), mods)));
        assert!(!is_editing_chord(&key(Key::Command('q'), mods)));
    }

    #[test]
    fn shift_and_page_up_goes_into_the_past() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        let pane = s.active_pane_mut().unwrap();
        pane.shared.feed("line\r\n".repeat(300).as_bytes());
        s.sync_visible();
        let mods = Mods {
            shift: true,
            ..Mods::NONE
        };
        let mut at = |k: Key| {
            on_key_capture(&mut s, &key(k, mods), &mut tx);
            s.sync_visible();
            s.active_pane().unwrap().view.meta.scrollback
        };
        let up = at(Key::PageUp);
        assert!(up > 0);
        assert!(at(Key::Home) > up);
        assert!(at(Key::PageDown) > up);
        assert_eq!(at(Key::End), 0);
    }

    #[test]
    fn no_scene_is_hidden_by_another() {
        let mut names: Vec<_> = SCENES.iter().map(|s| s.0).collect();
        names.sort_unstable();
        let all = names.len();
        names.dedup();
        assert_eq!(names.len(), all);
    }
}
