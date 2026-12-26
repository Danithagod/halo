//! Coding agents running in panes: what each is doing, starting one, and giving one some text.
//!
//! What an agent is doing comes from the agent: its hooks run `halo agent …`, it sends a
//! notification, or it reports progress. It is never read off its screen. Nothing here presses
//! Enter in an agent or answers it.

use std::path::Path;
use std::sync::Arc;

use rune::Tx;

use super::picker::PickItem;
use super::{Confirm, PickerKind, State};
use crate::block::Work;
use crate::block::repo::{self, Worktree};
use crate::cli::Doing;
use crate::control;
use crate::palette::Action;
use crate::terminal::Pane;
use crate::terminal::alerts::{Alert, ProgressKind, clean};
use crate::terminal::input::encode_paste;
use crate::tiling::{PaneId, SplitDir};

/// What an agent last said.
pub struct Agent {
    pub doing: Doing,
    text: String,
    /// When it began doing that, in app time.
    since: f64,
    /// It said so from inside of a command, and is gone with it.
    runs: bool,
}

/// What came of making a worktree for an agent that is to run `command` beside a pane.
pub(super) struct Step {
    command: String,
    beside: PaneId,
    result: Result<(Worktree, bool), String>,
}

/// The words that start an agent: `claude` of `claude --model opus`.
fn program(command: &str) -> impl Iterator<Item = &str> {
    command
        .split_whitespace()
        .take_while(|word| !word.starts_with('-'))
}

/// `C:\tools\claude.exe` as `claude`.
fn stem(word: &str) -> &str {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let end = name.len().saturating_sub(4);
    match name.get(end..) {
        Some(ext) if [".exe", ".cmd", ".bat", ".ps1"].contains(&&*ext.to_ascii_lowercase()) => {
            &name[..end]
        }
        _ => name,
    }
}

/// Whether the command line `running` starts one of `agents`.
fn is_agent(agents: &[String], running: &str) -> bool {
    let words = || {
        running
            .split_whitespace()
            .skip_while(|w| *w == "&" || w.contains('='))
    };
    agents.iter().any(|agent| {
        let mut words = words();
        let mut program = program(agent).peekable();
        program.peek().is_some()
            && program.all(|p| {
                words
                    .next()
                    .is_some_and(|w| stem(w).eq_ignore_ascii_case(p))
            })
    })
}

/// `text` as a block an agent can tell from what the user writes, with where it is from.
fn quote(text: &str, from: Option<&str>) -> String {
    let text = text.trim_end_matches(['\r', '\n']);
    // Longer than any fence inside it.
    let longest = text.lines().map(|l| {
        let l = l.trim_start();
        l.len() - l.trim_start_matches('`').len()
    });
    let fence = "`".repeat(longest.max().unwrap_or(0).max(2) + 1);
    let from = from.map_or(String::new(), |f| format!("{f}\n"));
    format!("{from}{fence}\n{text}\n{fence}\n")
}

impl State {
    /// What the agent in `pane` is doing, if it has said so.
    pub fn doing(&self, pane: &Pane) -> Option<Doing> {
        if let Some(agent) = self.agents.get(&pane.id) {
            return Some(agent.doing);
        }
        let busy = |k| matches!(k, ProgressKind::Normal | ProgressKind::Unknown);
        let running = pane.view.command.as_deref();
        (pane.view.progress.is_some_and(|p| busy(p.kind))
            && running.is_some_and(|c| is_agent(&self.config.agents, c)))
        .then_some(Doing::Working)
    }

    /// The agent in `id` says what it is doing, or with `None` that it is gone.
    pub(super) fn agent_says(&mut self, id: PaneId, doing: Option<Doing>, text: &str) {
        let name = doing.map_or("clear", Doing::name);
        self.tell("agent", id, &[("state", name.into())]);
        let Some(doing) = doing else {
            self.agents.remove(&id);
            self.dismiss_needs(id);
            return;
        };
        let (text, since) = (clean(text), self.now);
        let old = self.agents.get(&id);
        let news = old.is_none_or(|a| a.doing != doing || a.text != text);
        let since = old.filter(|a| a.doing == doing).map_or(since, |a| a.since);
        let say = match doing {
            _ if !text.is_empty() => text.clone(),
            Doing::Waiting => "waits for you".into(),
            _ => "is done".into(),
        };
        let agent = Agent {
            doing,
            text,
            since,
            runs: self.runs_agent(id),
        };
        self.agents.insert(id, agent);
        if doing == Doing::Working {
            // Whatever it asked has been answered.
            self.dismiss_needs(id);
        } else if news {
            self.announce(id, say, true);
        }
    }

