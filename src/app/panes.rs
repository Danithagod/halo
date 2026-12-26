//! Panes away from the layout: closed ones that can come back, parked ones, the floating one,
//! and dragging a pane somewhere else.

use std::time::Duration;

use rune::{Drag, Phase, Tx};

use super::{QUAKE_ID, State, Workspace, WorkspaceId, blocks};
use crate::block::{self, Held};
use crate::palette::Action;
use crate::terminal::pty::PaneShared;
use crate::terminal::{Pane, TerminalView};
use crate::tiling::{PaneId, Shape, Side, TileTree};

/// How long the shell of a closed pane keeps running, in seconds.
const CLOSED_LIFE: f64 = 30.0;
/// Closed panes and workspaces remembered.
const CLOSED_MAX: usize = 10;
/// Smallest floating pane, and how much of it stays inside the stage.
const FLOAT_MIN: [f32; 2] = [240.0, 120.0];

/// A closed pane or workspace.
pub(super) struct Closed {
    what: ClosedItem,
    /// When its shells are ended. `None` once they are.
    until: Option<f64>,
}

enum ClosedItem {
    Pane {
        pane: Box<Pane>,
        from: Place,
    },
    Workspace {
        index: usize,
        workspace: Box<Workspace>,
    },
}

impl ClosedItem {
    fn panes(&mut self) -> Vec<&mut Pane> {
        match self {
            ClosedItem::Pane { pane, .. } => vec![pane],
            ClosedItem::Workspace { workspace, .. } => workspace.panes.values_mut().collect(),
        }
    }
}

/// Where a pane was.
enum Place {
    /// In a workspace, whose layout with and without it is kept.
    Tile {
        workspace: WorkspaceId,
        before: TileTree,
        after: Option<Shape>,
    },
    /// Above the layout, in this rect.
    Float([f32; 4]),
    Parked,
}

/// The pane above the layout.
pub struct Float {
    pub pane: Pane,
    /// Position and size in the stage, in points.
    pub rect: [f32; 4],
    pub focused: bool,
}

/// A pane header being dragged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneDrag {
    pub pane: PaneId,
    pub target: Option<Target>,
}

/// Where a dragged pane would land.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// On `side` of a pane, or in its place when there is no side. `rect` is the area it would
    /// take, in fractions of the stage.
    Pane {
        pane: PaneId,
        side: Option<Side>,
        rect: [f32; 4],
    },
    /// In another workspace, by index.
    Workspace(usize),
}

/// The text size may have changed since the pane was last laid out, so measure it again.
fn shown_again(pane: &mut Pane) {
    pane.rect = [0.0; 4];
    pane.view.invalidate_rows();
}

impl State {
    /// Take a pane out of the layout. Refuses the last pane of a workspace.
    fn detach(&mut self, id: PaneId) -> Option<(Pane, Place)> {
        let w = self
            .workspaces
            .iter_mut()
            .find(|w| w.panes.contains_key(&id))?;
        if w.tree.leaf_count() < 2 {
            return None;
        }
        // Its marks belong to the bar, which closes.
        if self.find == Some(id) {
            self.close_find();
        }
        let w = (self.workspaces.iter_mut()).find(|w| w.panes.contains_key(&id))?;
        let before = w.tree.clone();
        let order = w.tree.pane_ids();
        let index = order.iter().position(|p| *p == id)?;
        w.tree.close(w.tree.leaf_node(id)?);
        let pane = w.panes.remove(&id)?;
        w.zoomed = None;
        let left = w.tree.pane_ids();
        if w.active == Some(id) {
            w.active = left.get(index.min(left.len() - 1)).copied();
        }
        let place = Place::Tile {
            workspace: w.id,
            before,
            after: w.tree.shape(),
        };
        self.ime_preedit.clear();
        Some((pane, place))
    }

