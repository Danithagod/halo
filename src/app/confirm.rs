//! Questions Halo asks before doing something that can't be taken back.

use std::time::{Duration, Instant};

use rune::Tx;

use super::{QUAKE_ID, State, WorkspaceId};
use crate::block::repo::Worktree;
use crate::plain::shown;
use crate::terminal::Pane;
use crate::terminal::input::encode_paste;
use crate::terminal::osc;
use crate::terminal::paste::{self, Risk};
use crate::tiling::PaneId;

/// How long a question is on screen before Enter answers it. Tests don't wait, except the one
/// about this.
const TO_READ: Duration = Duration::from_millis(if cfg!(test) { 0 } else { 500 });

/// The question on screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Confirm {
    /// Paste `text` into `pane`.
    Paste {
        pane: PaneId,
        text: String,
        risk: Risk,
    },
    /// Let a program replace the clipboard with `text`.
    Clipboard { pane: PaneId, text: String },
    /// Close something while `running` goes on in it, one command to a line.
    Close { what: Closing, running: String },
    /// Make a worktree and run `command` in it, beside a pane.
    Worktree {
        place: Worktree,
        text: String,
        command: String,
        beside: PaneId,
    },
    /// Delete a workspace preset.
    DeletePreset {
        file: std::path::PathBuf,
        name: String,
        text: String,
    },
    /// Move files to the recycle bin.
    DeleteFiles {
        pane: PaneId,
        files: Vec<std::path::PathBuf>,
        text: String,
    },
    /// Open a file that could be a program with whatever the system has for it.
    OpenFile {
        path: std::path::PathBuf,
        text: String,
    },
    /// Stop the shells of a host that this version can't talk to.
    OldHost { text: String },
}

/// Something that can be closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    Pane(PaneId),
    /// The shell of a pane, for a new one in its place.
    Restart(PaneId),
    /// A workspace, by id.
    Workspace(WorkspaceId),
    /// The window, and what only runs in it.
    App,
    /// The window and everything in the background host.
    Everything,
}

impl Confirm {
    pub fn title(&self) -> String {
        match self {
            Confirm::Paste {
                risk: Risk::Lines(1),
                ..
            } => "Paste and run this line?".into(),
            Confirm::Paste {
                risk: Risk::Lines(n),
                ..
            } => format!("Paste {n} lines?"),
            Confirm::Paste {
                risk: Risk::Large(n),
                ..
            } => format!("Paste {n} characters?"),
            Confirm::Paste {
                risk: Risk::Hidden, ..
            } => "Paste text with hidden characters?".into(),
            Confirm::Clipboard { .. } => "Let a program set the clipboard?".into(),
            Confirm::Close {
                what: Closing::Pane(_),
                ..
            } => "Close this pane?".into(),
            Confirm::Close {
                what: Closing::Restart(_),
                ..
            } => "Restart this pane?".into(),
            Confirm::Close {
                what: Closing::Workspace(_),
                ..
            } => "Close this workspace?".into(),
            Confirm::Close {
                what: Closing::App, ..
            } => "Quit Halo?".into(),
            Confirm::Close {
                what: Closing::Everything,
                ..
            } => "Quit and stop everything?".into(),
            Confirm::DeletePreset { name, .. } => format!("Delete the preset {name}?"),
            Confirm::DeleteFiles { files, .. } if files.len() == 1 => {
                "Are you sure you want to delete this?".into()
            }
            Confirm::DeleteFiles { files, .. } => {
                format!("Are you sure you want to delete these {}?", files.len())
            }
            Confirm::OldHost { .. } => "Stop what another version of Halo runs?".into(),
            Confirm::OpenFile { .. } => "Open this file outside Halo?".into(),
            Confirm::Worktree { command, .. } => {
                format!("Start {} in a new worktree?", osc::command_label(command))
            }
        }
    }