    /// `alert` came from `id`, or its bell rang. Returns whether nothing more is to be said
    /// about it.
    pub(super) fn agent_alert(&mut self, id: PaneId, alert: Option<&Alert>) -> bool {
        if let Some(Alert::Finished { .. }) = alert {
            self.agents.remove(&id);
            return false;
        }
        let known = self.agents.get(&id).map(|a| a.doing);
        match known {
            // It has said so already, and better.
            Some(Doing::Waiting | Doing::Done) => alert.is_none(),
            None if !self.runs_agent(id) => false,
            _ => {
                let text = match alert {
                    Some(Alert::Message(text)) => text.clone(),
                    _ => String::new(),
                };
                let (doing, since) = (Doing::Waiting, self.now);
                let agent = Agent {
                    doing,
                    text,
                    since,
                    runs: true,
                };
                self.agents.insert(id, agent);
                self.tell("agent", id, &[("state", doing.name().into())]);
                false
            }
        }
    }

    fn runs_agent(&self, id: PaneId) -> bool {
        let running = self.pane(id).and_then(Pane::running);
        running.is_some_and(|c| is_agent(&self.config.agents, &c))
    }

    /// The user pressed what stops an agent. Whether it did, its next word tells.
    pub(super) fn agent_stopped(&mut self, id: PaneId) {
        self.agents.remove(&id);
    }

    /// The user typed something into `id`: it isn't waiting any more, for all Halo knows.
    pub(super) fn agent_answered(&mut self, id: PaneId) {
        if self
            .agents
            .get(&id)
            .is_some_and(|a| a.doing != Doing::Working)
        {
            self.agents.remove(&id);
        }
    }

    /// Forget agents whose panes or shells are gone, and go on with the worktrees asked for.
    pub(super) fn poll_agents(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        if !self.agents.is_empty() {
            let there = |id, runs: bool| {
                self.pane(id).is_some_and(|p| {
                    p.shared.exit_code().is_none() && (!runs || p.running().is_some())
                })
            };
            let gone: Vec<PaneId> = (self.agents.iter())
                .filter(|(id, a)| !there(**id, a.runs))
                .map(|(id, _)| *id)
                .collect();
            for id in gone {
                changed |= self.agents.remove(&id).is_some();
            }
        }
        while let Some(step) = self.agent_work.as_ref().and_then(Work::next) {
            changed = true;
            let (command, beside) = (step.command, step.beside);
            match step.result {
                Ok((place, false)) => self.ask(
                    Confirm::Worktree {
                        text: place.describe(),
                        place,
                        command,
                        beside,
                    },
                    tx,
                ),
                Ok((place, true)) => {
                    let folder = place.start.to_string_lossy().into_owned();
                    self.open_agent(beside, Some(&folder), &command, tx);
                }
                Err(problem) => {
                    let line = problem.lines().next().unwrap_or("git failed").to_string();
                    self.set_toast(line);
                }
            }
        }
        changed
    }

    // ── The next one ────────────────────────────────────────────────────────

    /// Go to the agent that has waited longest, or on to the next one from a waiting agent. Then
    /// to those that are done and haven't been looked at.
    pub fn next_agent(&mut self, tx: &mut Tx) {
        let mut waiting: Vec<(bool, f64, PaneId)> = self
            .agents
            .iter()
            .map(|(id, a)| (a.doing, a.since, *id))
            .filter(|(doing, _, id)| match doing {
                Doing::Waiting => true,
                Doing::Done => self.needs.iter().any(|n| n.pane == *id),
                Doing::Working => false,
            })
            .map(|(doing, since, id)| (doing == Doing::Done, since, id))
            .collect();
        waiting.sort_by(|a, b| {
            (a.0.cmp(&b.0))
                .then(a.1.total_cmp(&b.1))
                .then(a.2.cmp(&b.2))
        });
        let here = self.active_pane().map(|p| p.id);
        let at = waiting.iter().position(|w| Some(w.2) == here);
        let next = at.map_or(0, |i| (i + 1) % waiting.len());
        match waiting.get(next).filter(|w| Some(w.2) != here) {
            Some((.., id)) => self.go_to_pane(*id, tx),
            None => self.set_toast("no other agent is waiting"),
        }
    }

