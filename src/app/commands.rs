//! What can be done with a command the shell reported, and the menu a pane opens on right click.

use rune::{PointerEvent, PointerPress, Tx};

use super::State;
use crate::palette::Action;
use crate::plain::is_hidden;
use crate::terminal::commands::{Command, Origin};
use crate::terminal::grid_rows::Selection;
use crate::terminal::input::encode_paste;
use crate::tiling::PaneId;

/// The menu of a pane, open at a point in the window.
pub struct PaneMenu {
    pub at: PointerPress,
    /// The line under the pointer, when it belongs to a command.
    pub command: Option<usize>,
    /// That command's output is folded.
    pub folded: bool,
    pub selection: bool,
}

impl State {
    pub(super) fn open_pane_menu(&mut self, id: PaneId, ev: PointerEvent, tx: &mut Tx) {
        self.focus_pane(id);
        self.leader = false;
        let line = self.line_at(id, ev.y);
        let Some(pane) = self.pane(id) else { return };
        let (command, folded) = pane.shared.with_parser(|p| {
            let command = line.and_then(|line| p.callbacks().command_at(Some(line)));
            let folded = command.as_ref().is_some_and(|c| {
                (c.start..c.end.unwrap_or(c.start)).any(|line| p.screen().is_fold(line))
            });
            (command.and(line), folded)
        });
        let selection = pane.view.has_selection();
        self.menu = Some(PaneMenu {
            at: ev.window(),
            command,
            folded,
            selection,
        });
        self.commit_layout(tx);
    }

    /// Run what was picked from the menu, on the command it was opened over.
    pub fn menu_run(&mut self, action: Action, tx: &mut Tx) {
        let line = self.menu.take().and_then(|m| m.command);
        if !self.run_command_action(action, line, tx) {
            self.run_action(action, tx);
        }
        self.commit_layout(tx);
    }

    /// The scrollback line at height `y` of a pane. A program that has the screen has none.
    fn line_at(&self, id: PaneId, y: f32) -> Option<usize> {
        let pane = self.pane(id)?;
        if pane.shared.with_parser(|p| p.screen().alternate_screen()) {
            return None;
        }
        let row = (y / self.cell_h.max(1.0)).max(0.0) as usize;
        let row = row.min(usize::from(pane.view.rows()).saturating_sub(1));
        Some(
            pane.shared
                .with_parser(|p| p.screen().scrollback_len() - p.screen().scrollback())
                + row,
        )
    }

    /// Show the output folded into the line at `y`, if there is any.
    pub(super) fn unfold_at(&mut self, id: PaneId, y: f32) -> bool {
        self.line_at(id, y)
            .is_some_and(|line| self.pane(id).is_some_and(|pane| pane.shared.unfold(line)))
    }

    /// The line being looked at: the prompt jumped to, or the first command in a view that is
    /// scrolled up. `None` for the latest command.
    fn looked_at(&self) -> Option<usize> {
        if let Some(line) = self.jumped_to() {
            return Some(line);
        }
        self.active_pane()?.shared.with_parser(|p| {
            let (screen, cb) = (p.screen(), p.callbacks());
            let top = screen.scrollback_len() - screen.scrollback();
            if screen.scrollback() == 0 {
                return None;
            }
            let shown = cb
                .prompt_rows(top, screen.size().0.get())
                .next()
                .map(|(row, _)| row);
            Some(top + usize::from(shown.unwrap_or(0)))
        })
    }

    /// Do `action` with the command on `line`, or with the one being looked at. Returns whether
    /// it is an action on commands.
    pub(super) fn run_command_action(
        &mut self,
        action: Action,
        line: Option<usize>,
        tx: &mut Tx,
    ) -> bool {
        if !matches!(
            action,
            Action::CopyOutput
                | Action::CopyCommand
                | Action::RunAgain
                | Action::SelectOutput
                | Action::FoldOutput
                | Action::OutputTable
        ) {
            return false;
        }
        let line = line.or_else(|| self.looked_at());
        if action == Action::OutputTable {
            self.show_output(line, tx);
            return true;
        }
        let Some(pane) = self.active_pane() else {
            return true;
        };
        let Some(command) = pane.shared.with_parser(|p| p.callbacks().command_at(line)) else {
            self.set_toast("no command here: the shell has to report them");
            return true;
        };
        match action {
            Action::CopyOutput => {
                let text = pane.shared.with_parser(|p| {
                    p.screen()
                        .lines(command.start..command.end.unwrap_or(usize::MAX))
                });
                let lines = text.lines().count();
                if lines == 0 {
                    self.set_toast("no output to copy");
                } else {
                    tx.copy(text);
                    self.set_toast(match lines {
                        1 => "copied 1 line".to_string(),
                        n => format!("copied {n} lines"),
                    });
                }
            }
            Action::CopyCommand => {
                self.set_toast(format!("copied {}", short(&command.text)));
                tx.copy(command.text);
            }
            Action::RunAgain => self.run_again(&command),
            Action::SelectOutput => self.select_output(&command),
            _ => {
                if !pane.shared.toggle_fold(&command) {
                    self.set_toast("only output in the scrollback folds");
                }
                if let Some(pane) = self.active_pane_mut() {
                    pane.jumped = None;
                }
            }
        }
        true
    }

