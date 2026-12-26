//! The directory explorer in the window: its menu, its questions, and what it asks of terminals and
//! of the system (see [`crate::block::browse`]).

use std::path::{Path, PathBuf};
use std::process::Command;

use rune::{Drag, Phase, PointerEvent, PointerPress, Tx};

use super::{Confirm, PaneKind, Renaming, State, hide_console};
use crate::block::browse::{Browse, Do, Naming};
use crate::block::{Ask, Page, browse};
use crate::terminal::Pane;
use crate::tiling::{PaneId, Side};

/// The menu of a directory explorer, open at a point in the window.
pub struct FileMenu {
    pub at: PointerPress,
    pub pane: PaneId,
    /// Over something in the folder, and not the folder.
    pub item: bool,
}

/// The browser in a pane.
pub fn browser(pane: &Pane) -> Option<&Browse> {
    match pane.block.as_ref()?.block.page()? {
        Page::Folder(b) => Some(b),
        Page::Text { .. } | Page::Write(_) | Page::Tree(_) => None,
    }
}

/// Open a file or folder with the system's own program for it, or show where it is.
pub(super) fn open_outside(path: &Path, show: bool) -> std::io::Result<()> {
    if cfg!(test) || rune::is_headless() {
        return Ok(());
    }
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let mut c = Command::new(Path::new(&windows).join("explorer.exe"));
        // Explorer reads its command line its own way: a comma ends a name without quotes, and a
        // quote in a name would end that too. No file here has one, but a list can name others.
        if path.to_string_lossy().contains('"') {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let select = if show { "/select," } else { "" };
        c.raw_arg(format!("{select}\"{}\"", path.display()));
        c
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut c = Command::new("open");
        c.args(show.then_some("-R")).arg(path);
        c
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut command = {
        let mut c = Command::new("xdg-open");
        c.arg(if show {
            path.parent().unwrap_or(path)
        } else {
            path
        });
        c
    };
    hide_console(&mut command);
    command.spawn().map(drop)
}

impl State {
    pub fn browser(&self, id: PaneId) -> Option<&Browse> {
        browser(self.pane(id)?)
    }

    /// Do something in the browser of a pane, and then what it asks for.
    pub(super) fn with_browser(
        &mut self,
        id: PaneId,
        tx: &mut Tx,
        f: impl FnOnce(&mut Browse, &mut Vec<Ask>),
    ) {
        self.with_block(id, tx, |b, asks| b.browser().map(|b| f(b, asks)).is_some());
    }

    /// A button or an item of the menu.
    pub fn browse_do(&mut self, id: PaneId, what: Do, tx: &mut Tx) {
        self.file_menu = None;
        self.focus_pane(id);
        self.with_browser(id, tx, |b, asks| b.act(what, asks));
        self.commit_layout(tx);
    }

    pub fn browse_to(&mut self, id: PaneId, folder: PathBuf, tx: &mut Tx) {
        self.focus_pane(id);
        self.with_browser(id, tx, |b, _| b.go(folder));
        self.commit_layout(tx);
    }

    /// The mouse on an item. A second click opens it.
    pub fn browse_drag(&mut self, id: PaneId, name: &str, drag: &Drag, tx: &mut Tx) {
        if drag.phase != Phase::Down {
            return;
        }
        self.focus_pane(id);
        let m = drag.press_mods;
        let (add, extend) = (m.ctrl || m.cmd, m.shift);
        let opens = drag.clicks == 2 && !add && !extend;
        self.with_browser(id, tx, |b, asks| {
            // The keys are for the list now.
            b.typing = false;
            if let Some(row) = b.row_of(name) {
                b.pick(row, extend, add);
                if opens {
                    b.act(Do::Open, asks);
                }
            }
        });
        self.commit_layout(tx);
    }

    /// A right click on an item, or beside them all.
    pub fn open_file_menu(
        &mut self,
        id: PaneId,
        name: Option<&str>,
        ev: PointerEvent,
        tx: &mut Tx,
    ) {
        self.focus_pane(id);
        self.leader = false;
        self.with_browser(id, tx, |b, _| {
            // On something that is selected, it is for all of the selection.
            if let Some(row) = name
                .filter(|n| !b.is_picked(n))
                .and_then(|name| b.row_of(name))
            {
                b.pick(row, false, false);
            }
        });
        self.file_menu = Some(FileMenu {
            at: ev.window(),
            pane: id,
            item: name.is_some(),
        });
        self.commit_layout(tx);
    }

    /// Files dropped on a browser are copied into its folder.
    pub fn drop_files(&mut self, id: PaneId, files: &[PathBuf], tx: &mut Tx) {
        self.focus_pane(id);
        let files = files.to_vec();
        self.with_browser(id, tx, |b, _| b.put(files, false));
        self.commit_layout(tx);
    }

    /// Copy what is selected in the active pane, if that is a browser.
    pub(super) fn copy_files(&mut self, tx: &mut Tx) -> bool {
        let Some(id) = self.active_pane().filter(|p| browser(p).is_some()) else {
            return false;
        };
        let id = id.id;
        self.with_browser(id, tx, |b, asks| b.act(Do::Copy, asks));
        true
    }

    /// The answer to a question for a name.
    pub(super) fn entry_named(&mut self, id: PaneId, naming: Naming, name: &str, tx: &mut Tx) {
        self.with_browser(id, tx, |b, _| b.named(naming, name));
    }

    pub(super) fn delete_files(&mut self, id: PaneId, files: Vec<PathBuf>, tx: &mut Tx) {
        self.with_browser(id, tx, |b, _| b.delete(files));
    }

    /// What the browser in pane `id` asks for.
    pub(super) fn browse_ask(&mut self, id: PaneId, ask: Ask, tx: &mut Tx) {
        match ask {
            Ask::Clip(text) => tx.copy(text),
            Ask::Name(naming, name) => self.open_name_card(Renaming::Entry(id, naming), &name, tx),
            Ask::Delete(files) => {
                let names = files.iter().filter_map(|f| f.file_name());
                let names: Vec<_> = names.map(|n| n.to_string_lossy()).collect();
                let text = names.join("\n");
                self.ask(
                    Confirm::DeleteFiles {
                        pane: id,
                        files,
                        text,
                    },
                    tx,
                );
            }
            Ask::System(path) if path.is_dir() || browse::is_no_program(&path) => {
                self.outside(&path, false);
            }
            Ask::System(path) => {
                let text = path.to_string_lossy().into_owned();
                self.ask(Confirm::OpenFile { path, text }, tx);
            }
            Ask::Reveal(path) => self.outside(&path, true),
            Ask::Terminal(folder) => {
                self.become_terminal(id, &folder.to_string_lossy());
                self.commit_layout(tx);
            }
            Ask::TerminalBeside(folder) => {
                let folder = folder.to_string_lossy().into_owned();
                let pane = self.new_pane(32, 110, PaneKind::Live(Some(&folder)));
                let new = pane.id;
                self.attach(pane, Some(id), Side::Down);
                self.focus_pane(new);
                self.commit_layout(tx);
            }
            Ask::Workspace(folder) => {
                self.workspace_at(&folder.to_string_lossy());
                self.commit_layout(tx);
            }
            _ => {}
        }
    }

    pub(super) fn outside(&mut self, path: &Path, show: bool) {
        if let Err(e) = open_outside(path, show) {
            self.set_toast(format!("can't open {}: {e}", path.display()));
        }
    }

    /// A workspace in `folder`: its preset, if that is to open by itself, or one terminal.
    pub(super) fn workspace_at(&mut self, folder: &str) {
        self.read_presets();
        let made = self
            .preset_for(folder)
            .is_some_and(|p| self.workspace_from(&p, Some(folder)).is_ok());
        if !made {
            self.new_workspace_in(Some(folder));
        }
    }

    /// Start a terminal in `folder`, in place of the block that pane `id` holds.
    fn become_terminal(&mut self, id: PaneId, folder: &str) {
        if self.find == Some(id) {
            self.close_find();
        }
        let new = self.new_pane_as(id, 32, 110, PaneKind::Live(Some(folder)));
        if let Some(pane) = self.pane_mut(id) {
            if let Some(held) = &mut pane.block {
                held.block.close();
            }
            *pane = new;
        }
        self.focus_pane(id);
    }

    /// The browser of a scene, in Halo's own folder.
    pub(super) fn demo_browse(&mut self, folder: &Path, tx: &mut Tx) {
        self.follow_folder(folder, tx);
        self.toggle_block("browse", tx);
        self.poll_blocks(tx);
        if let Some(id) = self.active_pane().map(|p| p.id) {
            self.with_browser(id, tx, |b, _| {
                for (name, add) in [("src", false), ("Cargo.toml", true), ("README.md", true)] {
                    if let Some(row) = b.row_of(name) {
                        b.pick(row, false, add);
                    }
                }
            });
        }
    }
}

/// Whether a browser of this width has places, sizes and times.
pub fn columns(width: f32) -> [bool; 3] {
    // The first frame doesn't know it yet: names come first.
    [width >= 640.0, width >= 300.0, width >= 430.0]
}

pub use browse::row_key;

#[cfg(test)]
mod tests {
    use rune::{Key, KeyEvent, Mods, TextEdit};

    use super::*;
    use crate::app::on_key_capture;
    use crate::app::tests::drag_at;
    use crate::block::project::tests::Sample;
    use crate::palette::Action;

    fn press(s: &mut State, key: Key) {
        let mods = Mods::NONE;
        on_key_capture(s, &KeyEvent { key, mods }, &mut Tx::default());
        s.poll_blocks(&mut Tx::default());
        s.poll_blocks(&mut Tx::default());
    }

    fn state(p: &Sample) -> (State, PaneId) {
        let mut s = State::demo_quad();
        let tx = &mut Tx::default();
        s.state_path = Some(p.0.join("state"));
        s.follow_folder(&p.0, tx);
        s.run_action(Action::Browse, tx);
        s.poll_blocks(tx);
        let id = s.active_pane().unwrap().id;
        assert_eq!(s.browser(id).unwrap().folder(), p.0);
        (s, id)
    }

    fn pick(s: &mut State, id: PaneId, name: &str) {
        s.with_browser(id, &mut Tx::default(), |b, _| {
            let row = b.row_of(name).unwrap();
            b.pick(row, false, false);
        });
    }

    #[test]
    fn names_are_asked_for_on_a_card() {
        let p = Sample::new("browse-app");
        let (mut s, id) = state(&p);
        press(&mut s, Key::Text("n".into()));
        assert_eq!(s.renaming, Some(Renaming::Entry(id, Naming::Folder)));
        // Longer than the name of a pane may be.
        let long = "a folder with quite a long name";
        s.rename_query = TextEdit::new(long);
        press(&mut s, Key::Enter);
        assert!(p.0.join(long).is_dir());
        assert_eq!(s.browser(id).unwrap().targets(), [p.0.join(long)]);

        press(&mut s, Key::Text("r".into()));
        assert_eq!(s.rename_query.text, long);
        press(&mut s, Key::Escape);
        assert!(p.0.join(long).is_dir());

        // Delete asks first, and no is no.
        press(&mut s, Key::Delete);
        assert!(matches!(&s.confirm, Some(Confirm::DeleteFiles { text, .. }) if text == long));
        press(&mut s, Key::Escape);
        assert!(p.0.join(long).is_dir());
    }

    /// Keys as a window has them: a character with Ctrl is a command there.
    #[test]
    fn ctrl_works_as_it_comes_from_a_window() {
        let p = Sample::new("browse-ctrl");
        let (mut s, id) = state(&p);
        let ctrl = |s: &mut State, c| {
            let mods = Mods {
                cmd: true,
                ..Mods::NONE
            };
            let key = Key::Command(c);
            on_key_capture(s, &KeyEvent { key, mods }, &mut Tx::default())
        };
        assert!(ctrl(&mut s, 'a'));
        assert!(s.browser(id).unwrap().targets().len() > 1);
        assert!(ctrl(&mut s, 'f'));
        assert!(s.browser(id).unwrap().typing && s.writes_in(id));
        // Now they are for the field, and so is what is typed.
        assert!(!ctrl(&mut s, 'v') && !ctrl(&mut s, 'x'));
        let mods = Mods::NONE;
        let key = Key::Text("n".into());
        assert!(!on_key_capture(
            &mut s,
            &KeyEvent { key, mods },
            &mut Tx::default()
        ));
        *s.write_field(id).unwrap() = TextEdit::new("readme");
        s.written(id, &mut Tx::default());
        assert_eq!(s.browser(id).unwrap().targets(), [p.0.join("README.md")]);
        press(&mut s, Key::Escape);
        assert!(s.writing().is_none() && s.browser(id).is_some());
        // A press on the field starts it as well, and one on the list ends it.
        s.write_focus(id, true, &mut Tx::default());
        assert!(s.writes_in(id));
        let down = Drag {
            clicks: 1,
            ..drag_at(Phase::Down, 1.0, 1.0, false)
        };
        s.browse_drag(id, "README.md", &down, &mut Tx::default());
        assert!(!s.writes_in(id));
    }

    #[test]
    fn terminals_and_workspaces_open_in_a_folder() {
        let p = Sample::new("browse-open");
        let (mut s, id) = state(&p);
        let src = p.0.join("src");
        pick(&mut s, id, "src");
        // In a block of its own, below this one.
        let before = s.ws().unwrap().panes.len();
        press(&mut s, Key::Text("T".into()));
        let pane = s.active_pane().unwrap();
        assert!(pane.id != id && pane.block.is_none());
        assert_eq!(Path::new(&pane.cwd), src);
        assert_eq!(s.ws().unwrap().panes.len(), before + 1);
        assert!(s.browser(id).is_some());

        s.focus_pane(id);
        let count = s.workspaces.len();
        press(&mut s, Key::Text("w".into()));
        assert_eq!(s.workspaces.len(), count + 1);
        assert_eq!(Path::new(&s.active_pane().unwrap().cwd), src);
    }

    #[test]
    fn a_terminal_takes_the_place_of_the_explorer() {
        let p = Sample::new("browse-here");
        let (mut s, id) = state(&p);
        let order = s.ws().unwrap().tree.pane_ids();
        pick(&mut s, id, "src");
        press(&mut s, Key::Text("t".into()));
        let pane = s.active_pane().unwrap();
        assert!(pane.id == id && pane.block.is_none());
        assert_eq!(Path::new(&pane.cwd), p.0.join("src"));
        assert_eq!(s.ws().unwrap().tree.pane_ids(), order);
        // The next explorer is a new one.
        s.run_action(Action::Browse, &mut Tx::default());
        assert_ne!(s.active_pane().unwrap().id, id);
        assert_eq!(s.ws().unwrap().panes.len(), order.len() + 1);
    }

    #[test]
    fn the_mouse_selects_opens_and_has_a_menu() {
        let p = Sample::new("browse-mouse");
        let (mut s, id) = state(&p);
        let tx = &mut Tx::default();
        let click = |clicks| Drag {
            clicks,
            ..drag_at(Phase::Down, 1.0, 1.0, false)
        };
        s.browse_drag(id, "src", &click(1), tx);
        assert_eq!(s.browser(id).unwrap().targets(), [p.0.join("src")]);
        s.open_file_menu(id, Some("README.md"), PointerEvent::default(), tx);
        assert!(s.file_menu.as_ref().unwrap().item);
        assert_eq!(s.browser(id).unwrap().targets(), [p.0.join("README.md")]);
        s.browse_do(id, Do::Copy, tx);
        assert!(s.file_menu.is_none());
        s.browse_drag(id, "src", &click(2), tx);
        s.poll_blocks(tx);
        assert_eq!(s.browser(id).unwrap().folder(), p.0.join("src"));
        // Dropped files are copied in, and the first one stays.
        s.drop_files(id, &[p.0.join("README.md")], tx);
        s.poll_blocks(tx);
        assert!(p.0.join("src").join("README.md").is_file() && p.0.join("README.md").is_file());

        // It is there again after a restart, in the same folder.
        let saved = s.to_session().unwrap();
        let mut again = State::demo_quad();
        assert!(again.restore_session(&saved));
        again.open_waiting();
        let kept = again
            .all_panes()
            .find_map(|p| browser(p).map(|b| b.folder().to_path_buf()));
        assert_eq!(kept, Some(p.0.join("src")));
    }

    #[test]
    fn a_file_that_could_be_a_program_is_opened_only_after_a_question() {
        let mut s = State::demo_quad();
        let tx = &mut Tx::default();
        let id = s.active_pane().unwrap().id;
        for name in ["photo\u{202e}gnp.exe", "a.bat", "a.lnk", "a", "a.txt."] {
            s.browse_ask(id, Ask::System(PathBuf::from(name)), tx);
            assert!(
                matches!(&s.confirm, Some(Confirm::OpenFile { .. })),
                "{name}"
            );
            s.confirm_no(tx);
        }
        for name in ["a.png", "a.PDF", "a.txt"] {
            s.browse_ask(id, Ask::System(PathBuf::from(name)), tx);
            assert!(s.confirm.is_none(), "{name}");
        }
        s.browse_ask(id, Ask::System(std::env::temp_dir()), tx);
        assert!(s.confirm.is_none());
    }
}