    /// Put a pane beside `target` in the current workspace and focus it. A target that is no tile
    /// there, as it floats or was closed, leaves it beside the active one.
    pub(super) fn attach(&mut self, mut pane: Pane, target: Option<PaneId>, side: Side) {
        let (leaf, split) = (self.alloc_node(), self.alloc_node());
        let id = pane.id;
        shown_again(&mut pane);
        let Some(w) = self.ws_mut() else { return };
        let first = w.tree.pane_ids().first().copied();
        let target = [target, w.active, first]
            .into_iter()
            .find_map(|t| w.tree.leaf_node(t?));
        match target {
            Some(target) => {
                w.tree.insert_beside(target, side, id, leaf, split);
            }
            None => w.tree = TileTree::new(leaf, id),
        }
        w.panes.insert(id, pane);
        w.active = Some(id);
        w.zoomed = None;
        self.unfocus_float();
    }

    // ── Closing and reopening ───────────────────────────────────────────────

    /// Close the active pane without asking.
    #[cfg(test)]
    pub fn drop_active(&mut self) {
        if let Some(id) = self.active_pane().map(|p| p.id) {
            self.close_pane(id);
        }
    }

    /// Close workspace `index` and every pane in it. The last workspace stays open.
    pub fn close_workspace(&mut self, index: usize) {
        if self.workspaces.len() < 2 || index >= self.workspaces.len() {
            return;
        }
        let _ = self.close_find();
        let workspace = Box::new(self.workspaces.remove(index));
        if self.active_ws > index || self.active_ws == self.workspaces.len() {
            self.active_ws -= 1;
        }
        self.ime_preedit.clear();
        self.remember(ClosedItem::Workspace { index, workspace });
    }

    fn remember(&mut self, mut what: ClosedItem) {
        for pane in what.panes() {
            if let Some(held) = &mut pane.block {
                held.block.close();
            }
        }
        let kind = match what {
            ClosedItem::Pane { .. } => "pane",
            ClosedItem::Workspace { .. } => "workspace",
        };
        self.closed.push(Closed {
            what,
            until: Some(self.now + CLOSED_LIFE),
        });
        if self.closed.len() > CLOSED_MAX {
            self.closed.remove(0);
        }
        self.set_toast_with(
            format!("{kind} closed"),
            Action::ReopenClosed,
            "bring it back",
        );
    }

    /// Bring back what was closed last. After [`CLOSED_LIFE`] it gets a new shell in its folder.
    pub fn reopen_closed(&mut self) {
        let Some(mut closed) = self.closed.pop() else {
            self.set_toast("nothing to reopen");
            return;
        };
        for pane in closed.what.panes() {
            if closed.until.is_none() {
                self.respawn(pane);
            }
            shown_again(pane);
        }
        match closed.what {
            ClosedItem::Workspace { index, workspace } => {
                let index = index.min(self.workspaces.len());
                self.workspaces.insert(index, *workspace);
                self.select_workspace(index);
            }
            ClosedItem::Pane { pane, from } => {
                let id = pane.id;
                let (workspace, before, after) = match from {
                    Place::Tile {
                        workspace,
                        before,
                        after,
                    } => (workspace, before, after),
                    Place::Float(rect) if self.float.is_none() => {
                        self.float = Some(Float {
                            pane: *pane,
                            rect,
                            focused: true,
                        });
                        self.fit_float();
                        return self.set_toast("reopened");
                    }
                    Place::Float(_) => {
                        self.attach(*pane, None, Side::Right);
                        return self.set_toast("reopened");
                    }
                    Place::Parked => {
                        self.parked.push(*pane);
                        return self.set_toast("reopened, still parked");
                    }
                };
                if let Some(i) = self.workspaces.iter().position(|w| w.id == workspace) {
                    self.select_workspace(i);
                }
                match self
                    .ws_mut()
                    .filter(|w| after.is_some() && w.tree.shape() == after)
                {
                    // Nothing has changed since, so it goes back exactly where it was.
                    Some(w) => {
                        w.tree = before;
                        w.panes.insert(id, *pane);
                        w.active = Some(id);
                        w.zoomed = None;
                        self.unfocus_float();
                    }
                    None => self.attach(*pane, None, Side::Right),
                }
            }
        }
        self.set_toast("reopened");
    }

    /// End the shells of all closed panes that are in the background host.
    pub(super) fn end_closed(&mut self) {
        for closed in &mut self.closed {
            for pane in closed.what.panes() {
                if pane.shared.is_hosted() {
                    pane.shared.shutdown();
                }
            }
        }
    }