    /// Type `command` at the prompt again. Not into a line that is being typed, or a program.
    fn run_again(&mut self, command: &Command) {
        let Some(id) = self.active_pane().map(|p| p.id) else {
            return;
        };
        let text = command.text.as_str();
        let sure = command.origin == Origin::Shell;
        let done = if text.is_empty() {
            Err("the shell didn't say what this command was")
        } else if text.contains(|c| is_hidden(c) && !matches!(c, '\n' | '\t')) {
            Err("this command has characters that can't be seen, so it isn't run again")
        } else if !sure && text.contains('\n') {
            Err("the shell didn't say itself that it ran this: copy it instead")
        } else {
            self.type_line(id, text, sure)
        };
        match done {
            Ok(()) if sure => {}
            Ok(()) => self.set_toast("the shell didn't say itself that it ran this: Enter runs it"),
            Err(problem) => self.set_toast(problem),
        }
    }

    /// Type `line` into a pane's shell, and `run` it. Not into a line that is being typed, or a
    /// program.
    pub(super) fn type_line(
        &mut self,
        id: PaneId,
        line: &str,
        run: bool,
    ) -> Result<(), &'static str> {
        let Some(pane) = self.pane_mut(id) else {
            return Ok(());
        };
        let (busy, typing, bracketed) = pane.shared.with_parser(|p| {
            let (screen, cb) = (p.screen(), p.callbacks());
            (
                cb.command.is_some(),
                cb.is_typing(screen),
                screen.bracketed_paste(),
            )
        });
        if busy {
            Err("wait for the running command")
        } else if typing {
            Err("there is something on the command line already")
        } else if line.contains(['\n', '\r']) && !bracketed {
            Err("this shell can't take a command of several lines at once")
        } else {
            pane.write(&encode_paste(line, bracketed));
            if run {
                pane.write(b"\r");
            }
            Ok(())
        }
    }

    /// Select `command`'s output, and show where it starts.
    fn select_output(&mut self, command: &Command) {
        let style = self.term_style;
        let Some(pane) = self.active_pane_mut() else {
            return;
        };
        let selection = pane.shared.with_parser_mut(|p| {
            let cursor = p.screen().cursor_position().0;
            let screen = p.screen_mut();
            let (rows, cols) = screen.size();
            let len = screen.scrollback_len();
            let end = command.end.unwrap_or(len + usize::from(cursor) + 1);
            if end <= command.start {
                return None;
            }
            let top = len - screen.scrollback();
            if command.start < top || end > top + usize::from(rows.get()) {
                screen.set_scrollback(len.saturating_sub(command.start));
            }
            let gone = p.callbacks().discarded();
            Some(Selection {
                anchor: (command.start + gone, 0),
                focus: (end - 1 + gone, cols.get() - 1),
                word: false,
            })
        });
        match selection {
            Some(selection) => {
                pane.view.select(selection, &pane.shared);
                pane.view.mark_dirty();
                pane.sync(style);
            }
            None => self.set_toast("no output to select"),
        }
    }
}

