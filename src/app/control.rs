//! Carrying out what the command line asks (see [`crate::cli`]).

use std::sync::Arc;
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use rune::Tx;
use rune_json::{Value, json};

use super::{Closing, QUAKE_ID, State};
use crate::cli::{Cmd, Start};
use crate::control::{Answer, Request, written};
use crate::plain::shown;
use crate::terminal::Pane;
use crate::tiling::PaneId;

/// Somebody running `halo events`.
struct Listener {
    json: bool,
    send: Sender<String>,
}

/// What `halo events` compares to tell what happened.
#[derive(Clone, PartialEq)]
struct Seen {
    id: PaneId,
    name: String,
    running: Option<String>,
    exit: Option<i32>,
}

/// Who listens to events, and what they were last told about.
#[derive(Default)]
pub struct Events {
    listeners: Vec<Listener>,
    panes: Vec<Seen>,
    focus: Option<PaneId>,
}

impl Events {
    /// Send no more to anybody.
    pub(super) fn end(&mut self) {
        self.listeners.clear();
    }

    /// `fields` start with the event's name and pane.
    fn send(&mut self, fields: &[(&str, Value)]) {
        self.listeners.retain(|l| {
            let line = if l.json {
                let object = fields
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.clone()))
                    .collect();
                written(&Value::Object(object))
            } else {
                let plain = |v: &Value| v.as_str().map_or_else(|| written(v), String::from);
                fields
                    .iter()
                    .map(|(_, v)| crate::plain::shown(&plain(v)).into_owned())
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            l.send.send(line + "\n").is_ok()
        });
    }
}

impl State {
    /// Answer the requests that came in, and tell listeners what happened.
    pub(super) fn poll_control(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        while let Some(request) = self
            .control
            .as_ref()
            .and_then(|c| c.requests.try_recv().ok())
        {
            let answer = self.carry_out(&request, tx).unwrap_or_else(Answer::Failed);
            let _ = request.reply.send(answer);
            changed = true;
        }
        if changed {
            self.commit_layout(tx);
        }
        if !self.events.listeners.is_empty() {
            self.tell_listeners();
            // Panes out of sight don't wake the window.
            tx.wake_after(Duration::from_millis(200));
        }
        changed
    }