    /// Waiting agents that aren't in the "needs you" list, as their panes have been looked at.
    pub(super) fn agents_left(&self) -> impl Iterator<Item = (PaneId, &str, f64)> {
        let here = self.active_pane().map(|p| p.id);
        self.agents
            .iter()
            .filter(move |(id, a)| a.doing == Doing::Waiting && Some(**id) != here)
            .filter(|(id, _)| self.needs.iter().all(|n| n.pane != **id))
            .map(|(id, a)| {
                let text = if a.text.is_empty() {
                    "waits for you"
                } else {
                    &a.text
                };
                (*id, text, a.since)
            })
    }

    /// How many things wait for the user.
    pub fn waiting(&self) -> usize {
        self.needs.len() + self.agents_left().count()
    }

    // ── Starting one ────────────────────────────────────────────────────────

    pub(super) fn agent_items(&self) -> Vec<PickItem> {
        let folder = self
            .beside()
            .and_then(|id| self.pane(id))
            .map(Pane::current_dir)
            .unwrap_or_default();
        self.config
            .agents
            .iter()
            .map(|command| PickItem {
                id: command.clone(),
                label: command.clone(),
                detail: folder.clone(),
                tag: String::new(),
            })
            .collect()
    }

    /// Start `command` beside the active terminal, in its folder or in a new worktree of it.
    pub(super) fn start_agent(&mut self, command: &str, worktree: bool, tx: &mut Tx) {
        let Some(beside) = self.beside() else {
            return;
        };
        if !worktree {
            return self.open_agent(beside, None, command, tx);
        }
        let folder = self.pane(beside).map(Pane::current_dir).unwrap_or_default();
        if !super::branches::is_local(&folder) {
            return self.set_toast("worktrees are only made on this computer");
        }
        let name = program(command).last().map_or("agent", stem).to_string();
        self.agent_step(command.into(), beside, move || {
            repo::plan_worktree(Path::new(&folder), &name).map(|w| (w, false))
        });
    }

    /// The user agreed to `place`.
    pub(super) fn make_worktree(&mut self, place: Worktree, command: String, beside: PaneId) {
        self.set_toast(format!("making the worktree {}", place.branch));
        self.agent_step(command, beside, move || {
            repo::make_worktree(place).map(|w| (w, true))
        });
    }

    fn agent_step(
        &mut self,
        command: String,
        beside: PaneId,
        job: impl FnOnce() -> Result<(Worktree, bool), String> + Send + 'static,
    ) {
        let waker = self.waker.clone();
        let work = self.agent_work.get_or_insert_with(|| Work::new(waker));
        work.run(move |send| {
            let result = job();
            send(Step {
                command,
                beside,
                result,
            });
        });
    }

    /// Open a terminal beside the pane `beside` and type `command` into it.
    fn open_agent(&mut self, beside: PaneId, folder: Option<&str>, command: &str, tx: &mut Tx) {
        // The pane it was asked for beside may be gone by now.
        let Some(beside) = self.pane(beside).map(|p| p.id).or_else(|| self.beside()) else {
            return;
        };
        let [_, _, w, h] = self.pane(beside).map_or([0.0; 4], |p| p.rect);
        let dir = if w >= h {
            SplitDir::Right
        } else {
            SplitDir::Down
        };
        let Some(new) = self.split_pane(beside, dir, folder) else {
            return self.set_toast("there is no room beside that pane");
        };
        if let Some(pane) = self.pane(new).filter(|_| self.live_mode) {
            control::run_when_ready(Arc::clone(&pane.shared), command.to_string());
        }
        self.go_to_pane(new, tx);
    }

    // ── Giving one some text ────────────────────────────────────────────────

    /// Type the selected text into an agent, asking which when there are several.
    pub fn send_to_agent(&mut self, tx: &mut Tx) {
        let Some(pane) = self.active_pane() else {
            return;
        };
        let here = pane.id;
        let Some(text) = pane.view.selected_text(&pane.shared) else {
            return self.set_toast("select the text to send first");
        };
        let file = pane.block.as_ref().and_then(|h| h.block.file());
        let lines = pane.block.as_ref().zip(pane.view.selection);
        let lines = lines.and_then(|(h, sel)| {
            let (start, end) = sel.ordered();
            let line = |row: usize| h.block.line_at(row);
            line(start.0).map(|from| (from, line(end.0).unwrap_or(from)))
        });
        self.sending = Some(Sending {
            text,
            file: file.map(|(path, _)| path),
            lines,
        });
        let mut agents: Vec<PaneId> = self
            .every_pane()
            .filter(|p| p.id != here && self.has_agent(p))
            .map(|p| p.id)
            .collect();
        // One beside it is the one meant.
        let near = |id: &PaneId| self.ws().is_some_and(|w| w.panes.contains_key(id));
        if agents.iter().filter(|id| near(id)).count() == 1 {
            agents.retain(near);
        }
        match agents[..] {
            [] => {
                self.sending = None;
                self.set_toast_with("no agent is running", Action::StartAgent, "start one");
            }
            // A program can say that it is an agent. Then the user sees which one it would be.
            [one] if self.has_agent_surely(one) => self.send_selection(one, tx),
            _ => self.open_picker(PickerKind::SendTo, tx),
        }
    }