    /// End the shells of panes closed long enough ago. Returns seconds until the next is due.
    pub(super) fn expire_closed(&mut self, now: f64) -> Option<f64> {
        let mut next: Option<f64> = None;
        let bell = self.config.bell;
        for closed in &mut self.closed {
            match closed.until {
                Some(until) if until <= now => {
                    closed.until = None;
                    for pane in closed.what.panes() {
                        if let Some(held) = &mut pane.block {
                            // It keeps its place, but nothing it has read or watches.
                            if let Some(w) = blocks::waiting(held.block.kind(), &held.block.saved())
                            {
                                *held = w;
                            }
                            continue;
                        }
                        pane.cwd = pane.current_dir();
                        // Dropping the old terminal frees its scrollback.
                        std::mem::replace(&mut pane.shared, PaneShared::mock(1, 1)).shutdown();
                        pane.view = TerminalView::new();
                        pane.view.bell_enabled = bell;
                    }
                }
                Some(until) => next = Some(next.map_or(until, |n| n.min(until))),
                None => {}
            }
        }
        next.map(|n| n - now)
    }

    /// Start a new shell for `pane` in the folder it was in.
    fn respawn(&self, pane: &mut Pane) {
        if let Some(held) = &mut pane.block {
            let fresh = block::open(held.block.kind(), &held.block.saved(), self.waker.clone());
            if let Some(fresh) = fresh {
                *held = Held::new(fresh);
            }
            return;
        }
        let cwd = pane.current_dir();
        let (rows, cols) = (pane.target_rows.max(12), pane.target_cols.max(40));
        let (shared, shell, cwd) = self.spawn_backing(pane.id, rows, cols, Some(&cwd));
        pane.restart((shared, shell, cwd));
    }

    // ── Parking ─────────────────────────────────────────────────────────────

    /// Take the active pane, floating or tiled, out of where it is.
    pub(super) fn take_active(&mut self) -> Option<Pane> {
        if let Some(float) = self.float.take_if(|f| f.focused) {
            return Some(float.pane);
        }
        let id = self.ws().and_then(|w| w.active)?;
        self.detach(id).map(|(pane, _)| pane)
    }

    /// Take the active pane off screen and leave its program running.
    pub fn park_active(&mut self) {
        let Some(pane) = self.take_active() else {
            self.set_toast("the last pane can't be parked");
            return;
        };
        self.parked.push(pane);
        self.set_toast_with("parked", Action::FindPane, "all panes");
    }

    /// Bring a parked pane back beside the active one.
    pub fn unpark(&mut self, id: PaneId) {
        if let Some(i) = self.parked.iter().position(|p| p.id == id) {
            let mut pane = self.parked.remove(i);
            pane.view.clear_bell();
            self.attach(pane, None, Side::Right);
        }
    }

    /// Show the pane `id`, wherever it is.
    pub fn go_to_pane(&mut self, id: PaneId, tx: &mut Tx) {
        // The console would keep the keys.
        if id != QUAKE_ID && self.quake_open && self.pane(id).is_some() {
            self.close_quake(tx);
        }
        if self.parked.iter().any(|p| p.id == id) {
            self.unpark(id);
        } else if id == QUAKE_ID {
            self.open_quake(tx);
        } else if self.float.as_ref().is_some_and(|f| f.pane.id == id) {
            self.focus_pane(id);
        } else if let Some(i) = self
            .workspaces
            .iter()
            .position(|w| w.panes.contains_key(&id))
        {
            if i != self.active_ws {
                self.select_workspace(i);
            }
            if let Some(w) = self.ws_mut().filter(|w| w.zoomed.is_some_and(|z| z != id)) {
                w.zoomed = None;
            }
            self.focus_pane(id);
        }
        self.commit_layout(tx);
    }