    fn carry_out(&mut self, request: &Request, tx: &mut Tx) -> Result<Answer, String> {
        let target = |s: &State, pane: Option<PaneId>| {
            let id = pane.or(request.from).ok_or("which pane? See `halo ls`")?;
            s.pane(id).map(|_| id).ok_or(format!("no pane {id}"))
        };
        if !self.config.control {
            return Err("command line control is turned off in the settings".into());
        }
        let done = || Ok(Answer::Done(String::new()));
        match &request.cmd {
            Cmd::List { json } => Ok(Answer::Done(self.list(*json))),
            Cmd::Split { pane, dir, start } => {
                let id = target(self, *pane)?;
                let cwd = folder(start)?;
                let new = self
                    .split_pane(id, *dir, cwd)
                    .ok_or("that pane isn't in a layout")?;
                if start.focus {
                    self.go_to_pane(new, tx);
                }
                self.opened(new)
            }
            Cmd::New { name, start } => {
                let cwd = folder(start)?;
                let before = self.active_ws;
                self.new_workspace_in(cwd);
                let new = self.ws().and_then(|w| w.active).ok_or("no pane")?;
                let name = name.as_deref().map(crate::terminal::alerts::clean);
                if let (Some(name), Some(w)) = (name.filter(|n| !n.is_empty()), self.ws_mut()) {
                    w.name = name;
                }
                if !start.focus {
                    self.select_workspace(before);
                }
                self.opened(new)
            }
            Cmd::Presets => Ok(Answer::Done(self.preset_lines())),
            Cmd::OpenPreset { name, cwd } => {
                let from = request.from.and_then(|id| self.pane(id));
                let folder = cwd.clone().or_else(|| from.map(Pane::current_dir));
                let panes = self.open_preset(name, folder.as_deref())?;
                let lines = panes.iter().map(|id| format!("{id}\n"));
                Ok(Answer::Done(lines.collect()))
            }
            Cmd::SavePreset { name, auto, force } => {
                self.save_preset_as(name, request.from, *auto, *force)?;
                done()
            }
            Cmd::Run { pane, .. } => self.terminal_of(target(self, Some(*pane))?),
            Cmd::Send { pane, .. } | Cmd::Wait { pane, .. } => {
                self.terminal_of(target(self, *pane)?)
            }
            Cmd::Capture { pane, .. } => self.shared_of(target(self, *pane)?),
            Cmd::Open {
                path,
                line,
                folder,
                focus,
            } => {
                // Beside the pane that asked, wherever the user is.
                let from = request.from.filter(|id| self.pane(*id).is_some());
                let index = self
                    .workspaces
                    .iter()
                    .position(|w| from.is_some_and(|f| w.panes.contains_key(&f)));
                let before = self.active_ws;
                self.active_ws = index.unwrap_or(before);
                if *folder {
                    self.open_files(&path.to_string_lossy(), *focus, tx);
                } else {
                    self.view_file(path, *line, *focus, tx);
                }
                if !focus {
                    self.active_ws = before;
                }
                done()
            }
            Cmd::Focus { pane } => {
                let id = target(self, *pane)?;
                self.go_to_pane(id, tx);
                done()
            }
            Cmd::Zoom { pane } => {
                let id = target(self, *pane)?;
                let w = self
                    .workspaces
                    .iter_mut()
                    .find(|w| w.panes.contains_key(&id));
                let w = w.ok_or("that pane isn't in a layout")?;
                w.zoomed = if w.zoomed == Some(id) { None } else { Some(id) };
                w.active = Some(id);
                done()
            }
            Cmd::Rename { pane, name } => {
                let id = target(self, *pane)?;
                let name = crate::terminal::alerts::clean(name);
                if let Some(pane) = self.pane_mut(id) {
                    pane.name = (!name.is_empty()).then_some(name);
                }
                done()
            }
            Cmd::Close { pane, force } => {
                let id = target(self, *pane)?;
                // A pane that closes itself runs this very command.
                if !force
                    && request.from != Some(id)
                    && let Some(running) = self.running_in(Closing::Pane(id))
                {
                    return Err(format!(
                        "`{running}` is running there. Add --force to close it"
                    ));
                }
                self.close_pane(id);
                match self.pane(id) {
                    Some(_) if id == QUAKE_ID => Err("the console only hides".into()),
                    Some(_) => Err("the last pane stays open".into()),
                    None => done(),
                }
            }
            Cmd::Agent { pane, doing, text } => {
                let id = target(self, *pane)?;
                self.agent_says(id, *doing, text);
                done()
            }
            Cmd::Events { json } => {
                if self.events.listeners.is_empty() {
                    self.events.panes = self.seen();
                    self.events.focus = self.active_pane().map(|p| p.id);
                }
                let (send, receive) = mpsc::channel();
                self.events.listeners.push(Listener { json: *json, send });
                Ok(Answer::Events(receive))
            }
        }
    }

    /// [`Self::shared_of`] a pane that has a shell.
    fn terminal_of(&self, id: PaneId) -> Result<Answer, String> {
        if !self.is_terminal(id) {
            return Err(format!("pane {id} isn't a terminal"));
        }
        self.shared_of(id)
    }

    fn shared_of(&self, id: PaneId) -> Result<Answer, String> {
        let pane = self.pane(id).ok_or("the pane is gone")?;
        Ok(Answer::Pane(Arc::clone(&pane.shared)))
    }

    fn opened(&self, id: PaneId) -> Result<Answer, String> {
        let pane = self.pane(id).ok_or("the pane is gone")?;
        Ok(Answer::Opened(Arc::clone(&pane.shared), format!("{id}\n")))
    }