    pub fn body(&self) -> &'static str {
        match self {
            Confirm::Paste {
                risk: Risk::Lines(_),
                ..
            } => "This program runs each line as soon as it arrives.",
            Confirm::Paste {
                risk: Risk::Large(_),
                ..
            } => "This is a large paste.",
            Confirm::Paste {
                risk: Risk::Hidden, ..
            } => "Some of it can't be seen, or shows in another order. The marks are where.",
            Confirm::Clipboard { .. } => "It would replace what you last copied.",
            Confirm::Close {
                what: Closing::App | Closing::Everything | Closing::Restart(_),
                ..
            } => "This would stop what is running.",
            Confirm::DeletePreset { .. } => {
                "Its file is deleted. Workspaces made from it stay as they are."
            }
            Confirm::DeleteFiles { .. } => "It goes to the recycle bin.",
            Confirm::OpenFile { .. } => "If it is a program or a script, this runs it.",
            Confirm::OldHost { .. } => {
                "It runs in the background, and this version can't show it. \
                 Until it stops, programs started here end with the window."
            }
            Confirm::Close { .. } => {
                "Something is running. It stops too, unless you reopen this within 30 seconds."
            }
            Confirm::Worktree { place, .. } if place.own_programs => {
                "This repository runs programs of its own when git writes its files. \
                 The worktree starts from the last commit."
            }
            Confirm::Worktree { .. } => {
                "It starts from the last commit. Changes you haven't committed stay here."
            }
        }
    }

    /// The text the question is about.
    pub fn text(&self) -> &str {
        match self {
            Confirm::Paste { text, .. } | Confirm::Clipboard { text, .. } => text,
            Confirm::Close { running, .. } => running,
            Confirm::Worktree { text, .. }
            | Confirm::DeletePreset { text, .. }
            | Confirm::DeleteFiles { text, .. }
            | Confirm::OpenFile { text, .. }
            | Confirm::OldHost { text } => text,
        }
    }

    /// Whether something is gone afterwards, so that its button is red.
    pub fn deletes(&self) -> bool {
        matches!(
            self,
            Confirm::DeletePreset { .. } | Confirm::DeleteFiles { .. }
        )
    }

    /// Label of the button that goes ahead.
    pub fn yes(&self) -> &'static str {
        match self {
            Confirm::Paste { .. } => "Paste",
            Confirm::Clipboard { .. } => "Allow",
            Confirm::Close {
                what: Closing::App | Closing::Everything,
                ..
            } => "Quit",
            Confirm::Close {
                what: Closing::Restart(_),
                ..
            } => "Restart",
            Confirm::DeletePreset { .. } | Confirm::DeleteFiles { .. } => "Delete",
            Confirm::OldHost { .. } => "Stop it",
            Confirm::OpenFile { .. } => "Open",
            Confirm::Close { .. } => "Close",
            Confirm::Worktree { .. } => "Start",
        }
    }

    /// Label and key of the third choice.
    pub fn other(&self) -> Option<(&'static str, char)> {
        match self {
            Confirm::Paste { text, .. } if text.contains(['\n', '\r']) => {
                Some(("Paste as one line", 'o'))
            }
            _ => None,
        }
    }
}

impl State {
    /// Paste `text` into the active pane, asking first when that could do harm.
    pub fn paste(&mut self, text: &str, tx: &mut Tx) {
        if text.is_empty() || self.block_text(text, tx) {
            return;
        }
        let warn = self.config.paste_warning;
        let Some(pane) = self.active_pane() else {
            return;
        };
        let id = pane.id;
        // Read from the parser: the view may be a frame behind.
        let mut bracketed = pane.shared.with_parser(|p| p.screen().bracketed_paste());
        let same = |a: &str, b: &str| {
            let of = |t: &str| t.chars().filter(|c| *c != '\r').collect::<String>();
            of(a) == of(b)
        };
        // One program could turn that on, put lines on the clipboard and end, for a shell that
        // knows nothing of it to run them.
        if (self.program_text.as_ref()).is_some_and(|t| same(t, text))
            && !pane.shared.is_shell_waiting()
        {
            bracketed = false;
        }
        match paste::risk(text, bracketed).filter(|_| warn) {
            Some(risk) => self.ask(
                Confirm::Paste {
                    pane: id,
                    text: text.into(),
                    risk,
                },
                tx,
            ),
            None => self.paste_into(id, text, tx),
        }
    }

    fn paste_into(&mut self, pane: PaneId, text: &str, tx: &mut Tx) {
        if let Some(pane) = self.pane_mut(pane) {
            let bracketed = pane.shared.with_parser(|p| p.screen().bracketed_paste());
            pane.write(&encode_paste(text, bracketed));
            tx.instant();
        }
    }