    /// Close the pane `id`, wherever it is. Its shell keeps running for a while, so it can be
    /// reopened.
    pub fn close_pane(&mut self, id: PaneId) {
        if let Some(i) = self.parked.iter().position(|p| p.id == id) {
            let pane = Box::new(self.parked.remove(i));
            self.remember(ClosedItem::Pane {
                pane,
                from: Place::Parked,
            });
        } else if let Some(float) = self.float.take_if(|f| f.pane.id == id) {
            self.remember(ClosedItem::Pane {
                pane: Box::new(float.pane),
                from: Place::Float(float.rect),
            });
        } else if let Some((pane, from)) = self.detach(id) {
            self.remember(ClosedItem::Pane {
                pane: Box::new(pane),
                from,
            });
        } else if let Some(i) = self
            .workspaces
            .iter()
            .position(|w| w.panes.contains_key(&id))
        {
            if self.workspaces.len() > 1 {
                self.close_workspace(i);
            } else {
                self.set_toast("the last pane stays open");
            }
        }
    }

    // ── Floating ────────────────────────────────────────────────────────────

    pub fn float_focused(&self) -> bool {
        self.float.as_ref().is_some_and(|f| f.focused)
    }

    pub(super) fn unfocus_float(&mut self) {
        if let Some(float) = &mut self.float {
            float.focused = false;
        }
    }

    /// Lift the active pane above the layout, or put the floating one back.
    pub fn toggle_float(&mut self) {
        if let Some(float) = self.float.take() {
            self.attach(float.pane, None, Side::Right);
            return;
        }
        let id = self.ws().and_then(|w| w.active);
        let Some((pane, _)) = id.and_then(|id| self.detach(id)) else {
            self.set_toast("the last pane can't float");
            return;
        };
        let [_, _, w, h] = self.stage_rect;
        let (fw, fh) = (w * 0.42, h * 0.42);
        let rect = [w - fw - 24.0, h - fh - 24.0, fw, fh];
        self.float = Some(Float {
            pane,
            rect,
            focused: true,
        });
        self.fit_float();
    }

    /// Keep the floating pane inside the stage. Returns whether it had to change.
    pub fn fit_float(&mut self) -> bool {
        let [_, _, w, h] = self.stage_rect;
        let before = self.float.as_ref().map(|f| f.rect);
        if let Some(float) = &mut self.float
            && w > 0.0
        {
            let [x, y, fw, fh] = &mut float.rect;
            *fw = fw.clamp(FLOAT_MIN[0].min(w), w);
            *fh = fh.clamp(FLOAT_MIN[1].min(h), h);
            *x = x.clamp(0.0, w - *fw);
            *y = y.clamp(0.0, h - *fh);
        }
        before != self.float.as_ref().map(|f| f.rect)
    }

    /// Drag the floating pane by its header, or by its corner to resize it.
    pub fn drag_float(&mut self, resize: bool, d: &mut Drag, tx: &mut Tx) {
        let Some(float) = &mut self.float else { return };
        if d.phase == Phase::Down {
            d.data_rect = float.rect;
            float.focused = true;
        }
        let [x, y, w, h] = d.data_rect;
        float.rect = if resize {
            [x, y, w + d.dx, h + d.dy]
        } else {
            [x + d.dx, y + d.dy, w, h]
        };
        self.fit_float();
        tx.instant();
    }

    // ── Dragging a pane ─────────────────────────────────────────────────────

    /// A drag on a pane's header: show where it would land, and move it there on release.
    pub fn drag_pane(&mut self, id: PaneId, d: &mut Drag, tx: &mut Tx) {
        match d.phase {
            Phase::Down => {
                self.focus_pane(id);
                self.commit_layout(tx);
            }
            Phase::Move => {
                // A click that wobbles isn't a drag.
                if self.pane_drag.is_none() && d.dx.hypot(d.dy) < 6.0 {
                    return;
                }
                let target = self.drop_target(id, d.window);
                self.pane_drag = Some(PaneDrag { pane: id, target });
                tx.instant();
            }
            Phase::Up => {
                let target = self.pane_drag.take().and_then(|p| p.target);
                if let Some(target) = target.filter(|_| !d.cancelled()) {
                    self.drop_pane(id, target);
                }
                self.commit_layout(tx);
            }
        }
    }