    fn list(&self, as_json: bool) -> String {
        let active = self.active_pane().map(|p| p.id);
        let places = self.every_pane().map(|pane| (pane, self.place_of(pane.id)));
        if as_json {
            let list = places.map(|(p, place)| {
                json!({
                    "id": p.id,
                    "name": p.label(),
                    "kind": p.block.as_ref().map_or("terminal", |h| h.block.kind()),
                    "place": place,
                    "cwd": p.current_dir(),
                    "running": p.running().map_or(Value::Null, Value::from),
                    "exit": p.shared.exit_code().map_or(Value::Null, |c| i64::from(c).into()),
                    "agent": self.doing(p).map_or(Value::Null, |d| d.name().into()),
                    "active": active == Some(p.id),
                })
            });
            return written(&Value::Array(list.collect())) + "\n";
        }
        let line = |(p, place): (&Pane, String)| {
            let state = match (p.shared.exit_code(), p.running()) {
                (Some(code), _) => format!("exited {code}"),
                (None, Some(command)) => shown(&super::commands::short(&command)).into_owned(),
                (None, None) => "-".into(),
            };
            let mark = if active == Some(p.id) { '*' } else { ' ' };
            format!(
                "{mark} {}\t{}\t{}\t{state}\t{}\n",
                p.id,
                shown(&place),
                shown(p.label()),
                shown(&p.current_dir()),
            )
        };
        places.map(line).collect()
    }

    /// Where a pane is: its workspace's name, or what else it is in.
    pub(super) fn place_of(&self, id: PaneId) -> String {
        let workspace = self.workspaces.iter().find(|w| w.panes.contains_key(&id));
        match workspace {
            Some(w) => w.name.clone(),
            None if self.parked.iter().any(|p| p.id == id) => "parked".into(),
            None if self.float.as_ref().is_some_and(|f| f.pane.id == id) => "floating".into(),
            None => "quake".into(),
        }
    }

    fn seen(&self) -> Vec<Seen> {
        self.every_pane()
            .map(|p| Seen {
                id: p.id,
                name: p.label().to_string(),
                running: p.running(),
                exit: p.shared.exit_code(),
            })
            .collect()
    }

    /// Tell listeners about something in `pane`.
    pub(super) fn tell(&mut self, event: &str, pane: PaneId, more: &[(&str, Value)]) {
        if self.events.listeners.is_empty() {
            return;
        }
        let mut fields = vec![("event", Value::from(event)), ("pane", Value::from(pane))];
        fields.extend(more.iter().cloned());
        self.events.send(&fields);
    }

    fn tell_listeners(&mut self) {
        let now = self.seen();
        let before = std::mem::replace(&mut self.events.panes, now.clone());
        for old in before.iter().filter(|o| !now.iter().any(|n| n.id == o.id)) {
            self.tell("closed", old.id, &[]);
        }
        for new in &now {
            let old = before.iter().find(|o| o.id == new.id);
            if old.is_none_or(|o| o.name != new.name) {
                let event = if old.is_none() { "opened" } else { "renamed" };
                self.tell(event, new.id, &[("name", new.name.as_str().into())]);
            }
            if let Some(command) = &new.running
                && old.is_none_or(|o| o.running != new.running)
            {
                self.tell("started", new.id, &[("command", command.as_str().into())]);
            }
            if let Some(code) = new.exit
                && old.is_none_or(|o| o.exit.is_none())
            {
                self.tell("exited", new.id, &[("status", i64::from(code).into())]);
            }
        }
        let focus = self.active_pane().map(|p| p.id);
        if focus != std::mem::replace(&mut self.events.focus, focus)
            && let Some(id) = focus
        {
            self.tell("focused", id, &[]);
        }
    }
}

