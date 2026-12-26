//! The order of workspaces, and the overview that shows all of them at once.

use rune::{Drag, Key, KeyEvent, Phase, Tx};

use super::{Closing, State, WorkspaceId};
use crate::palette::Action;
use crate::terminal::Pane;

/// The least width of a workspace's card, and the gap between two.
pub const CARD_MIN: f32 = 220.0;
pub const CARD_GAP: f32 = 16.0;
/// The space around the cards.
pub const MARGIN: f32 = 24.0;

/// Lines of a terminal kept for its card, and letters of each.
const LINES: usize = 20;
const LINE_MAX: u16 = 90;

impl State {
    // ── Order ───────────────────────────────────────────────────────────────

    /// Put a workspace at place `to`, or last. Returns whether that moved it.
    pub fn move_workspace(&mut self, id: WorkspaceId, to: usize) -> bool {
        let place = |s: &Self, id: WorkspaceId| s.workspaces.iter().position(|w| w.id == id);
        let to = to.min(self.workspaces.len().saturating_sub(1));
        let Some(from) = place(self, id).filter(|&from| from != to) else {
            return false;
        };
        let active = self.ws().map(|w| w.id);
        let w = self.workspaces.remove(from);
        self.workspaces.insert(to, w);
        self.active_ws = active.and_then(|id| place(self, id)).unwrap_or(0);
        true
    }

    /// Move the workspace on screen one place on, or back.
    pub fn shift_workspace(&mut self, by: isize) {
        if let Some(id) = self.ws().map(|w| w.id) {
            let to = self.active_ws.saturating_add_signed(by);
            self.move_workspace(id, to);
        }
    }

    /// A drag on a workspace's vertical tab. The others make room as it passes them.
    pub fn drag_side_tab(&mut self, id: WorkspaceId, d: &mut Drag, tx: &mut Tx) {
        let Some(at) = self.workspaces.iter().position(|w| w.id == id) else {
            return;
        };
        match d.phase {
            // Where it goes back to if the drag is called off.
            Phase::Down => d.data = at as f32,
            Phase::Move => {
                let to = self.side_place(at, d.window[1]);
                if self.move_workspace(id, to) {
                    self.show_workspace(id, tx);
                }
            }
            Phase::Up if d.cancelled() => {
                self.move_workspace(id, d.data as usize);
                self.commit_layout(tx);
            }
            Phase::Up => {}
        }
    }

    /// Where the workspace at place `at` belongs with the pointer at `y`: past every tab whose
    /// middle it has passed.
    fn side_place(&self, at: usize, y: f32) -> usize {
        let middle = |i: usize| {
            let [_, top, _, h] = *self.tab_rects.get(&self.workspaces.get(i)?.id)?;
            Some(top + h / 2.0)
        };
        let mut to = at;
        while middle(to + 1).is_some_and(|m| y > m) {
            to += 1;
        }
        while to <= at && to > 0 && middle(to - 1).is_some_and(|m| y < m) {
            to -= 1;
        }
        to
    }

    // ── Overview ────────────────────────────────────────────────────────────

    pub fn toggle_overview(&mut self, tx: &mut Tx) {
        let open = self.overview.is_none();
        self.leave_cards();
        self.picker = None;
        self.overview = open.then_some(self.active_ws);
        self.overview_lines.clear();
        if open {
            let panes = self.workspaces.iter().flat_map(|w| w.panes.values());
            self.overview_lines = panes
                .filter(|p| p.block.is_none())
                .map(|p| (p.id, last_lines(p)))
                .collect();
        }
        self.commit_layout(tx);
    }

    /// Cards next to each other, the one for a new workspace among them.
    pub fn overview_columns(&self) -> usize {
        let [x, _, w, _] = self.stage_rect;
        let width = if w > 0.0 { x + w } else { 1280.0 };
        let fit = (width - 2.0 * MARGIN + CARD_GAP) / (CARD_MIN + CARD_GAP);
        let square = ((self.workspaces.len() + 1) as f32).sqrt().ceil();
        square.min(fit.floor()).max(1.0) as usize
    }

    /// Go to the workspace of a card. The last card makes a new one.
    pub fn overview_take(&mut self, card: usize, tx: &mut Tx) {
        self.overview = None;
        if card < self.workspaces.len() {
            self.select_workspace(card);
        } else {
            self.new_workspace();
        }
        self.commit_layout(tx);
    }

    /// A key while the overview is open. It takes all of them.
    pub(super) fn overview_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(now) = self.overview else {
            return false;
        };
        let count = self.workspaces.len();
        // Another program may have closed some.
        let now = now.min(count);
        let columns = self.overview_columns();
        let m = ev.mods;
        let next = match ev.key {
            Key::Escape => {
                self.overview = None;
                self.commit_layout(tx);
                return true;
            }
            _ if self.keymap.direct(ev) == Some(Action::Overview) => {
                self.toggle_overview(tx);
                return true;
            }
            _ if m.ctrl || m.alt || m.cmd => return true,
            Key::Enter => {
                self.overview_take(now, tx);
                return true;
            }
            Key::Delete => {
                if let Some(id) = self.workspaces.get(now).map(|w| w.id)
                    && count > 1
                {
                    self.close(Closing::Workspace(id), tx);
                }
                return true;
            }
            Key::Left => now.saturating_sub(1),
            Key::Right | Key::Tab => (now + 1).min(count),
            Key::Up => now.checked_sub(columns).unwrap_or(now),
            // From above an incomplete last row, to its end.
            Key::Down if now / columns < count / columns => (now + columns).min(count),
            Key::Home => 0,
            Key::End => count,
            _ => {
                let digit = super::chord_char(ev).and_then(|c| c.to_digit(10));
                if let Some(n @ 1..) = digit.map(|n| n as usize)
                    && n <= count
                {
                    self.overview_take(n - 1, tx);
                }
                return true;
            }
        };
        let arrow = matches!(ev.key, Key::Left | Key::Right | Key::Up | Key::Down);
        if m.shift && arrow && now < count {
            // Take the workspace along.
            let next = next.min(count - 1);
            let id = self.workspaces[now].id;
            self.move_workspace(id, next);
            self.overview = Some(next);
            self.commit_layout(tx);
        } else {
            self.overview = Some(next);
            tx.instant();
        }
        let card = self.overview.and_then(|i| self.workspaces.get(i));
        tx.scroll_into_view(card.map_or("card-new".into(), |w| format!("card-{}", w.id.0)));
        true
    }
}