    /// What dropping `id` at `point`, in window points, would do.
    fn drop_target(&self, id: PaneId, point: [f32; 2]) -> Option<Target> {
        let [sx, sy, sw, sh] = self.stage_rect;
        let tab = |i: usize| self.tab_rects.get(&self.workspaces.get(i)?.id).copied();
        if self.chrome.side_tabs() {
            if point[0] < sx {
                return (0..self.workspaces.len())
                    .find(|&i| tab(i).is_some_and(|[_, y, _, h]| (y..y + h).contains(&point[1])))
                    .filter(|&i| i != self.active_ws)
                    .map(Target::Workspace);
            }
        } else if point[1] < sy {
            let start = |i: usize| tab(i).map(|[x, ..]| x);
            let i = (0..self.workspaces.len())
                .rfind(|&i| start(i).is_some_and(|x| x <= point[0]))
                .filter(|&i| i != self.active_ws)?;
            let end = start(i + 1).unwrap_or(start(i)? + 140.0);
            return (point[0] < end).then_some(Target::Workspace(i));
        }
        let w = self.ws().filter(|w| w.zoomed.is_none())?;
        let (px, py) = ((point[0] - sx) / sw.max(1.0), (point[1] - sy) / sh.max(1.0));
        let (pane, [x, y, w, h]) = w
            .tree
            .tiles()
            .panes
            .into_iter()
            .find(|&(_, [x, y, w, h])| (x..x + w).contains(&px) && (y..y + h).contains(&py))?;
        if pane == id {
            return None;
        }
        // The outer quarter on each side splits; the middle swaps.
        let (fx, fy) = ((px - x) / w, (py - y) / h);
        let edges = [
            (fx, Side::Left),
            (1.0 - fx, Side::Right),
            (fy, Side::Up),
            (1.0 - fy, Side::Down),
        ];
        let (near, side) = edges.into_iter().min_by(|a, b| a.0.total_cmp(&b.0))?;
        let side = (near < 0.25).then_some(side);
        let rect = match side {
            None => [x, y, w, h],
            Some(Side::Left) => [x, y, w / 2.0, h],
            Some(Side::Right) => [x + w / 2.0, y, w / 2.0, h],
            Some(Side::Up) => [x, y, w, h / 2.0],
            Some(Side::Down) => [x, y + h / 2.0, w, h / 2.0],
        };
        Some(Target::Pane { pane, side, rect })
    }

    fn drop_pane(&mut self, id: PaneId, target: Target) {
        match target {
            Target::Pane {
                pane, side: None, ..
            } => {
                if let Some(w) = self.ws_mut() {
                    w.tree.swap_panes(id, pane);
                }
            }
            Target::Pane {
                pane: beside,
                side: Some(side),
                ..
            } => {
                if let Some((pane, _)) = self.detach(id) {
                    self.attach(pane, Some(beside), side);
                }
            }
            Target::Workspace(index) => {
                self.move_active_to_workspace(index);
            }
        }
    }