    fn has_agent(&self, pane: &Pane) -> bool {
        self.agents.contains_key(&pane.id)
            || pane
                .running()
                .is_some_and(|c| is_agent(&self.config.agents, &c))
    }

    fn has_agent_surely(&self, id: PaneId) -> bool {
        self.agents.contains_key(&id)
            || (self.pane(id).and_then(Pane::really_running))
                .is_some_and(|c| is_agent(&self.config.agents, &c))
    }

    /// The agents some text can be sent to.
    pub(super) fn send_items(&self) -> Vec<PickItem> {
        let here = self.active_pane().map(|p| p.id);
        self.every_pane()
            .filter(|p| Some(p.id) != here && self.has_agent(p))
            .map(|p| PickItem {
                id: p.id.to_string(),
                label: p.label().to_string(),
                detail: p.running().unwrap_or_default(),
                tag: self.place_of(p.id),
            })
            .collect()
    }

    /// Type what is being sent into the agent in `id` and go there. Enter is left to the user.
    pub(super) fn send_selection(&mut self, id: PaneId, tx: &mut Tx) {
        let Some(sending) = self.sending.take() else {
            return;
        };
        let Some(pane) = self.pane_mut(id) else {
            return;
        };
        let from = sending.file.map(|path| {
            // Short when it is in the agent's own folder.
            let folder = pane.current_dir();
            let path = path.strip_prefix(&folder).unwrap_or(&path);
            let path = path.to_string_lossy().replace('\\', "/");
            match sending.lines {
                Some((a, b)) if a == b => format!("{path}:{a}"),
                Some((a, b)) => format!("{path}:{a}-{b}"),
                None => path,
            }
        });
        let text = quote(&sending.text, from.as_deref());
        // Without bracketed paste each line's end would press Enter.
        if !pane.shared.with_parser(|p| p.screen().bracketed_paste()) {
            return self.set_toast("that agent isn't ready for pasted text");
        }
        pane.write(&encode_paste(&text, true));
        if let Some(from) = self.active_pane_mut() {
            from.view.clear_selection();
            from.view.mark_dirty();
        }
        self.go_to_pane(id, tx);
    }
}

/// Selected text on its way to an agent.
pub(super) struct Sending {
    text: String,
    file: Option<std::path::PathBuf>,
    /// First and last line of it in the file.
    lines: Option<(usize, usize)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::project::{git, tests::Sample};
    use crate::block::repo::tests::committed;

    const CLAUDE: &str = "\x1b]133;A\x07$ \x1b]133;B\x07claude\r\n\x1b]133;C;claude\x07";

    fn feed(s: &mut State, pane: PaneId, bytes: &str) {
        s.pane(pane).unwrap().shared.feed(bytes.as_bytes());
        s.poll_alerts(&mut Tx::default());
    }

    fn state(s: &State, id: PaneId) -> Option<Doing> {
        s.agents.get(&id).map(|a| a.doing)
    }

    /// The panes of the first workspace; the first is active.
    fn three() -> (State, [PaneId; 3]) {
        let s = State::demo_showcase();
        let ids: Vec<PaneId> = s.workspaces[0].panes.keys().copied().collect();
        (s, ids.try_into().unwrap())
    }

    #[test]
    fn agents_are_known_by_the_command_that_started_them() {
        let agents = ["claude".into(), "codex --full".into(), "npx pi".into()];
        for yes in [
            "claude",
            "claude --resume",
            "CODEX.exe",
            r"& C:\tools\claude.cmd -c",
            "A=1 codex",
            "npx pi x",
        ] {
            assert!(is_agent(&agents, yes), "{yes}");
        }
        for no in ["", "claudette", "npx vite", "vim claude", "npx"] {
            assert!(!is_agent(&agents, no), "{no}");
        }
        assert!(!is_agent(&["--x".into(), String::new()], "ls"));
    }