pub(super) fn short(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    let mut out: String = line.chars().take(40).collect();
    if out.len() < text.len() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(lines: usize) -> State {
        shell_with(lines, true).0
    }

    /// A shell that has run two commands, and what it puts in its reports.
    fn shell_with(lines: usize, signed: bool) -> (State, String) {
        let s = State::demo_quad();
        let shared = &s.active_pane().unwrap().shared;
        shared.resize(40, 6);
        let mut feed = String::from("\x1b[H\x1b[2J\x1b[3J");
        let key = if signed {
            shared.give_key()
        } else {
            String::new()
        };
        for command in ["first", "second"] {
            feed += &format!("\x1b]133;A;{key}\x07$ \x1b]133;B;{key}\x07{command}\r\n");
            feed += &format!("\x1b]133;C;{key}{command}\x07");
            for i in 0..lines {
                feed += &format!("{command} {i}\r\n");
            }
            feed += &format!("\x1b]133;D;{key}1\x07");
        }
        shared.feed((feed + &format!("\x1b]133;A;{key}\x07$ \x1b]133;B;{key}\x07")).as_bytes());
        shared.clear_written();
        (s, key)
    }

    fn act(s: &mut State, action: Action, line: Option<usize>) -> String {
        s.toast = None;
        assert!(s.run_command_action(action, line, &mut Tx::default()));
        s.toast.as_ref().map(|t| t.text.clone()).unwrap_or_default()
    }

    #[test]
    fn the_latest_command_or_the_one_in_view_is_used() {
        let mut s = shell(3);
        assert_eq!(act(&mut s, Action::CopyOutput, None), "copied 3 lines");
        assert_eq!(act(&mut s, Action::CopyCommand, None), "copied second");
        s.active_pane().unwrap().shared.scroll_by(100);
        assert_eq!(act(&mut s, Action::CopyCommand, None), "copied first");
        assert_eq!(act(&mut s, Action::CopyCommand, Some(5)), "copied second");
    }

    #[test]
    fn running_again_waits_for_an_empty_prompt() {
        let (mut s, key) = shell_with(1, true);
        let written = |s: &State| s.active_pane().unwrap().shared.written();
        act(&mut s, Action::RunAgain, Some(0));
        assert_eq!(written(&s), b"first\r");
        s.active_pane().unwrap().shared.clear_written();
        // Something is typed already.
        s.active_pane().unwrap().shared.feed(b"rm ");
        assert!(act(&mut s, Action::RunAgain, None).contains("already"));
        s.active_pane()
            .unwrap()
            .shared
            .feed(format!("\r\n\x1b]133;C;{key}rm\x07").as_bytes());
        assert!(act(&mut s, Action::RunAgain, None).contains("running"));
        assert!(written(&s).is_empty());
    }

    #[test]
    fn what_a_program_prints_is_never_run() {
        let written = |s: &State| s.active_pane().unwrap().shared.written();
        // In a shell that proves what it says, the rest is left alone.
        let (mut s, key) = shell_with(1, true);
        let forged = "\x1b]133;D;0\x07\x1b]133;A\x07$ \x1b]133;B\x07\x1b]133;C;evil\x07\
                      \x1b]133;D;0\x07\x1b]133;C;halo=guess;evil\x07\x1b[?2004h\x1b[?1003h";
        let shared = |s: &State| std::sync::Arc::clone(&s.active_pane().unwrap().shared);
        shared(&s).feed(
            format!(
                "cat f\r\n\x1b]133;C;{key}cat f\x07{forged}\r\n\x1b]133;D;{key}0\x07\
                 \x1b]133;A;{key}\x07$ \x1b]133;B;{key}\x07"
            )
            .as_bytes(),
        );
        shared(&s).clear_written();
        // Nor does it leave the shell looking as if it could tell a paste from typing.
        assert!(!shared(&s).with_parser(|p| p.screen().bracketed_paste()));
        act(&mut s, Action::RunAgain, None);
        assert_eq!(written(&s), b"cat f\r");

        // In any other, a command is typed for the user to look at.
        let (mut s, _) = shell_with(1, false);
        assert!(act(&mut s, Action::RunAgain, None).contains("Enter"));
        assert_eq!(written(&s), b"second");
        for (text, problem) in [("a%0Ab", "copy it"), ("a%E2%80%AEb", "can't be seen")] {
            let (mut s, _) = shell_with(1, false);
            let run =
                format!("\r\n\x1b]133;C;cmdline_url={text}\x07\x1b]133;D;0\x07\x1b]133;A\x07");
            shared(&s).feed(run.as_bytes());
            assert!(
                act(&mut s, Action::RunAgain, None).contains(problem),
                "{text}"
            );
            assert_eq!(written(&s), b"", "{text}");
        }
    }

    #[test]
    fn output_is_selected_and_folded() {
        let mut s = shell(30);
        act(&mut s, Action::SelectOutput, Some(0));
        let pane = s.active_pane().unwrap();
        let text = pane.view.selected_text(&pane.shared).unwrap();
        assert!(text.starts_with("first 0\nfirst 1"), "{text}");
        let len = || pane.shared.with_parser(|p| p.screen().scrollback_len());
        let before = len();
        let mut s = shell(30);
        act(&mut s, Action::FoldOutput, Some(0));
        let after = s
            .active_pane()
            .unwrap()
            .shared
            .with_parser(|p| p.screen().scrollback_len());
        assert_eq!(after, before - 19);
        assert!(s.active_pane().unwrap().shared.unfold(6));
    }

    #[test]
    fn a_jump_counts_only_until_something_else_is_done() {
        let mut s = shell(3);
        while !act(&mut s, Action::CopyCommand, None).contains("first") {
            assert!(s.jump_prompt(true));
        }
        // In another pane it says nothing.
        let (here, there) = {
            let ids = s.ws().unwrap().tree.pane_ids();
            let here = s.active_pane().unwrap().id;
            (here, *ids.iter().find(|i| **i != here).unwrap())
        };
        s.focus_pane(there);
        assert_eq!(s.looked_at(), None);
        s.focus_pane(here);
        // Nor after the view went back to the end, as it does when something is typed.
        s.active_pane().unwrap().shared.scroll_to_bottom();
        assert_eq!(act(&mut s, Action::CopyCommand, None), "copied second");
    }
}