    /// Wake when the next closed pane's shell is due to end.
    pub(super) fn wake_for_closed(&mut self, now: f64, tx: &mut Tx) {
        if let Some(wait) = self.expire_closed(now) {
            tx.wake_after(Duration::from_secs_f64(wait.max(0.01)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::SplitDir;
    use crate::tiling::NodeId;

    fn active(s: &State) -> PaneId {
        s.active_pane().unwrap().id
    }

    fn check(s: &State) {
        for w in &s.workspaces {
            w.tree.validate(&w.panes.keys().copied().collect()).unwrap();
            assert!(w.active.is_some_and(|a| w.panes.contains_key(&a)));
        }
    }

    #[test]
    fn a_closed_pane_comes_back_in_place_with_its_program() {
        let mut s = State::demo_quad();
        let (id, shape) = (active(&s), s.ws().unwrap().tree.shape());
        let shared = s.active_pane().unwrap().shared.clone();
        s.drop_active();
        check(&s);
        assert_ne!(active(&s), id);
        s.reopen_closed();
        check(&s);
        assert_eq!((active(&s), s.ws().unwrap().tree.shape()), (id, shape));
        assert!(std::sync::Arc::ptr_eq(
            &s.active_pane().unwrap().shared,
            &shared
        ));
    }

    #[test]
    fn a_closed_pane_still_comes_back_after_the_layout_changed() {
        let mut s = State::demo_quad();
        let id = active(&s);
        s.drop_active();
        s.split_active(SplitDir::Down);
        s.reopen_closed();
        check(&s);
        assert_eq!(active(&s), id);
        assert_eq!(s.ws().unwrap().tree.leaf_count(), 5);
        s.reopen_closed();
        assert_eq!(s.ws().unwrap().tree.leaf_count(), 5);
    }

    #[test]
    fn the_shell_of_a_closed_pane_ends_after_a_while() {
        let mut s = State::demo_quad();
        s.now = 100.0;
        let shared = s.active_pane().unwrap().shared.clone();
        shared.feed(b"\x1b]7;file:///tmp/x\x07");
        s.drop_active();
        assert_eq!(s.expire_closed(110.0), Some(20.0));
        assert_eq!(s.expire_closed(130.0), None);
        s.reopen_closed();
        let pane = s.active_pane().unwrap();
        assert!(!std::sync::Arc::ptr_eq(&pane.shared, &shared));
        assert!(pane.cwd.contains('x'), "{}", pane.cwd);
        check(&s);
    }

    #[test]
    fn a_closed_workspace_comes_back_at_its_place() {
        let mut s = State::demo_showcase();
        s.new_workspace();
        let id = s.workspaces[0].id;
        s.select_workspace(0);
        s.close_workspace(0);
        s.reopen_closed();
        assert_eq!((s.workspaces[0].id, s.active_ws), (id, 0));
        check(&s);
    }

    #[test]
    fn only_so_many_closed_panes_are_kept() {
        let mut s = State::demo_quad();
        for _ in 0..CLOSED_MAX + 5 {
            s.split_active(SplitDir::Right);
            s.drop_active();
        }
        assert_eq!(s.closed.len(), CLOSED_MAX);
    }

    #[test]
    fn parking_keeps_the_pane_and_the_last_one_stays() {
        let mut s = State::demo_quad();
        let id = active(&s);
        s.park_active();
        check(&s);
        assert_eq!(s.parked.len(), 1);
        s.go_to_pane(id, &mut Tx::default());
        assert!(s.parked.is_empty());
        assert_eq!(active(&s), id);
        check(&s);
        for _ in 0..9 {
            s.park_active();
        }
        assert_eq!((s.parked.len(), s.ws().unwrap().tree.leaf_count()), (3, 1));
    }

    #[test]
    fn a_floating_pane_takes_the_keys_until_another_is_focused() {
        let mut s = State::demo_quad();
        s.stage_rect = [0.0, 40.0, 1000.0, 700.0];
        let id = active(&s);
        s.toggle_float();
        check(&s);
        assert_eq!(active(&s), id);
        let other = s.ws().unwrap().active.unwrap();
        s.focus_pane(other);
        assert_eq!(active(&s), other);
        s.focus_pane(id);
        assert_eq!(active(&s), id);
        // It stays inside a stage that shrinks.
        s.stage_rect = [0.0, 40.0, 300.0, 200.0];
        s.fit_float();
        let [x, y, w, h] = s.float.as_ref().unwrap().rect;
        assert!(x >= 0.0 && y >= 0.0 && x + w <= 300.0 && y + h <= 200.0);
        s.toggle_float();
        assert!(s.float.is_none());
        assert_eq!(active(&s), id);
        check(&s);
    }

    #[test]
    fn dropping_a_pane_splits_or_swaps_the_one_below() {
        let mut s = State::demo_quad();
        s.stage_rect = [0.0, 0.0, 1000.0, 1000.0];
        let id = active(&s);
        let tiles = s.ws().unwrap().tree.tiles().panes;
        let (other, [x, y, w, h]) = *tiles.iter().find(|(p, _)| *p != id).unwrap();
        let at = |fx: f32, fy: f32| [(x + w * fx) * 1000.0, (y + h * fy) * 1000.0];
        let left = s.drop_target(id, at(0.1, 0.5)).unwrap();
        assert!(matches!(left, Target::Pane { pane, side: Some(Side::Left), .. } if pane == other));
        let middle = s.drop_target(id, at(0.5, 0.5));
        assert!(matches!(middle, Some(Target::Pane { side: None, .. })));
        assert_eq!(s.drop_target(other, at(0.5, 0.5)), None);
        s.drop_pane(id, left);
        check(&s);
        let order = s.ws().unwrap().tree.pane_ids();
        let place = |p| order.iter().position(|o| *o == p).unwrap();
        assert_eq!(place(id) + 1, place(other));
    }

    #[test]
    fn dropping_a_pane_on_a_tab_moves_it_there() {
        let mut s = State::demo_quad();
        s.new_workspace();
        s.select_workspace(0);
        s.stage_rect = [0.0, 40.0, 1000.0, 700.0];
        let [first, second] = [0, 1].map(|i| s.workspaces[i].id);
        let at = |x| [x, 0.0, 0.0, 0.0];
        s.tab_rects = [(first, at(10.0)), (second, at(90.0))].into();
        let id = active(&s);
        assert_eq!(s.drop_target(id, [20.0, 10.0]), None);
        assert_eq!(s.drop_target(id, [900.0, 10.0]), None);
        let tab = s.drop_target(id, [100.0, 10.0]).unwrap();
        assert_eq!(tab, Target::Workspace(1));
        s.drop_pane(id, tab);
        check(&s);
        assert_eq!((s.active_ws, active(&s)), (1, id));

        // The same with the tabs down the side.
        s.toggle_tabs();
        s.stage_rect = [200.0, 40.0, 800.0, 700.0];
        s.tab_rects = [
            (first, [6.0, 40.0, 194.0, 44.0]),
            (second, [6.0, 86.0, 194.0, 44.0]),
        ]
        .into();
        assert_eq!(s.drop_target(id, [50.0, 100.0]), None);
        assert_eq!(s.drop_target(id, [50.0, 400.0]), None);
        assert_eq!(s.drop_target(id, [50.0, 10.0]), None);
        let tab = s.drop_target(id, [50.0, 50.0]);
        assert_eq!(tab, Some(Target::Workspace(0)));
    }

    #[test]
    fn a_pane_that_swapped_places_can_leave_and_come_back() {
        let mut s = State::demo_quad();
        s.new_workspace();
        s.select_workspace(0);
        let id = active(&s);
        s.swap_active(1);
        s.move_active_to_workspace(1);
        s.move_active_to_workspace(0);
        check(&s);
        assert_eq!((s.active_ws, active(&s)), (0, id));
    }

    #[test]
    fn parked_named_and_floating_panes_are_saved() {
        let mut s = State::demo_quad();
        s.active_pane_mut().unwrap().name = Some("server".into());
        s.park_active();
        s.toggle_float();
        let saved = s.to_session().unwrap();
        let saved = crate::session::Session::from_text(&saved.to_text()).unwrap();
        let mut back = State::demo_showcase();
        assert!(back.restore_session(&saved));
        check(&back);
        assert_eq!(back.parked[0].label(), "server");
        assert!(back.float.is_some());
        assert_eq!(back.ws().unwrap().panes.len(), 2);
    }

    #[test]
    fn a_pane_put_beside_one_that_is_no_tile_keeps_the_layout() {
        let mut s = State::demo_quad();
        s.toggle_float();
        let float = active(&s);
        let pane = s.new_pane(24, 80, crate::app::PaneKind::Live(None));
        s.attach(pane, Some(float), Side::Down);
        check(&s);
        assert_eq!(s.ws().unwrap().tree.leaf_count(), 4);
    }

    #[test]
    fn a_direction_from_a_zoomed_pane_goes_to_its_neighbour() {
        let mut s = State::demo_showcase();
        s.stage_rect = [0.0, 0.0, 1200.0, 800.0];
        s.ws_mut().unwrap().tree = {
            let ids = s.ws().unwrap().tree.pane_ids();
            let mut t = TileTree::new(NodeId(100), ids[0]);
            t.split(NodeId(100), SplitDir::Right, ids[1], NodeId(101));
            let leaf = t.leaf_node(ids[1]).unwrap();
            t.split(leaf, SplitDir::Right, ids[2], NodeId(102));
            t
        };
        let ids = s.ws().unwrap().tree.pane_ids();
        s.focus_pane(ids[0]);
        s.toggle_zoom();
        // As it is laid out: the zoomed one has the stage, the others what they had, or nothing.
        s.pane_mut(ids[0]).unwrap().rect = [0.0, 0.0, 1200.0, 800.0];
        s.focus_dir(1, 0);
        assert_eq!(active(&s), ids[1]);
        s.focus_dir(1, 0);
        assert_eq!(active(&s), ids[2]);
        s.focus_dir(1, 0);
        assert_eq!(active(&s), ids[2]);
        s.focus_dir(-1, 0);
        assert_eq!(active(&s), ids[1]);
    }

    #[test]
    fn going_to_a_pane_puts_the_console_away() {
        let mut s = State::demo_quad();
        let tx = &mut Tx::default();
        let id = s.ws().unwrap().tree.pane_ids()[1];
        s.open_quake(tx);
        s.go_to_pane(id, tx);
        assert_eq!(active(&s), id);
    }

    #[test]
    fn the_layout_behind_the_console_is_left_alone() {
        use crate::palette::Action;
        let mut s = State::demo_quad();
        let tx = &mut Tx::default();
        s.open_quake(tx);
        for action in [
            Action::ParkPane,
            Action::FloatPane,
            Action::Zoom,
            Action::SplitRight,
            Action::MovePane,
        ] {
            s.toast = None;
            s.run_action(action, tx);
            let w = s.ws().unwrap();
            assert_eq!((w.tree.leaf_count(), w.zoomed), (4, None), "{action:?}");
            assert!(s.toast.is_some(), "{action:?}");
        }
        assert!(s.quake_open && s.float.is_none() && !s.move_mode);
    }

    #[test]
    fn a_pane_that_was_split_off_or_came_back_late_keeps_the_bell_off() {
        let mut s = State::demo_quad();
        s.config.bell = false;
        s.split_active(SplitDir::Right);
        assert!(!s.active_pane().unwrap().view.bell_enabled);
        s.drop_active();
        s.expire_closed(1e9);
        s.reopen_closed();
        assert!(!s.active_pane().unwrap().view.bell_enabled);
    }

    #[test]
    fn a_floating_or_parked_pane_comes_back_as_it_was() {
        let mut s = State::demo_quad();
        s.stage_rect = [0.0, 0.0, 1000.0, 800.0];
        s.toggle_float();
        let id = active(&s);
        let rect = s.float.as_ref().unwrap().rect;
        s.close_pane(id);
        s.reopen_closed();
        assert_eq!(
            s.float.as_ref().map(|f| (f.pane.id, f.rect)),
            Some((id, rect))
        );
        assert_eq!(active(&s), id);
        s.park_active();
        s.close_pane(id);
        s.reopen_closed();
        assert_eq!(s.parked.iter().map(|p| p.id).collect::<Vec<_>>(), [id]);
        check(&s);
    }

    #[test]
    fn a_searched_pane_that_moves_away_loses_its_marks() {
        let mut s = State::demo_quad();
        s.open_find(&mut Tx::default());
        s.find_query.text = "halo".into();
        s.recompute_find();
        let id = active(&s);
        let marks = |s: &State| s.pane(id).unwrap().view.find_matches.len();
        assert!(marks(&s) > 0);
        s.toggle_float();
        assert_eq!((s.find, marks(&s)), (None, 0));
    }

    #[test]
    fn the_name_goes_to_the_workspace_it_was_asked_for() {
        let mut s = State::demo_quad();
        let tx = &mut Tx::default();
        s.new_workspace();
        s.select_workspace(0);
        s.workspaces[0].name = "a name that is longer than twenty-four letters".into();
        let long = s.workspaces[0].name.clone();
        s.open_rename(tx);
        s.commit_rename(tx);
        assert_eq!(s.workspaces[0].name, long);
        s.open_rename(tx);
        s.rename_query.text = "mine".into();
        s.select_workspace(1);
        s.commit_rename(tx);
        assert_eq!(s.workspaces[0].name, "mine");
        assert_ne!(s.workspaces[1].name, "mine");
    }
}
