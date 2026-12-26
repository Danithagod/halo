//! The "needs you" list: what happened in panes nobody was looking at.

use std::time::Duration;

use rune::Tx;
use rune_json::Value;

use super::picker::PickItem;
use super::{QUAKE_ID, State};
use crate::notify;
use crate::terminal::Pane;
use crate::terminal::alerts::Alert;
use crate::terminal::commands::duration_label;
use crate::theme::TabsShow;
use crate::tiling::PaneId;

/// Entries kept. The oldest go first.
const MAX: usize = 50;

/// Something that happened in a pane, until the pane is looked at.
#[derive(Clone, Debug)]
pub struct Need {
    pub pane: PaneId,
    pub text: String,
    /// When it happened, in app time.
    pub at: f64,
    /// It was also sent to the desktop.
    posted: bool,
}

impl State {
    /// The pane that has the user's attention, if the window does.
    fn attended(&self) -> Option<PaneId> {
        self.in_front()
            .then(|| self.active_pane().map(|p| p.id))
            .flatten()
    }

    fn in_view(&self, id: PaneId) -> bool {
        self.in_front()
            && (self.float.as_ref().is_some_and(|f| f.pane.id == id)
                || self.quake_shown() && id == QUAKE_ID
                || self
                    .ws()
                    .is_some_and(|w| w.panes.contains_key(&id) && w.zoomed.is_none_or(|z| z == id)))
    }

    /// Read what the panes have to say, and forget what has been seen. Returns whether anything
    /// on screen changes.
    pub(super) fn poll_alerts(&mut self, tx: &mut Tx) -> bool {
        let mut news: Vec<(PaneId, Option<Alert>)> = Vec::new();
        let mut changed = false;
        for pane in self.all_panes() {
            if pane.view.note_bells(pane.shared.bells()) {
                changed = true;
                news.push((pane.id, None));
            }
            news.extend(
                pane.shared
                    .take_alerts()
                    .into_iter()
                    .map(|a| (pane.id, Some(a))),
            );
        }
        for (pane, alert) in news {
            changed |= self.note_alert(pane, alert);
        }
        if let Some(pane) = notify::clicked() {
            tx.focus_window("main");
            self.go_to_pane(pane, tx);
            changed = true;
        }
        if !self.needs.is_empty() {
            let seen = self.attended();
            let there: Vec<PaneId> = self.every_pane().map(|p| p.id).collect();
            changed |= self.drop_needs(|n| Some(n.pane) == seen || !there.contains(&n.pane));
        }
        changed
    }

    /// Note where the panes are and what they run, also those out of sight. Returns whether
    /// something on screen shows it.
    pub(super) fn poll_places(&mut self) -> bool {
        let mut changed = false;
        for pane in self.all_panes() {
            if let Some((cwd, command)) = pane.shared.take_place() {
                changed |= pane.view.cwd != cwd || pane.view.command != command;
                (pane.view.cwd, pane.view.command) = (cwd, command);
            }
        }
        let tabs = self.chrome.side_tabs() && self.chrome.tabs_show != TabsShow::Names;
        changed && (tabs || self.overview.is_some())
    }

    /// `alert` came from `pane`, or its bell rang.
    fn note_alert(&mut self, id: PaneId, alert: Option<Alert>) -> bool {
        let in_view = self.in_view(id);
        match &alert {
            Some(Alert::Message(text)) => {
                self.tell("message", id, &[("text", text.as_str().into())]);
            }
            Some(Alert::Finished {
                command,
                status,
                took,
            }) => {
                let status = status.map_or(Value::Null, |s| i64::from(s).into());
                let took = Value::from(took.as_millis() as u64);
                let fields = [
                    ("status", status),
                    ("ms", took),
                    ("command", command.as_str().into()),
                ];
                self.tell("finished", id, &fields);
                if let Some(folder) = self.pane(id).map(Pane::current_dir) {
                    self.branch_changed(Some(&folder));
                }
            }
            None => self.tell("bell", id, &[]),
        }
        if self.agent_alert(id, alert.as_ref()) {
            return true;
        }
        let desktop = alert.is_some();
        let text = match alert {
            // The badge on the pane says it.
            None if in_view => return false,
            None => "rang the bell".to_string(),
            Some(Alert::Finished {
                command,
                status,
                took,
            }) => {
                let after = Duration::from_secs(self.config.notify_after as u64);
                if in_view || took < after {
                    return false;
                }
                let took = duration_label(took);
                let command = super::commands::short(&command);
                match status {
                    Some(0) => format!("{command} finished in {took}"),
                    Some(n) => format!("{command} failed with {n} after {took}"),
                    None => format!("{command} ended after {took}"),
                }
            }
            Some(Alert::Message(text)) => text,
        };
        self.announce(id, text, desktop)
    }

    /// List `text` about a pane that is out of sight, and show it. On the desktop too if
    /// `desktop` and Halo isn't in front.
    pub(super) fn announce(&mut self, id: PaneId, text: String, desktop: bool) -> bool {
        let in_view = self.in_view(id);
        if !self.config.notify {
            return false;
        }
        let Some(pane) = self.pane(id) else {
            return false;
        };
        let label = pane.label().to_string();
        if self.in_front() && desktop {
            self.set_toast(format!("{label}: {text}"));
        }
        if in_view {
            return true;
        }
        let mut posted = false;
        if !self.in_front()
            && self.config.desktop_notifications
            && desktop
            && let Some(waker) = &self.waker
        {
            let place = self
                .workspaces
                .iter()
                .find(|w| w.panes.contains_key(&id))
                .map_or(String::new(), |w| format!(" · {}", w.name));
            notify::post(waker, id, format!("{label}{place}"), text.clone());
            posted = true;
        }
        // The same thing again only moves to the top. An agent has one thing to say at a time.
        let agent = self.agents.contains_key(&id);
        self.needs
            .retain(|n| n.pane != id || !agent && n.text != text);
        if self.needs.len() == MAX {
            self.needs.remove(0);
        }
        self.needs.push(Need {
            pane: id,
            text,
            at: self.now,
            posted,
        });
        self.recompute_picker();
        true
    }