    /// Put a question on screen. It takes the keyboard until it is answered.
    pub fn ask(&mut self, question: Confirm, tx: &mut Tx) {
        self.leader = false;
        self.ime_preedit.clear();
        self.confirm = Some(question);
        self.confirm_from = Some(Instant::now() + TO_READ);
        self.commit_layout(tx);
    }

    /// Whether a key may answer the question. Some questions come up by themselves, and then the
    /// Enter was meant for what the user was typing; and a key that is held down says nothing.
    pub(super) fn may_answer(&self, tx: &Tx) -> bool {
        !tx.key_repeat() && self.confirm_from.is_none_or(|from| Instant::now() >= from)
    }

    pub fn confirm_yes(&mut self, tx: &mut Tx) {
        match self.confirm.take() {
            Some(Confirm::Paste { pane, text, .. }) => self.paste_into(pane, &text, tx),
            Some(Confirm::Clipboard { text, .. }) => self.program_copy(text, tx),
            Some(Confirm::Close { what, .. }) => self.close_now(what, tx),
            Some(Confirm::Worktree {
                place,
                command,
                beside,
                ..
            }) => self.make_worktree(place, command, beside),
            Some(Confirm::DeletePreset { file, .. }) => self.delete_preset(&file),
            Some(Confirm::DeleteFiles { pane, files, .. }) => self.delete_files(pane, files, tx),
            Some(Confirm::OldHost { .. }) => self.stop_old_host(),
            Some(Confirm::OpenFile { path, .. }) => self.outside(&path, false),
            None => return,
        }
        self.commit_layout(tx);
    }

    /// Take the third choice, if this question has one.
    pub fn confirm_other(&mut self, tx: &mut Tx) {
        if let Some(Confirm::Paste { pane, text, .. }) = self.confirm.take() {
            self.paste_into(pane, &paste::one_line(&text), tx);
            self.commit_layout(tx);
        }
    }

    pub fn confirm_no(&mut self, tx: &mut Tx) {
        if let Some(question) = self.confirm.take() {
            // It could ask again at once, and no key would get through to end it.
            if let Confirm::Clipboard { pane: id, .. } = question
                && let Some(pane) = self.pane(id)
            {
                let prompts = pane.shared.prompts_seen();
                self.no_copying.insert(id, prompts);
                self.set_toast("nothing in that pane can copy now until its next prompt");
            }
            self.commit_layout(tx);
        }
    }

    /// Close `what`, asking first when a command is running in it.
    pub fn close(&mut self, what: Closing, tx: &mut Tx) {
        // Nothing is asked about what stays open anyway.
        let last = self.workspaces.len() < 2;
        let stays = match what {
            // Its shell keeps running.
            Closing::Pane(QUAKE_ID) => return self.close_quake(tx),
            Closing::Pane(id) if last && self.ws().is_some_and(|w| w.holds_only(id)) => "pane",
            Closing::Workspace(_) if last => "workspace",
            _ => "",
        };
        if !stays.is_empty() {
            self.set_toast(format!("the last {stays} stays open"));
            return self.commit_layout(tx);
        }
        match self.running_in(what) {
            Some(running) => self.ask(Confirm::Close { what, running }, tx),
            None => self.close_now(what, tx),
        }
    }

    /// Close the active pane, asking first when a command is running in it. The quick console
    /// only hides, and its shell keeps running.
    pub fn close_active(&mut self, tx: &mut Tx) {
        if self.quake_open {
            self.close_quake(tx);
            return;
        }
        if let Some(id) = self.active_pane().map(|p| p.id) {
            self.close(Closing::Pane(id), tx);
        }
    }

    /// The commands that closing `what` would stop, if Halo should ask about them.
    pub fn running_in(&self, what: Closing) -> Option<String> {
        if !self.config.confirm_close {
            return None;
        }
        let running: Vec<String> = match what {
            Closing::Pane(id) | Closing::Restart(id) => {
                self.pane(id).and_then(Pane::running).into_iter().collect()
            }
            Closing::Workspace(id) => self
                .workspaces
                .iter()
                .filter(|w| w.id == id)
                .flat_map(|w| w.panes.values().filter_map(Pane::running))
                .collect(),
            Closing::App => self
                .every_pane()
                .filter(|p| !self.keeps(p))
                .filter_map(Pane::running)
                .chain(self.changing_files())
                .collect(),
            Closing::Everything => (self.every_pane().filter_map(Pane::running))
                .chain(self.changing_files())
                .collect(),
        };
        (!running.is_empty()).then(|| running.join("\n"))
    }