    #[test]
    fn notifications_mean_waiting_only_from_agents() {
        let (mut s, [_, b, c]) = three();
        feed(&mut s, b, CLAUDE);
        // Running isn't a sign of anything.
        assert_eq!(state(&s, b), None);
        feed(&mut s, b, "\x1b]9;may I?\x07");
        feed(&mut s, c, "\x1b]9;hello\x07");
        assert_eq!((state(&s, b), state(&s, c)), (Some(Doing::Waiting), None));
        s.agent_answered(b);
        assert_eq!(state(&s, b), None);
        s.agent_says(b, Some(Doing::Working), "");
        feed(&mut s, b, "\x1b]133;D;0\x07");
        assert_eq!(state(&s, b), None);
    }

    #[test]
    fn hooks_say_what_an_agent_does_and_one_entry_is_listed() {
        let (mut s, [_, b, _]) = three();
        s.new_workspace();
        s.agent_says(b, Some(Doing::Working), "");
        assert!(s.needs.is_empty());
        s.agent_says(b, Some(Doing::Waiting), "wants to run rm");
        // The agent's own notification, and its bell, are about the same thing.
        feed(&mut s, b, "\x1b]9;permission needed\x07\x07");
        assert_eq!((s.needs.len(), s.waiting()), (1, 1));
        s.agent_says(b, Some(Doing::Working), "");
        assert_eq!((s.needs.len(), s.waiting()), (0, 0));
        s.agent_says(b, Some(Doing::Done), "");
        assert_eq!(s.needs[0].text, "is done");
        // Being told that it idles later doesn't make it unfinished.
        feed(&mut s, b, "\x1b]9;waiting for input\x07");
        assert_eq!(state(&s, b), Some(Doing::Done));
        s.agent_says(b, None, "");
        assert!(s.needs.is_empty() && state(&s, b).is_none());
    }

    #[test]
    fn the_next_waiting_agent_is_the_one_that_waited_longest() {
        let (mut s, [a, b, c]) = three();
        let tx = &mut Tx::default();
        s.next_agent(tx);
        assert!(s.toast.as_ref().unwrap().text.contains("no other agent"));
        s.agent_says(c, Some(Doing::Waiting), "");
        s.now += 5.0;
        s.agent_says(b, Some(Doing::Waiting), "");
        s.agent_says(a, Some(Doing::Working), "");
        let mut order = Vec::new();
        for _ in 0..3 {
            s.next_agent(tx);
            s.poll_alerts(tx);
            order.push(s.active_pane().unwrap().id);
        }
        assert_eq!(order, [c, b, c]);
        // Looked at and still waiting: counted, but not the one in front.
        assert_eq!((s.needs.len(), s.waiting()), (0, 1));
        s.open_picker(PickerKind::Needs, tx);
        assert_eq!(s.picker.as_ref().unwrap().items[0].id, b.to_string());
    }

    #[test]
    fn a_selection_is_quoted_and_enter_is_left_to_the_user() {
        assert_eq!(
            quote("let x;\n", Some("a.rs:3")),
            "a.rs:3\n```\nlet x;\n```\n"
        );
        assert!(quote("```rust\nx\n```", None).starts_with("````\n"));
        let (mut s, [a, b, c]) = three();
        let tx = &mut Tx::default();
        s.send_to_agent(tx);
        assert!(s.toast.as_ref().unwrap().text.contains("select"));
        let select = |s: &mut State| {
            s.focus_pane(a);
            s.pane_mut(a).unwrap().view.selection = Some(crate::terminal::grid_rows::Selection {
                anchor: (0, 0),
                focus: (3, 20),
                word: false,
            });
        };
        select(&mut s);
        s.send_to_agent(tx);
        assert!(s.toast.as_ref().unwrap().text.contains("no agent"));
        // Any program can say this, so the user sees who would get it.
        feed(&mut s, b, CLAUDE);
        s.send_to_agent(tx);
        assert_eq!(s.picker.take().unwrap().items.len(), 1);
        let key = s.pane(b).unwrap().shared.give_key();
        let sure = format!("\x1b]133;A;{key}\x07$ claude\r\n\x1b]133;C;{key}claude\x07");
        feed(&mut s, b, &sure);
        s.send_to_agent(tx);
        // It would have run each line.
        assert!(s.toast.as_ref().unwrap().text.contains("isn't ready"));
        assert_eq!(s.active_pane().unwrap().id, a);
        feed(&mut s, b, "\x1b[?2004h");
        s.pane(b).unwrap().shared.clear_written();
        s.send_to_agent(tx);
        let sent = s.pane(b).unwrap().shared.written();
        let sent = String::from_utf8_lossy(&sent);
        assert!(sent.starts_with("\x1b[200~```\r") && sent.ends_with("\r```\r\x1b[201~"));
        assert_eq!(s.active_pane().unwrap().id, b);
        assert!(s.pane(a).unwrap().view.selection.is_none());
        // Two of them: ask.
        feed(&mut s, c, CLAUDE);
        select(&mut s);
        s.send_to_agent(tx);
        assert_eq!(s.picker.as_ref().unwrap().items.len(), 2);
    }