    /// Forget the entries `gone` picks.
    fn drop_needs(&mut self, gone: impl Fn(&Need) -> bool) -> bool {
        let before = self.needs.len();
        let (dropped, kept) = std::mem::take(&mut self.needs)
            .into_iter()
            .partition(|n| gone(n));
        self.needs = kept;
        let dropped: Vec<Need> = dropped;
        if let Some(waker) = &self.waker {
            for need in dropped.iter().filter(|n| n.posted) {
                notify::remove(waker, need.pane);
            }
        }
        if self.needs.len() == before {
            return false;
        }
        self.recompute_picker();
        true
    }

    /// Take away the notifications still on the desktop, as Halo is closing.
    pub(super) fn take_back_notifications(&self) {
        let mut posted = self
            .needs
            .iter()
            .filter(|n| n.posted)
            .map(|n| n.pane)
            .peekable();
        if let (Some(waker), true) = (&self.waker, posted.peek().is_some()) {
            notify::finish(waker, posted);
        }
    }

    pub(super) fn dismiss_needs(&mut self, pane: PaneId) {
        self.drop_needs(|n| n.pane == pane);
    }

    /// The list, newest first.
    pub(super) fn need_items(&self) -> Vec<PickItem> {
        let label = |id| {
            self.pane(id)
                .map_or(String::new(), |p| p.label().to_string())
        };
        let needs = self
            .needs
            .iter()
            .rev()
            .map(|n| (n.pane, n.text.as_str(), n.at));
        needs
            .chain(self.agents_left())
            .map(|(pane, text, at)| PickItem {
                id: pane.to_string(),
                label: label(pane),
                detail: text.into(),
                tag: ago(self.now - at),
            })
            .collect()
    }
}

fn ago(seconds: f64) -> String {
    match seconds.max(0.0) as u64 {
        0..60 => "now".into(),
        s @ 60..3600 => format!("{} min", s / 60),
        s @ 3600..86400 => format!("{} h", s / 3600),
        s => format!("{} d", s / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::PickerKind;

    /// Two workspaces; the panes of the first are out of sight.
    fn away() -> (State, PaneId, PaneId) {
        let mut s = State::demo_quad();
        let hidden = s.active_pane().unwrap().id;
        s.new_workspace();
        let shown = s.active_pane().unwrap().id;
        (s, hidden, shown)
    }

    fn say(s: &mut State, pane: PaneId, bytes: &str) {
        s.pane(pane).unwrap().shared.feed(bytes.as_bytes());
        s.poll_alerts(&mut Tx::default());
    }

    #[test]
    fn a_message_out_of_sight_waits_until_its_pane_is_opened() {
        let (mut s, hidden, shown) = away();
        say(&mut s, hidden, "\x1b]9;tests passed\x07");
        assert_eq!(
            (s.needs.len(), s.needs[0].text.as_str()),
            (1, "tests passed")
        );
        assert!(s.toast.as_ref().unwrap().text.ends_with("tests passed"));
        // In view, it is only shown.
        say(&mut s, shown, "\x1b]9;hello\x07");
        assert_eq!(s.needs.len(), 1);
        assert!(s.toast.as_ref().unwrap().text.ends_with("hello"));
        let mut tx = Tx::default();
        s.open_picker(PickerKind::Needs, &mut tx);
        assert_eq!(s.picker.as_ref().unwrap().items.len(), 1);
        s.picker_run(&mut tx);
        assert_eq!(s.active_pane().unwrap().id, hidden);
        s.poll_alerts(&mut tx);
        assert!(s.needs.is_empty());
    }

    #[test]
    fn only_slow_commands_out_of_sight_are_announced() {
        let (mut s, hidden, shown) = away();
        let run = "\x1b]133;A\x07$ \x1b]133;B\x07make\r\n\x1b]133;C;make\x07\x1b]133;D;2\x07";
        say(&mut s, hidden, run);
        assert!(s.needs.is_empty());
        s.config.notify_after = 0;
        say(&mut s, shown, run);
        assert!(s.needs.is_empty());
        say(&mut s, hidden, run);
        assert!(
            s.needs[0].text.starts_with("make failed with 2"),
            "{}",
            s.needs[0].text
        );
        // The window isn't in front, so nothing is in view.
        s.window_focused = false;
        say(&mut s, shown, run);
        assert_eq!(s.needs.len(), 2);
        s.window_focused = true;
        s.poll_alerts(&mut Tx::default());
        assert_eq!(s.needs.iter().map(|n| n.pane).collect::<Vec<_>>(), [hidden]);
    }

    #[test]
    fn entries_go_with_their_pane_and_can_be_turned_off() {
        let (mut s, hidden, _) = away();
        say(&mut s, hidden, "\x07");
        assert_eq!(s.needs[0].text, "rang the bell");
        s.close_pane(hidden);
        s.poll_alerts(&mut Tx::default());
        assert!(s.needs.is_empty());
        let (mut s, hidden, _) = away();
        s.config.notify = false;
        say(&mut s, hidden, "\x1b]777;notify;a;b\x07");
        assert!(s.needs.is_empty() && s.toast.is_none());
    }
}