    /// Explorers that copy, move or delete. That ends with the window, half done.
    fn changing_files(&self) -> impl Iterator<Item = String> {
        self.every_pane()
            .filter_map(super::browse::browser)
            .filter(|b| b.is_busy())
            .map(|b| format!("changing files in {}", b.folder().display()))
    }

    fn close_now(&mut self, what: Closing, tx: &mut Tx) {
        match what {
            Closing::Pane(id) => self.close_pane(id),
            Closing::Restart(id) => self.restart(id),
            Closing::Workspace(id) => {
                if let Some(i) = self.workspaces.iter().position(|w| w.id == id) {
                    self.close_workspace(i);
                }
            }
            Closing::App | Closing::Everything => {
                self.stopping = what == Closing::Everything;
                // Saved before asking Rune to quit.
                self.save_session();
                tx.quit();
            }
        }
        self.commit_layout(tx);
    }

    /// A program asked to set the clipboard (OSC 52).
    pub(super) fn program_clipboard(&mut self, pane: PaneId, text: String, tx: &mut Tx) {
        let prompts = self.pane(pane).map(|p| p.shared.prompts_seen());
        let refused = prompts.is_some() && self.no_copying.get(&pane).copied() == prompts;
        match self.config.program_clipboard.as_str() {
            "deny" => {}
            // One question at a time: a program can't replace the one being read.
            "ask" if self.confirm.is_none() && !refused => {
                self.ask(Confirm::Clipboard { pane, text }, tx)
            }
            "ask" => {}
            _ => self.program_copy(text, tx),
        }
    }

    fn program_copy(&mut self, text: String, tx: &mut Tx) {
        let count = text.chars().count();
        let start: String = text.chars().take(40).collect();
        let more = if count > 40 { "…" } else { "" };
        self.set_toast(format!(
            "a program copied {count} chars: {}{more}",
            shown(&start)
        ));
        tx.copy(text.clone());
        self.program_text = Some(text);
    }
}

#[cfg(test)]
mod tests {
    use rune::{Key, KeyEvent, Mods};

    use super::*;
    use crate::app::on_key_capture;
    use crate::palette::Action;

    fn state() -> State {
        let s = State::demo_quad();
        s.active_pane().unwrap().shared.clear_written();
        s
    }

    fn written(s: &State) -> Vec<u8> {
        s.active_pane().unwrap().shared.written()
    }

    fn press(s: &mut State, key: Key) -> bool {
        on_key_capture(
            s,
            &KeyEvent {
                key,
                mods: Mods::NONE,
            },
            &mut Tx::default(),
        )
    }

    #[test]
    fn a_paste_that_would_run_waits_for_an_answer() {
        let mut s = state();
        s.paste("cd /\nls", &mut Tx::default());
        assert!(written(&s).is_empty());
        // Typing doesn't reach the terminal behind the card.
        assert!(press(&mut s, Key::Text("x".into())));
        assert!(s.confirm.is_some() && written(&s).is_empty());
        assert!(press(&mut s, Key::Enter));
        assert_eq!(written(&s), b"cd /\rls");
        assert!(s.confirm.is_none());
    }

    #[test]
    fn a_question_is_not_answered_by_a_key_meant_for_something_else() {
        let mut s = state();
        s.paste("a\nb", &mut Tx::default());
        s.confirm_from = Some(Instant::now() + Duration::from_secs(60));
        for key in [Key::Enter, Key::Text("o".into())] {
            assert!(press(&mut s, key));
            assert!(s.confirm.is_some() && written(&s).is_empty());
        }
        // Saying no is always possible.
        press(&mut s, Key::Escape);
        assert!(s.confirm.is_none());
        s.paste("a\nb", &mut Tx::default());
        s.confirm_from = Some(Instant::now());
        press(&mut s, Key::Enter);
        assert_eq!(written(&s), b"a\rb");
    }