    #[test]
    fn an_agent_starts_beside_the_pane_or_in_a_worktree_of_its_own() {
        let (mut s, [a, ..]) = three();
        let tx = &mut Tx::default();
        s.open_picker(PickerKind::Agents, tx);
        assert_eq!(s.picker.as_ref().unwrap().items.len(), 2);
        s.picker_run(tx);
        assert_eq!(s.workspaces[0].panes.len(), 4);
        let new = s.active_pane().unwrap().id;
        assert_ne!(new, a);

        let project = committed("agents");
        // Git resolves the /var symlink in macOS's temporary directory.
        #[cfg(target_os = "macos")]
        let root = project.0.canonicalize().unwrap();
        #[cfg(not(target_os = "macos"))]
        let root = &project.0;
        let sibling = |n: u32| {
            let name = project.0.file_name().unwrap().to_string_lossy();
            Sample(root.with_file_name(format!("{name}-claude-{n}")))
        };
        let mut c = git(&project.0);
        assert!(c.args(["branch", "claude-1"]).status().unwrap().success());
        let place = sibling(2);
        s.pane_mut(new).unwrap().cwd = project.0.join("src").to_string_lossy().into_owned();
        s.start_agent("claude --x", true, tx);
        s.poll_agents(tx);
        // Nothing is made before the user agrees.
        let question = s.confirm.clone().unwrap();
        assert!(question.text().contains("claude-2"), "{}", question.text());
        assert!(!place.0.exists());
        s.confirm_yes(tx);
        s.poll_agents(tx);
        assert!(place.0.join("src/main.rs").is_file());
        let cwd = s.active_pane().unwrap().current_dir();
        assert!(cwd.contains("-claude-2") && cwd.ends_with("src"), "{cwd}");
        assert_eq!(s.workspaces[0].panes.len(), 5);

        // From a worktree, the next one still goes beside the project itself.
        let other = sibling(3);
        let plan = repo::plan_worktree(&place.0, "claude").unwrap();
        assert_eq!(plan.place, other.0);
        let nowhere = Sample::new("agents-no-git");
        assert!(repo::plan_worktree(&nowhere.0, "claude").is_err());
    }

    #[test]
    fn a_real_shell_gets_the_command_once_it_is_ready() {
        let (mut s, [a, ..]) = three();
        s.live_mode = true;
        s.waker = Some(Arc::new(|| {}));
        s.pane_mut(a).unwrap().cwd = std::env::temp_dir().to_string_lossy().into_owned();
        s.start_agent("echo agent-is-here", false, &mut Tx::default());
        let shared = Arc::clone(&s.active_pane().unwrap().shared);
        assert!(shared.is_live());
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        // Once as typed, once as printed.
        while shared.with_parser(|p| p.screen().contents().matches("agent-is-here").count()) < 2 {
            assert!(std::time::Instant::now() < end, "nothing was printed");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        shared.shutdown();
    }

    #[test]
    fn an_agent_is_gone_with_its_command_or_when_it_was_stopped() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        let id = s.active_pane().unwrap().id;
        let pane = Arc::clone(&s.active_pane().unwrap().shared);
        pane.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07claude\x1b]133;C\x07");
        s.sync_visible();
        let working = |s: &State| s.doing(s.pane(id).unwrap()) == Some(Doing::Working);
        s.agent_says(id, Some(Doing::Working), "");
        s.poll_agents(&mut tx);
        assert!(working(&s));
        s.agent_stopped(id);
        assert!(!working(&s));
        s.agent_says(id, Some(Doing::Working), "");
        pane.feed(b"\x1b]133;D;0\x07\x1b]133;A\x07$ \x1b]133;B\x07");
        s.sync_visible();
        s.poll_agents(&mut tx);
        assert!(!working(&s));
    }
}