/// The last lines with something in them on a terminal's screen.
fn last_lines(pane: &Pane) -> Vec<String> {
    pane.shared.with_parser(|p| {
        let rows = p.screen().rows(0, LINE_MAX);
        let mut lines: Vec<String> = rows
            .map(|line| line.trim_end().to_string())
            .filter(|line| !line.is_empty())
            .collect();
        lines.split_off(lines.len().saturating_sub(LINES))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(s: &State) -> Vec<&str> {
        s.workspaces.iter().map(|w| w.name.as_str()).collect()
    }

    fn key(key: Key, shift: bool) -> KeyEvent {
        let mods = rune::Mods {
            shift,
            ..Default::default()
        };
        KeyEvent { key, mods }
    }

    #[test]
    fn workspaces_change_places_and_the_shown_one_stays() {
        let mut s = State::demo_workspaces();
        let mut tx = Tx::default();
        assert_eq!(names(&s), ["core", "shell", "scratch"]);
        let core = s.workspaces[0].id;
        s.select_workspace(1);
        assert!(s.move_workspace(core, 2));
        assert_eq!(names(&s), ["shell", "scratch", "core"]);
        assert_eq!(s.ws().unwrap().name, "shell");
        assert!(!s.move_workspace(core, 99), "it is the last already");
        assert!(!s.move_workspace(WorkspaceId(u64::MAX), 0));

        assert!(s.run_action(Action::MoveWorkspaceForward, &mut tx));
        assert_eq!(names(&s), ["scratch", "shell", "core"]);
        for _ in 0..3 {
            assert!(s.run_action(Action::MoveWorkspaceBack, &mut tx));
        }
        assert_eq!(names(&s), ["shell", "scratch", "core"]);
        assert_eq!(s.active_ws, 0);
    }

    #[test]
    fn a_side_tab_passes_those_whose_middle_the_pointer_has() {
        let mut s = State::demo_workspaces();
        let rect = |y: f32, h: f32| [0.0, y, 200.0, h];
        s.tab_rects = (s.workspaces.iter())
            .zip([rect(0.0, 30.0), rect(30.0, 100.0), rect(130.0, 30.0)])
            .map(|(w, r)| (w.id, r))
            .collect();
        let to: Vec<usize> = [10.0, 70.0, 90.0, 150.0, 900.0]
            .iter()
            .map(|&y| s.side_place(0, y))
            .collect();
        assert_eq!(to, [0, 0, 1, 2, 2]);
        let to: Vec<usize> = [150.0, 90.0, 70.0, 5.0, -50.0]
            .iter()
            .map(|&y| s.side_place(2, y))
            .collect();
        assert_eq!(to, [2, 2, 1, 0, 0]);
    }

    #[test]
    fn the_overview_moves_picks_reorders_and_closes() {
        let mut s = State::demo_workspaces();
        let mut tx = Tx::default();
        assert!(s.run_action(Action::Overview, &mut tx));
        assert_eq!((s.overview, s.overview_columns()), (Some(0), 2));
        // Terminals in other workspaces show their last lines too.
        let other = s.workspaces[1].active.unwrap();
        assert!(s.overview_lines[&other].iter().any(|l| l.contains("plan")));
        let mut press = |s: &mut State, k: Key, shift: bool| {
            assert!(super::super::on_key_capture(s, &key(k, shift), &mut tx));
        };
        // Two rows of two: three workspaces and the card for a new one.
        for (k, at) in [
            (Key::Left, 0),
            (Key::Right, 1),
            (Key::Down, 3),
            (Key::Down, 3),
            (Key::Up, 1),
            (Key::Home, 0),
            (Key::End, 3),
            (Key::Home, 0),
        ] {
            press(&mut s, k, false);
            assert_eq!(s.overview, Some(at));
        }
        press(&mut s, Key::Down, true);
        assert_eq!(names(&s), ["shell", "scratch", "core"]);
        assert_eq!((s.overview, s.active_ws), (Some(2), 2));
        press(&mut s, Key::Text("2".into()), false);
        assert_eq!((s.overview, s.active_ws), (None, 1));

        s.toggle_overview(&mut Tx::default());
        press(&mut s, Key::Escape, false);
        assert_eq!((s.overview, s.active_ws), (None, 1));
        // The last card makes a new one, and Delete closes one.
        s.toggle_overview(&mut Tx::default());
        press(&mut s, Key::End, false);
        press(&mut s, Key::Enter, false);
        assert_eq!((s.workspaces.len(), s.active_ws), (4, 3));
        s.toggle_overview(&mut Tx::default());
        press(&mut s, Key::Delete, false);
        assert_eq!(names(&s), ["shell", "scratch", "core"]);
        assert_eq!(s.overview, Some(3));
    }
}