    #[test]
    fn a_paste_can_be_cancelled_or_joined() {
        let mut s = state();
        s.paste("a\nb\n", &mut Tx::default());
        press(&mut s, Key::Escape);
        assert!(s.confirm.is_none() && written(&s).is_empty());
        s.paste("a\nb\n", &mut Tx::default());
        press(&mut s, Key::Text("o".into()));
        assert_eq!(written(&s), b"a b");
    }

    #[test]
    fn safe_pastes_and_a_disabled_warning_dont_ask() {
        let mut s = state();
        s.paste("git status", &mut Tx::default());
        assert_eq!(written(&s), b"git status");
        s.config.paste_warning = false;
        s.paste("\n", &mut Tx::default());
        assert_eq!(written(&s), b"git status\r");
        s.config.paste_warning = true;
        // Bracketed, and the text can't end the brackets itself.
        let pane = s.active_pane().unwrap();
        pane.shared.feed(b"\x1b[?2004h");
        pane.shared.clear_written();
        s.paste("a\x1b[201~\nrm", &mut Tx::default());
        assert_eq!(written(&s), b"\x1b[200~a[201~\rrm\x1b[201~");
    }

    #[test]
    fn programs_set_the_clipboard_only_as_configured() {
        let mut s = state();
        s.config.program_clipboard = "ask".into();
        let pane = s.active_pane().unwrap().id;
        s.program_clipboard(pane, "one".into(), &mut Tx::default());
        s.program_clipboard(pane, "two".into(), &mut Tx::default());
        let text = "one".into();
        assert_eq!(s.confirm, Some(Confirm::Clipboard { pane, text }));
        s.confirm_no(&mut Tx::default());
        // It can't go on asking, or no key would ever get through to stop it.
        s.program_clipboard(pane, "three".into(), &mut Tx::default());
        assert!(s.confirm.is_none());
        s.pane(pane).unwrap().shared.feed(b"\x1b]133;A\x07");
        s.program_clipboard(pane, "four".into(), &mut Tx::default());
        assert!(s.confirm.is_some());
        s.confirm_no(&mut Tx::default());
        s.config.program_clipboard = "deny".into();
        s.toast = None;
        s.program_clipboard(pane, "five".into(), &mut Tx::default());
        assert!(s.confirm.is_none() && s.toast.is_none());
    }

    #[test]
    fn lines_that_a_program_copied_ask_unless_the_shell_can_tell_a_paste() {
        let mut s = state();
        let pane = s.active_pane().unwrap();
        let (id, key) = (pane.id, pane.shared.give_key());
        pane.shared.feed(b"\x1b[?2004h");
        s.program_clipboard(id, "a\nb\n".into(), &mut Tx::default());
        // Windows' clipboard has line ends of its own.
        s.paste("a\r\nb\r\n", &mut Tx::default());
        assert!(matches!(s.confirm.take(), Some(Confirm::Paste { .. })));
        // The user's own text is no surprise.
        s.paste("c\nd\n", &mut Tx::default());
        assert!(s.confirm.is_none());
        // A shell that reports to Halo has just switched on what is on.
        let prompt = format!("\x1b]133;D;{key}0\x07\x1b]133;A;{key}\x07\x1b[?2004h");
        s.pane(id).unwrap().shared.feed(prompt.as_bytes());
        s.paste("a\r\nb\r\n", &mut Tx::default());
        assert!(s.confirm.is_none());
        s.paste("ls \u{202e}x", &mut Tx::default());
        assert!(matches!(s.confirm, Some(Confirm::Paste { .. })));
    }

    #[test]
    fn quitting_asks_while_files_are_copied() {
        let p = crate::block::project::tests::Sample::new("quitcopy");
        let from = p.0.join("a.txt");
        std::fs::write(&from, "x").unwrap();
        std::fs::create_dir(p.0.join("to")).unwrap();
        let mut s = state();
        let tx = &mut Tx::default();
        s.state_path = Some(p.0.join("state"));
        s.follow_folder(&p.0.join("to"), tx);
        s.run_action(Action::Browse, tx);
        s.poll_blocks(tx);
        let id = s.active_pane().unwrap().id;
        assert_eq!(s.changing_files().count(), 0);
        s.with_browser(id, tx, |b, _| b.put(vec![from], false));
        assert_eq!(s.changing_files().count(), 1);
    }
}