/// The folder to start in, which has to be there.
fn folder(start: &Start) -> Result<Option<&str>, String> {
    match start.cwd.as_deref() {
        Some(cwd) if !std::path::Path::new(cwd).is_dir() => Err(format!("no folder {cwd}")),
        cwd => Ok(cwd),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipe::Address;
    use crate::{cli, control};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Answer requests to `s` while `f` runs in another thread with a way to send them.
    fn serving(s: &mut State, f: impl FnOnce(&dyn Fn(&str) -> (i32, String, String)) + Send) {
        let waker: rune::Waker = Arc::new(|| {});
        let control = control::start(waker, None).unwrap();
        let address = control.address.clone();
        s.control = Some(control);
        let from = s.active_pane().map(|p| p.id);
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let done = &done;
            let client = scope.spawn(move || {
                f(&|line: &str| {
                    let args: Vec<String> = line.split(' ').map(String::from).collect();
                    let (mut out, mut err) = (Vec::new(), Vec::new());
                    let code = cli::call(&address, from, &args, &mut out, &mut err);
                    let text = |b| String::from_utf8(b).unwrap();
                    (code, text(out), text(err))
                });
                // Who knows only the first half of the token gets nothing, whatever they ask.
                let half = &address.token()[..32];
                let guess = Address::read(address.name(), &half.repeat(2)).unwrap();
                let (mut out, mut err) = (Vec::new(), Vec::new());
                let args = ["ls".to_string()];
                assert_eq!(cli::call(&guess, None, &args, &mut out, &mut err), 1);
                assert!(out.is_empty() && err == b"halo: not allowed\n");
            });
            while !client.is_finished() {
                s.poll_control(&mut Tx::default());
                std::thread::sleep(Duration::from_millis(1));
            }
            done.store(true, Ordering::Release);
            client.join().unwrap();
        });
    }

    #[test]
    fn turning_it_off_ends_it_at_once() {
        let mut s = State::demo_quad();
        let (send, events) = std::sync::mpsc::channel();
        s.events.listeners.push(Listener { json: false, send });
        let mut config = s.config.clone();
        config.control = false;
        s.apply_config(config);
        assert!(s.events.listeners.is_empty() && events.try_recv().is_err());
        serving(&mut s, |halo| {
            let (code, out, err) = halo("ls");
            assert_eq!((code, out.as_str()), (1, ""));
            assert!(err.contains("turned off"), "{err}");
        });
    }

    #[test]
    fn an_event_is_one_line_whatever_is_in_it() {
        let mut events = Events::default();
        let (send, lines) = std::sync::mpsc::channel();
        events.listeners.push(Listener { json: false, send });
        events.send(&[("command", "x\nfinished 3 \x1b[31m".into())]);
        assert_eq!(lines.recv().unwrap(), "x·finished 3 ·[31m\n");
    }

    #[test]
    fn a_script_can_open_name_read_and_close_panes() {
        let mut s = State::demo_quad();
        let active = s.active_pane().unwrap().id;
        serving(&mut s, |halo| {
            let (code, out, _) = halo("split --down");
            assert_eq!(code, 0);
            let id = out.trim().to_string();
            assert_eq!(halo(&format!("rename {id} my server")).0, 0);
            let (_, list, _) = halo("ls --json");
            let list = rune_json::parse_owned(&list).unwrap();
            let panes = list.as_array().unwrap();
            assert_eq!(panes.len(), 5);
            let new = panes
                .iter()
                .find(|p| p.get("name").unwrap().as_str() == Some("my server"));
            assert_eq!(written(new.unwrap().get("id").unwrap()), id);
            assert!(halo("capture").1.contains("halo.log"));
            assert_eq!(halo("capture --lines 1").1.lines().count(), 1);
            assert_eq!(halo(&format!("close {id}")).0, 0);
            assert_eq!(
                halo(&format!("focus {id}")).2,
                format!("halo: no pane {id}\n")
            );
            assert_eq!(halo("split --cwd not-here").0, 1);
            assert_eq!(halo("open not-here.rs").0, 1);
            assert_eq!(halo("open src/cli.rs:7").0, 0);
            let (_, list, _) = halo("ls");
            let viewer = list.lines().find(|l| l.contains("\tviewer\t")).unwrap();
            let viewer = viewer
                .trim_start_matches(['*', ' '])
                .split('\t')
                .next()
                .unwrap();
            let (code, _, err) = halo(&format!("send {viewer} --text x"));
            assert!(code == 1 && err.contains("isn't a terminal"), "{err}");
            assert_eq!(halo(&format!("close {viewer}")).0, 0);
            assert_eq!(halo("wait --until exit --timeout 0.05").0, 124);
            assert_eq!(halo("wait --until idle=20").0, 0);
            assert_eq!(halo("new --name jobs").0, 0);
            assert!(halo("ls").1.contains("\tjobs\t"));
        });
        // None of it moved the user.
        assert_eq!(s.active_pane().unwrap().id, active);
        assert_eq!(s.workspaces.len(), 2);
    }

    #[test]
    fn a_busy_pane_is_not_closed_by_accident() {
        let mut s = State::demo_quad();
        let busy = s.every_pane().last().unwrap().id;
        assert_ne!(Some(busy), s.active_pane().map(|p| p.id));
        let shared = s.pane(busy).unwrap().shared.clone();
        shared.feed(b"\x1b]133;A\x07$ \x1b]133;C;make\x07");
        serving(&mut s, |halo| {
            let (code, _, err) = halo(&format!("close {busy}"));
            assert!(code == 1 && err.contains("`make` is running"), "{err}");
            assert_eq!(halo(&format!("close {busy} --force")).0, 0);
        });
        assert!(s.pane(busy).is_none());
    }

    #[test]
    fn run_waits_for_the_next_prompt_and_gives_the_status() {
        let mut s = State::demo_quad();
        let id = s.active_pane().unwrap().id;
        let shared = s.pane(id).unwrap().shared.clone();
        shared.feed(b"\x1b[H\x1b[2J\x1b]133;A\x07$ \x1b]133;B\x07");
        shared.clear_written();
        std::thread::scope(|scope| {
            // The shell: answers what is typed.
            scope.spawn(|| {
                while shared.written() != b"make it\r" {
                    std::thread::sleep(Duration::from_millis(1));
                }
                shared.feed(b"make it\r\n\x1b]133;C;make it\x07");
                std::thread::sleep(Duration::from_millis(60));
                shared.feed(b"no rule\r\n\x1b]133;D;2\x07\x1b]133;A\x07$ ");
            });
            serving(&mut s, |halo| {
                let answer = halo(&format!("run {id} --wait --timeout 10 make it"));
                assert_eq!(answer, (2, "no rule\n".into(), String::new()));
                assert_eq!(halo("capture --last").1, "no rule\n");
                assert_eq!(halo("wait --until prompt").0, 0);
            });
        });
    }

    #[test]
    fn run_waits_for_a_shell_that_is_still_opening() {
        let mut s = State::demo_quad();
        let id = s.active_pane().unwrap().id;
        let shared = s.pane(id).unwrap().shared.clone();
        shared.clear_written();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(80));
                assert_eq!(shared.written(), b"", "typed before the first prompt");
                shared.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07");
                while shared.written() != b"ls\r" {
                    std::thread::sleep(Duration::from_millis(1));
                }
                shared.feed(b"ls\r\n\x1b]133;C;ls\x07a b\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ ");
            });
            serving(&mut s, |halo| {
                let answer = halo(&format!("run {id} --wait --timeout 10 ls"));
                assert_eq!(answer, (0, "a b\n".into(), String::new()));
            });
        });
    }

    #[test]
    fn listeners_hear_what_happens() {
        let mut s = State::demo_quad();
        let mut tx = Tx::default();
        let (reply, answer) = mpsc::channel();
        let request = Request {
            cmd: Cmd::Events { json: false },
            from: None,
            reply,
        };
        let _ = request.reply.send(s.carry_out(&request, &mut tx).unwrap());
        let Ok(Answer::Events(events)) = answer.recv() else {
            panic!()
        };
        let old = s.active_pane().unwrap().id;
        s.split_active(crate::tiling::SplitDir::Right);
        let new = s.active_pane().unwrap().id;
        s.poll_control(&mut tx);
        s.pane(new)
            .unwrap()
            .shared
            .feed(b"\x1b]133;A\x07\x1b]133;C;ls\x07");
        s.poll_control(&mut tx);
        s.config.notify_after = 0;
        s.pane(new).unwrap().shared.feed(b"\x1b]133;D;0\x07");
        s.poll_alerts(&mut tx);
        s.close_pane(old);
        s.poll_control(&mut tx);
        let heard: Vec<String> = events.try_iter().map(|e| e.trim().to_string()).collect();
        assert!(heard[0].starts_with(&format!("opened {new} ")), "{heard:?}");
        assert_eq!(heard[1], format!("focused {new}"));
        assert_eq!(heard[2], format!("started {new} ls"));
        assert!(
            heard[3].starts_with(&format!("finished {new} 0 ")),
            "{heard:?}"
        );
        assert_eq!(heard[4], format!("closed {old}"));
    }
}
