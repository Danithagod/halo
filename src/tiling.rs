//! Pure binary tile tree.
//!
//! Layout itself is done by Rune's flex engine (`grow(g)` is `flex: g 1 0`); this module owns
//! the topology, ratios and the operations a tiling window manager needs: split, close with
//! sibling promotion, directional-friendly leaf order, zoom state is kept by the workspace, and
//! balanced same-direction insertion.

use std::collections::BTreeMap;
#[cfg(test)]
use std::collections::BTreeSet;

/// A place in a tile tree. A type of its own, as a pane has a number too: the one can't be given
/// where the other is meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NodeId(pub u64);

/// Names a pane for as long as it is open. A type of its own, so that no other number, such as a
/// pane's place in a preset, decides which terminal is typed into or closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PaneId(pub u64);

impl NodeId {
    /// A pane's leaf has the pane's number.
    pub fn of(pane: PaneId) -> Self {
        Self(pane.0)
    }
}

impl std::fmt::Display for PaneId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl From<PaneId> for rune_json::Value {
    fn from(id: PaneId) -> Self {
        id.0.into()
    }
}

impl std::str::FromStr for PaneId {
    type Err = std::num::ParseIntError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse().map(Self)
    }
}

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// How a split lays out its two children.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitDir {
    /// Side-by-side: `first` on the left, `second` on the right (vertical divider).
    Right,
    /// Stacked: `first` on top, `second` below (horizontal divider).
    Down,
}

/// A side of a pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Up,
    Down,
}

pub const MIN_RATIO: f32 = 0.08;
pub const MAX_RATIO: f32 = 0.92;
/// Share of the main pane in the `main-vertical` / `main-horizontal` presets.
pub const MAIN_RATIO: f32 = 0.6;

/// Built-in layout presets (tmux-style). Each rebuilds the tree around the same panes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Preset {
    /// Near-square grid: columns = ceil(sqrt(n)), equal column widths, equal rows per column.
    #[default]
    Tiled,
    /// One row, every pane equal width.
    EvenHorizontal,
    /// One column, every pane equal height.
    EvenVertical,
    /// Main pane on the left at [`MAIN_RATIO`], the rest stacked on the right.
    MainVertical,
    /// Main pane on top at [`MAIN_RATIO`], the rest side by side below.
    MainHorizontal,
}

impl Preset {
    /// Cycle order used by `Ctrl+B Space`.
    pub const CYCLE: [Preset; 5] = [
        Preset::Tiled,
        Preset::EvenHorizontal,
        Preset::EvenVertical,
        Preset::MainVertical,
        Preset::MainHorizontal,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Preset::Tiled => "tiled",
            Preset::EvenHorizontal => "even-horizontal",
            Preset::EvenVertical => "even-vertical",
            Preset::MainVertical => "main-vertical",
            Preset::MainHorizontal => "main-horizontal",
        }
    }

    /// The next preset in [`Preset::CYCLE`] order (wraps).
    pub fn next(self) -> Preset {
        let idx = Preset::CYCLE.iter().position(|p| *p == self).unwrap_or(0);
        Preset::CYCLE[(idx + 1) % Preset::CYCLE.len()]
    }

    /// Look up a preset by its name in the palette and in session files.
    pub fn from_name(name: &str) -> Option<Preset> {
        let name = name.trim().to_ascii_lowercase();
        Preset::CYCLE.into_iter().find(|p| p.name() == name)
    }
}

/// Direction of a keyboard resize step relative to the active pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeDir {
    Left,
    Right,
    Up,
    Down,
}

/// Serialisable topology of a tile tree (used by session persistence and restore). Leaves name
/// the *pane* they hold, by its id or by its number in a [`Shape<Number>`] of a preset; split ratios
/// are clamped to `MIN_RATIO..=MAX_RATIO` when rebuilt.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape<P = PaneId> {
    Leaf(P),
    Split {
        dir: SplitDir,
        ratio: f32,
        first: Box<Shape<P>>,
        second: Box<Shape<P>>,
    },
}

/// A pane's number in a preset. It names no open pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Number(pub u64);

impl std::fmt::Display for Number {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl<P: Copy> Shape<P> {
    /// Panes in visual order (left→right, top→bottom).
    pub fn leaves(&self) -> Vec<P> {
        let mut out = Vec::new();
        self.collect_leaves(&mut out);
        out
    }

    fn collect_leaves(&self, out: &mut Vec<P>) {
        match self {
            Shape::Leaf(p) => out.push(*p),
            Shape::Split { first, second, .. } => {
                first.collect_leaves(out);
                second.collect_leaves(out);
            }
        }
    }

    /// Number of split nodes in the shape (split ids needed to rebuild it).
    pub fn split_count(&self) -> usize {
        match self {
            Shape::Leaf(_) => 0,
            Shape::Split { first, second, .. } => 1 + first.split_count() + second.split_count(),
        }
    }
}

fn shape_node<P: Copy + Ord>(
    b: &mut PresetBuilder,
    shape: &Shape<P>,
    panes: &BTreeMap<P, PaneId>,
) -> Option<NodeId> {
    match shape {
        Shape::Leaf(p) => {
            let new_pane = *panes.get(p)?;
            // A leaf node id is its pane id: a duplicate leaf would overwrite a node.
            if b.nodes.contains_key(&NodeId::of(new_pane)) {
                return None;
            }
            Some(b.leaf(new_pane, None))
        }
        Shape::Split {
            dir,
            ratio,
            first,
            second,
        } => {
            if !ratio.is_finite() {
                return None;
            }
            let a = shape_node(b, first, panes)?;
            let c = shape_node(b, second, panes)?;
            b.split(*dir, ratio.clamp(MIN_RATIO, MAX_RATIO), a, c, None)
        }
    }
}

/// Builder for preset trees. Leaf node ids equal their pane ids (Halo's identity invariant);
/// split ids come from the caller so they never collide with future pane allocations.
struct PresetBuilder {
    nodes: BTreeMap<NodeId, TileNode>,
    splits: Vec<NodeId>,
}

impl PresetBuilder {
    fn leaf(&mut self, pane: PaneId, parent: Option<NodeId>) -> NodeId {
        let leaf = NodeId::of(pane);
        self.nodes.insert(leaf, TileNode::Leaf { pane, parent });
        leaf
    }

    fn split(
        &mut self,
        dir: SplitDir,
        ratio: f32,
        first: NodeId,
        second: NodeId,
        parent: Option<NodeId>,
    ) -> Option<NodeId> {
        let id = self.splits.pop()?;
        self.set_parent(first, Some(id));
        self.set_parent(second, Some(id));
        self.nodes.insert(
            id,
            TileNode::Split {
                dir,
                ratio,
                first,
                second,
                parent,
            },
        );
        Some(id)
    }

    fn set_parent(&mut self, node: NodeId, parent: Option<NodeId>) {
        match self.nodes.get_mut(&node) {
            Some(TileNode::Leaf { parent: p, .. }) | Some(TileNode::Split { parent: p, .. }) => {
                *p = parent
            }
            None => {}
        }
    }
}

/// Balanced chain for `panes` along `dir` with equal shares (recursive halving).
fn preset_chain(
    b: &mut PresetBuilder,
    panes: &[PaneId],
    dir: SplitDir,
    parent: Option<NodeId>,
) -> Option<NodeId> {
    if panes.len() == 1 {
        return Some(b.leaf(panes[0], parent));
    }
    let mid = panes.len() / 2;
    let ratio = mid as f32 / panes.len() as f32;
    let first = preset_chain(b, &panes[..mid], dir, None)?;
    let second = preset_chain(b, &panes[mid..], dir, None)?;
    b.split(dir, ratio, first, second, parent)
}

/// Columns of stacked panes, combined left to right with equal column widths.
fn preset_columns(
    b: &mut PresetBuilder,
    groups: &[&[PaneId]],
    parent: Option<NodeId>,
) -> Option<NodeId> {
    if groups.len() == 1 {
        return preset_chain(b, groups[0], SplitDir::Down, parent);
    }
    let mid = groups.len() / 2;
    let ratio = mid as f32 / groups.len() as f32;
    let first = preset_columns(b, &groups[..mid], None)?;
    let second = preset_columns(b, &groups[mid..], None)?;
    b.split(SplitDir::Right, ratio, first, second, parent)
}

#[derive(Clone, Debug)]
enum TileNode {
    Leaf {
        pane: PaneId,
        parent: Option<NodeId>,
    },
    Split {
        dir: SplitDir,
        ratio: f32,
        first: NodeId,
        second: NodeId,
        parent: Option<NodeId>,
    },
}

/// A snapshot of a split, for rendering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitInfo {
    pub dir: SplitDir,
    pub ratio: f32,
    pub first: NodeId,
    pub second: NodeId,
}

/// Where a tree's panes and splits sit, as `[x, y, w, h]` fractions of the stage.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tiles {
    pub panes: Vec<(PaneId, [f32; 4])>,
    pub splits: Vec<(NodeId, SplitDir, f32, [f32; 4])>,
}

#[derive(Clone, Debug, Default)]
pub struct TileTree {
    root: Option<NodeId>,
    nodes: BTreeMap<NodeId, TileNode>,
    /// Panes along an edge that keep their size when the others share theirs out again.
    pub edge: Vec<PaneId>,
}

impl TileTree {
    /// A tree with a single pane leaf.
    pub fn new(leaf: NodeId, pane: PaneId) -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert(leaf, TileNode::Leaf { pane, parent: None });
        Self {
            root: Some(leaf),
            nodes,
            edge: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn root(&self) -> Option<NodeId> {
        self.root
    }

    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    pub fn leaf_count(&self) -> usize {
        self.leaves().len()
    }

    pub fn pane_of(&self, node: NodeId) -> Option<PaneId> {
        match self.nodes.get(&node) {
            Some(TileNode::Leaf { pane, .. }) => Some(*pane),
            _ => None,
        }
    }

    pub fn leaf_node(&self, pane: PaneId) -> Option<NodeId> {
        self.nodes.iter().find_map(|(id, n)| match n {
            TileNode::Leaf { pane: p, .. } if *p == pane => Some(*id),
            _ => None,
        })
    }

    pub fn split_info(&self, node: NodeId) -> Option<SplitInfo> {
        match self.nodes.get(&node) {
            Some(TileNode::Split {
                dir,
                ratio,
                first,
                second,
                ..
            }) => Some(SplitInfo {
                dir: *dir,
                ratio: *ratio,
                first: *first,
                second: *second,
            }),
            _ => None,
        }
    }

    pub fn parent_of(&self, node: NodeId) -> Option<NodeId> {
        match self.nodes.get(&node) {
            Some(TileNode::Leaf { parent, .. }) | Some(TileNode::Split { parent, .. }) => *parent,
            None => None,
        }
    }

    /// Visual order: left→right, top→bottom, depth-first.
    pub fn leaves(&self) -> Vec<(PaneId, NodeId)> {
        let mut out = Vec::with_capacity(self.nodes.len());
        if let Some(root) = self.root {
            self.collect_leaves(root, &mut out);
        }
        out
    }

    fn collect_leaves(&self, node: NodeId, out: &mut Vec<(PaneId, NodeId)>) {
        match self.nodes.get(&node) {
            Some(TileNode::Leaf { pane, .. }) => out.push((*pane, node)),
            Some(TileNode::Split { first, second, .. }) => {
                self.collect_leaves(*first, out);
                self.collect_leaves(*second, out);
            }
            None => {}
        }
    }

    /// Every pane and split, placed. Drawing panes from this flat list rather than from nested
    /// splits lets a pane keep its place in the view tree when the tiling around it changes.
    pub fn tiles(&self) -> Tiles {
        let mut out = Tiles::default();
        if let Some(root) = self.root {
            self.place(root, [0.0, 0.0, 1.0, 1.0], &mut out);
        }
        out
    }

    fn place(&self, node: NodeId, rect: [f32; 4], out: &mut Tiles) {
        let [x, y, w, h] = rect;
        if let Some(pane) = self.pane_of(node) {
            out.panes.push((pane, rect));
        } else if let Some(SplitInfo {
            dir,
            ratio,
            first,
            second,
        }) = self.split_info(node)
        {
            out.splits.push((node, dir, ratio, rect));
            let (a, b) = match dir {
                SplitDir::Right => (
                    [x, y, w * ratio, h],
                    [x + w * ratio, y, w * (1.0 - ratio), h],
                ),
                SplitDir::Down => (
                    [x, y, w, h * ratio],
                    [x, y + h * ratio, w, h * (1.0 - ratio)],
                ),
            };
            self.place(first, a, out);
            self.place(second, b, out);
        }
    }

    pub fn pane_ids(&self) -> Vec<PaneId> {
        self.leaves().into_iter().map(|(pane, _)| pane).collect()
    }

    fn count_leaves(&self, node: NodeId) -> usize {
        match self.nodes.get(&node) {
            Some(TileNode::Leaf { .. }) => 1,
            Some(TileNode::Split { first, second, .. }) => {
                self.count_leaves(*first) + self.count_leaves(*second)
            }
            None => 0,
        }
    }

    fn replace_child(&mut self, parent: NodeId, old: NodeId, new: NodeId) {
        if let Some(TileNode::Split { first, second, .. }) = self.nodes.get_mut(&parent) {
            if *first == old {
                *first = new;
            } else if *second == old {
                *second = new;
            }
        }
    }

    /// Split `leaf` into `leaf | new_leaf` (or stacked). `new_leaf` becomes the second child.
    ///
    /// `new_leaf` is both the new leaf's node id and its pane id (Halo keeps that identity so a
    /// pane and its leaf never diverge).
    ///
    /// When the active leaf already lives under a split with the same direction, every such
    /// ancestor is rebalanced by leaf count: splitting the second of two columns yields three
    /// equal columns instead of 50 / 25 / 25.
    pub fn split(&mut self, leaf: NodeId, dir: SplitDir, pane: PaneId, new_split: NodeId) -> bool {
        let side = match dir {
            SplitDir::Right => Side::Right,
            SplitDir::Down => Side::Down,
        };
        self.insert_beside(leaf, side, pane, NodeId::of(pane), new_split)
    }

    /// Put `pane` on one side of `leaf`, under the unused node ids `new_leaf` and `new_split`.
    pub fn insert_beside(
        &mut self,
        leaf: NodeId,
        side: Side,
        pane: PaneId,
        new_leaf: NodeId,
        new_split: NodeId,
    ) -> bool {
        let dir = match side {
            Side::Left | Side::Right => SplitDir::Right,
            Side::Up | Side::Down => SplitDir::Down,
        };
        let (first, second) = match side {
            Side::Left | Side::Up => (new_leaf, leaf),
            Side::Right | Side::Down => (leaf, new_leaf),
        };
        if !matches!(self.nodes.get(&leaf), Some(TileNode::Leaf { .. }))
            || self.nodes.contains_key(&new_leaf)
            || self.nodes.contains_key(&new_split)
            || new_leaf == new_split
        {
            return false;
        }
        let old_parent = self.parent_of(leaf);
        match old_parent {
            Some(parent) => self.replace_child(parent, leaf, new_split),
            None => {
                if self.root != Some(leaf) {
                    return false;
                }
                self.root = Some(new_split);
            }
        }
        self.nodes.insert(
            new_leaf,
            TileNode::Leaf {
                pane,
                parent: Some(new_split),
            },
        );
        self.nodes.insert(
            new_split,
            TileNode::Split {
                dir,
                ratio: 0.5,
                first,
                second,
                parent: old_parent,
            },
        );
        if let Some(TileNode::Leaf { parent, .. }) = self.nodes.get_mut(&leaf) {
            *parent = Some(new_split);
        }
        self.rebalance_same_dir(old_parent, dir);
        true
    }

    /// Close a leaf. Its sibling is promoted into the parent's slot; same-direction ancestors are
    /// rebalanced. Returns the removed pane, or `None` if `leaf` was not a leaf.
    pub fn close(&mut self, leaf: NodeId) -> Option<PaneId> {
        let pane = self.pane_of(leaf)?;
        let parent = self.parent_of(leaf);
        self.nodes.remove(&leaf);
        let Some(parent) = parent else {
            // The closed leaf was the root.
            self.root = None;
            return Some(pane);
        };
        let Some(TileNode::Split {
            dir,
            first,
            second,
            parent: grand,
            ..
        }) = self.nodes.remove(&parent)
        else {
            return Some(pane);
        };
        let sibling = if first == leaf { second } else { first };
        match grand {
            Some(g) => self.replace_child(g, parent, sibling),
            None => self.root = Some(sibling),
        }
        if let Some(node) = self.nodes.get_mut(&sibling) {
            match node {
                TileNode::Leaf { parent, .. } | TileNode::Split { parent, .. } => *parent = grand,
            }
        }
        self.rebalance_same_dir(grand, dir);
        Some(pane)
    }

    /// Whether one side of a split is a pane that keeps its size.
    fn has_edge(&self, split: &SplitInfo) -> bool {
        let keeps = |n| self.pane_of(n).is_some_and(|p| self.edge.contains(&p));
        keeps(split.first) || keeps(split.second)
    }

    /// Put `pane` along a whole side of the layout, `share` of it wide or high.
    pub fn insert_at_edge(&mut self, side: Side, pane: PaneId, split: NodeId, share: f32) {
        let dir = match side {
            Side::Left | Side::Right => SplitDir::Right,
            Side::Up | Side::Down => SplitDir::Down,
        };
        self.edge.push(pane);
        let Some(root) = self.root else {
            *self = Self {
                edge: std::mem::take(&mut self.edge),
                ..Self::new(NodeId::of(pane), pane)
            };
            return;
        };
        let first = matches!(side, Side::Left | Side::Up);
        let (a, b, ratio) = if first {
            (NodeId::of(pane), root, share)
        } else {
            (root, NodeId::of(pane), 1.0 - share)
        };
        self.nodes.insert(
            NodeId::of(pane),
            TileNode::Leaf {
                pane,
                parent: Some(split),
            },
        );
        let node = TileNode::Split {
            dir,
            ratio,
            first: a,
            second: b,
            parent: None,
        };
        self.nodes.insert(split, node);
        if let Some(TileNode::Leaf { parent, .. } | TileNode::Split { parent, .. }) =
            self.nodes.get_mut(&root)
        {
            *parent = Some(split);
        }
        self.root = Some(split);
    }

    /// Walk up from `start` and give every ancestor split with direction `dir` a leaf-count
    /// proportional ratio.
    fn rebalance_same_dir(&mut self, start: Option<NodeId>, dir: SplitDir) {
        let mut cur = start;
        while let Some(id) = cur {
            let Some(info) = self.split_info(id) else {
                break;
            };
            if info.dir == dir && !self.has_edge(&info) {
                let a = self.count_leaves(info.first);
                let b = self.count_leaves(info.second);
                if a + b > 0 {
                    let ratio = (a as f32 / (a + b) as f32).clamp(MIN_RATIO, MAX_RATIO);
                    if let Some(TileNode::Split { ratio: r, .. }) = self.nodes.get_mut(&id) {
                        *r = ratio;
                    }
                }
            }
            cur = self.parent_of(id);
        }
    }

    /// Set a split's ratio, clamped to `MIN_RATIO..=MAX_RATIO`.
    pub fn set_ratio(&mut self, split: NodeId, ratio: f32) -> bool {
        if !ratio.is_finite() {
            return false;
        }
        let clamped = ratio.clamp(MIN_RATIO, MAX_RATIO);
        match self.nodes.get_mut(&split) {
            Some(TileNode::Split { ratio: r, .. }) => {
                *r = clamped;
                true
            }
            _ => false,
        }
    }

    pub fn ratio(&self, split: NodeId) -> Option<f32> {
        self.split_info(split).map(|s| s.ratio)
    }

    /// Equalize every split by leaf count, recursively.
    pub fn equalize(&mut self) {
        if let Some(root) = self.root {
            self.equalize_node(root);
        }
    }

    fn equalize_node(&mut self, node: NodeId) {
        let Some(info) = self.split_info(node) else {
            return;
        };
        self.equalize_node(info.first);
        self.equalize_node(info.second);
        if self.has_edge(&info) {
            return;
        }
        let a = self.count_leaves(info.first);
        let b = self.count_leaves(info.second);
        if a + b > 0 {
            let ratio = (a as f32 / (a + b) as f32).clamp(MIN_RATIO, MAX_RATIO);
            if let Some(TileNode::Split { ratio: r, .. }) = self.nodes.get_mut(&node) {
                *r = ratio;
            }
        }
    }

    /// Build a preset tree over `panes` (in visual order). `main` is the active pane; the
    /// `main-*` presets hoist it first. `split_ids` supplies fresh split node ids (at least
    /// `panes.len() - 1`, none colliding with a pane id). Returns `None` for empty/duplicate
    /// input, a `main` not in `panes`, or too few split ids.
    pub fn preset(
        panes: &[PaneId],
        main: PaneId,
        preset: Preset,
        split_ids: &[NodeId],
    ) -> Option<TileTree> {
        if panes.is_empty() || !panes.contains(&main) {
            return None;
        }
        let mut sorted = panes.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.len() != panes.len() {
            return None;
        }
        let needed = panes.len() - 1;
        if split_ids.len() < needed {
            return None;
        }
        let mut ids: Vec<NodeId> = split_ids[..needed].to_vec();
        ids.sort_unstable();
        ids.dedup();
        if ids.len() != needed || ids.iter().any(|id| panes.contains(&PaneId(id.0))) {
            return None;
        }
        let mut b = PresetBuilder {
            nodes: BTreeMap::new(),
            splits: ids,
        };
        let root = if panes.len() == 1 {
            Some(b.leaf(panes[0], None))
        } else {
            match preset {
                Preset::EvenHorizontal => preset_chain(&mut b, panes, SplitDir::Right, None),
                Preset::EvenVertical => preset_chain(&mut b, panes, SplitDir::Down, None),
                Preset::Tiled => {
                    let n = panes.len();
                    let cols = (n as f32).sqrt().ceil() as usize;
                    let base = n / cols;
                    let extra = n % cols;
                    let mut groups: Vec<&[PaneId]> = Vec::with_capacity(cols);
                    let mut start = 0;
                    for c in 0..cols {
                        let len = base + usize::from(c < extra);
                        groups.push(&panes[start..start + len]);
                        start += len;
                    }
                    preset_columns(&mut b, &groups, None)
                }
                Preset::MainVertical | Preset::MainHorizontal => {
                    let rest: Vec<PaneId> = panes.iter().copied().filter(|p| *p != main).collect();
                    let (dir, rest_dir) = if preset == Preset::MainVertical {
                        (SplitDir::Right, SplitDir::Down)
                    } else {
                        (SplitDir::Down, SplitDir::Right)
                    };
                    let first = b.leaf(main, None);
                    let second = preset_chain(&mut b, &rest, rest_dir, None)?;
                    b.split(dir, MAIN_RATIO, first, second, None)
                }
            }
        }?;
        Some(TileTree {
            root: Some(root),
            nodes: b.nodes,
            edge: Vec::new(),
        })
    }

    /// Serialise the tree topology as a [`Shape`] (`None` for an empty tree).
    pub fn shape(&self) -> Option<Shape> {
        fn rec(t: &TileTree, node: NodeId) -> Option<Shape> {
            if let Some(info) = t.split_info(node) {
                Some(Shape::Split {
                    dir: info.dir,
                    ratio: info.ratio,
                    first: Box::new(rec(t, info.first)?),
                    second: Box::new(rec(t, info.second)?),
                })
            } else {
                t.pane_of(node).map(Shape::Leaf)
            }
        }
        self.root.and_then(|r| rec(self, r))
    }

    /// Rebuild a tree from a [`Shape`]: each leaf's pane id is mapped through `panes`
    /// (`old pane id → new pane id`) and becomes the new leaf node id (pane/leaf identity);
    /// split nodes take fresh ids from `split_ids` (exactly [`Shape::split_count`] distinct ids,
    /// none colliding with a mapped pane id). Returns `None` for inconsistent input.
    pub fn from_shape<P: Copy + Ord>(
        shape: &Shape<P>,
        panes: &BTreeMap<P, PaneId>,
        split_ids: &[NodeId],
    ) -> Option<TileTree> {
        let needed = shape.split_count();
        if split_ids.len() < needed {
            return None;
        }
        let mut ids: Vec<NodeId> = split_ids[..needed].to_vec();
        ids.sort_unstable();
        ids.dedup();
        if ids.len() != needed {
            return None;
        }
        // Leaves come from `panes`; split ids must not collide with them.
        let mut mapped: Vec<PaneId> = panes.values().copied().collect();
        mapped.sort_unstable();
        mapped.dedup();
        if mapped.len() != panes.len() {
            return None;
        }
        if ids.iter().any(|id| mapped.contains(&PaneId(id.0))) {
            return None;
        }
        let mut b = PresetBuilder {
            nodes: BTreeMap::new(),
            splits: ids,
        };
        let root = shape_node(&mut b, shape, panes)?;
        Some(TileTree {
            root: Some(root),
            nodes: b.nodes,
            edge: Vec::new(),
        })
    }

    /// Swap the panes held by two leaves (tree shape and ratios stay put).
    pub fn swap_panes(&mut self, a: PaneId, b: PaneId) -> bool {
        if a == b {
            return false;
        }
        let Some(na) = self.leaf_node(a) else {
            return false;
        };
        let Some(nb) = self.leaf_node(b) else {
            return false;
        };
        for node in [na, nb] {
            if let Some(TileNode::Leaf { pane, .. }) = self.nodes.get_mut(&node) {
                *pane = if *pane == a { b } else { a };
            }
        }
        true
    }

    /// Move the divider of `pane`'s nearest split on the matching axis by `delta` of the split
    /// ratio: `Right`/`Down` move it right/down (ratio grows), `Left`/`Up` move it left/up
    /// (ratio shrinks). The pane on the leading side grows, the trailing side shrinks.
    /// Returns true when a matching ancestor split was adjusted.
    pub fn resize_dir(&mut self, pane: PaneId, dir: ResizeDir, delta: f32) -> bool {
        if !delta.is_finite() {
            return false;
        }
        let Some(leaf) = self.leaf_node(pane) else {
            return false;
        };
        let want = match dir {
            ResizeDir::Left | ResizeDir::Right => SplitDir::Right,
            ResizeDir::Up | ResizeDir::Down => SplitDir::Down,
        };
        let signed = if matches!(dir, ResizeDir::Right | ResizeDir::Down) {
            delta
        } else {
            -delta
        };
        let mut cur = self.parent_of(leaf);
        while let Some(id) = cur {
            let Some(info) = self.split_info(id) else {
                break;
            };
            if info.dir == want {
                return self.set_ratio(id, info.ratio + signed);
            }
            cur = self.parent_of(id);
        }
        false
    }

    /// Check structural invariants. `panes` is the set of pane ids that should exist in this tree.
    #[cfg(test)]
    pub fn validate(&self, panes: &BTreeSet<PaneId>) -> Result<(), String> {
        let Some(root) = self.root else {
            if panes.is_empty() && self.nodes.is_empty() {
                return Ok(());
            }
            return Err("empty root but panes/nodes remain".into());
        };
        if self.parent_of(root).is_some() {
            return Err("root has a parent".into());
        }
        if self.nodes.len() != self.count_nodes(root) {
            return Err("orphan nodes reachable from no root".into());
        }
        let mut seen_panes = BTreeSet::new();
        self.validate_node(root, None, &mut seen_panes)?;
        if seen_panes != *panes {
            return Err(format!(
                "pane set mismatch: tree {seen_panes:?}, expected {panes:?}"
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    fn count_nodes(&self, node: NodeId) -> usize {
        match self.nodes.get(&node) {
            Some(TileNode::Leaf { .. }) => 1,
            Some(TileNode::Split { first, second, .. }) => {
                1 + self.count_nodes(*first) + self.count_nodes(*second)
            }
            None => 0,
        }
    }

    #[cfg(test)]
    fn validate_node(
        &self,
        node: NodeId,
        expected_parent: Option<NodeId>,
        seen: &mut BTreeSet<PaneId>,
    ) -> Result<(), String> {
        match self.nodes.get(&node) {
            Some(TileNode::Leaf { pane, parent }) => {
                if *parent != expected_parent {
                    return Err(format!("leaf {node} parent mismatch"));
                }
                if !seen.insert(*pane) {
                    return Err(format!("pane {pane} appears twice"));
                }
                Ok(())
            }
            Some(TileNode::Split {
                dir: _,
                ratio,
                first,
                second,
                parent,
            }) => {
                if *parent != expected_parent {
                    return Err(format!("split {node} parent mismatch"));
                }
                if !ratio.is_finite() || *ratio < MIN_RATIO - 1e-6 || *ratio > MAX_RATIO + 1e-6 {
                    return Err(format!("split {node} ratio out of range: {ratio}"));
                }
                if first == second || *first == node || *second == node {
                    return Err(format!("split {node} has invalid children"));
                }
                self.validate_node(*first, Some(node), seen)?;
                self.validate_node(*second, Some(node), seen)?;
                Ok(())
            }
            None => Err(format!("missing node {node}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn tiles_cover_the_stage_without_overlap() {
        let mut t = TileTree::new(NodeId(1), PaneId(1));
        t.split(NodeId(1), SplitDir::Right, PaneId(2), NodeId(10));
        t.split(NodeId(2), SplitDir::Down, PaneId(3), NodeId(11));
        let tiles = t.tiles();
        assert_eq!(
            tiles.panes.iter().map(|p| p.0).collect::<Vec<_>>(),
            t.pane_ids()
        );
        assert_eq!(tiles.splits.len(), 2);
        let area: f32 = tiles.panes.iter().map(|(_, [_, _, w, h])| w * h).sum();
        assert!((area - 1.0).abs() < 1e-5, "{area}");
        for (i, (_, a)) in tiles.panes.iter().enumerate() {
            for (_, b) in &tiles.panes[i + 1..] {
                let apart =
                    |i: usize| a[i] + a[i + 2] <= b[i] + 1e-5 || b[i] + b[i + 2] <= a[i] + 1e-5;
                assert!(apart(0) || apart(1), "{a:?} overlaps {b:?}");
            }
        }
    }

    #[test]
    fn single_pane_is_valid() {
        let t = TileTree::new(NodeId(1), PaneId(100));
        assert_eq_tree(&t, &[PaneId(100)]);
        assert_eq!(t.leaf_count(), 1);
        assert_eq!(t.root(), Some(NodeId(1)));
    }

    /// Panes with these ids.
    fn panes<const N: usize>(ids: [u64; N]) -> Vec<PaneId> {
        ids.map(PaneId).into()
    }

    fn assert_eq_tree(t: &TileTree, panes: &[PaneId]) {
        let set: BTreeSet<PaneId> = panes.iter().copied().collect();
        t.validate(&set).unwrap();
    }

    #[test]
    fn splitting_same_direction_rebalances_to_equal_columns() {
        let mut t = TileTree::new(NodeId(1), PaneId(100));
        // A | B
        assert!(t.split(NodeId(1), SplitDir::Right, PaneId(2), NodeId(3)));
        let root = t.root().unwrap();
        assert!((t.ratio(root).unwrap() - 0.5).abs() < 1e-6);
        // (A) | (B | C) with root 1/3 and inner 1/2 => three equal columns.
        assert!(t.split(NodeId(2), SplitDir::Right, PaneId(4), NodeId(5)));
        assert!((t.ratio(root).unwrap() - 1.0 / 3.0).abs() < 1e-6);
        assert!((t.ratio(NodeId(5)).unwrap() - 0.5).abs() < 1e-6);
        // Split C => four equal columns.
        assert!(t.split(NodeId(4), SplitDir::Right, PaneId(6), NodeId(7)));
        assert!((t.ratio(root).unwrap() - 0.25).abs() < 1e-6);
        assert!((t.ratio(NodeId(5)).unwrap() - (1.0 / 3.0)).abs() < 1e-6);
        assert!((t.ratio(NodeId(7)).unwrap() - 0.5).abs() < 1e-6);
        assert_eq_tree(&t, &panes([100, 2, 4, 6]));
        assert_eq!(t.leaf_count(), 4);
    }

    #[test]
    fn close_promotes_sibling_and_rebalances() {
        let mut t = TileTree::new(NodeId(1), PaneId(100));
        t.split(NodeId(1), SplitDir::Right, PaneId(2), NodeId(3)); // A | B
        t.split(NodeId(2), SplitDir::Right, PaneId(4), NodeId(5)); // A | (B | C)
        let root = t.root().unwrap();
        // Close B (middle): A | C with root rebalanced to 0.5.
        assert_eq!(t.close(NodeId(2)), Some(PaneId(2)));
        assert!((t.ratio(root).unwrap() - 0.5).abs() < 1e-6);
        assert_eq_tree(&t, &panes([100, 4]));
        // Close A (first): root becomes the inner split B?C which now holds 100 | C.
        assert_eq!(t.close(NodeId(1)), Some(PaneId(100)));
        assert_eq!(t.leaf_count(), 1);
        assert_eq_tree(&t, &panes([4]));
        assert_eq!(t.close(t.leaf_node(PaneId(4)).unwrap()), Some(PaneId(4)));
        assert!(t.is_empty());
        assert_eq_tree(&t, &[]);
    }

    #[test]
    fn mixed_directions_equalize_to_quad() {
        let mut t = TileTree::new(NodeId(1), PaneId(100));
        t.split(NodeId(1), SplitDir::Right, PaneId(2), NodeId(3)); // A | B
        t.split(NodeId(1), SplitDir::Down, PaneId(4), NodeId(5)); // (A / C) | B
        t.split(NodeId(2), SplitDir::Down, PaneId(6), NodeId(7)); // (A / C) | (B / D)
        t.set_ratio(NodeId(3), 0.8);
        t.equalize();
        for id in [3, 5, 7] {
            assert!(
                (t.ratio(NodeId(id)).unwrap() - 0.5).abs() < 1e-6,
                "split {id}"
            );
        }
        assert_eq_tree(&t, &panes([100, 2, 4, 6]));
        let order: Vec<PaneId> = t.pane_ids();
        assert_eq!(order, panes([100, 4, 2, 6]));
    }

    #[test]
    fn ratio_clamps_and_rejects_garbage() {
        let mut t = TileTree::new(NodeId(1), PaneId(100));
        t.split(NodeId(1), SplitDir::Right, PaneId(2), NodeId(3));
        assert!(t.set_ratio(NodeId(3), 0.0));
        assert_eq!(t.ratio(NodeId(3)), Some(MIN_RATIO));
        assert!(t.set_ratio(NodeId(3), 99.0));
        assert_eq!(t.ratio(NodeId(3)), Some(MAX_RATIO));
        assert!(!t.set_ratio(NodeId(3), f32::NAN));
        assert!(!t.set_ratio(NodeId(999), 0.5));
        assert!(!t.set_ratio(NodeId(1), 0.5));
    }

    #[test]
    fn invalid_splits_are_rejected() {
        let mut t = TileTree::new(NodeId(1), PaneId(100));
        assert!(!t.split(NodeId(1), SplitDir::Right, PaneId(1), NodeId(2))); // duplicate leaf id
        assert!(!t.split(NodeId(1), SplitDir::Right, PaneId(2), NodeId(2))); // leaf == split
        assert!(!t.split(NodeId(99), SplitDir::Right, PaneId(2), NodeId(3))); // missing leaf
        assert!(!t.split(NodeId(1), SplitDir::Right, PaneId(2), NodeId(1))); // split id collides with leaf
        assert_eq_tree(&t, &panes([100]));
    }

    fn preset_ids(n: u64) -> Vec<NodeId> {
        (1000..1000 + n).map(NodeId).collect()
    }

    #[test]
    fn presets_build_valid_trees_for_every_pane_count() {
        for n in 1..=5u64 {
            let p: Vec<PaneId> = (1..=n).map(PaneId).collect();
            for preset in Preset::CYCLE {
                let t = TileTree::preset(&p, p[0], preset, &preset_ids(n)).expect("preset");
                let set: BTreeSet<PaneId> = p.iter().copied().collect();
                t.validate(&set)
                    .unwrap_or_else(|e| panic!("{preset:?} n={n}: {e}"));
                assert_eq!(t.leaf_count(), n as usize);
                let mut got = t.pane_ids();
                got.sort();
                assert_eq!(got, p, "{preset:?} n={n} keeps every pane once");
            }
        }
    }

    #[test]
    fn even_presets_split_equally_along_their_axis() {
        let p = panes([1, 2, 3]);
        let h = TileTree::preset(&p, PaneId(1), Preset::EvenHorizontal, &preset_ids(3)).unwrap();
        assert_eq!(h.pane_ids(), p);
        let root = h.split_info(h.root().unwrap()).unwrap();
        assert_eq!(root.dir, SplitDir::Right);
        assert!((root.ratio - 1.0 / 3.0).abs() < 1e-6);
        let inner = h.split_info(root.second).unwrap();
        assert_eq!(inner.dir, SplitDir::Right);
        assert!((inner.ratio - 0.5).abs() < 1e-6);

        let v = TileTree::preset(&p, PaneId(1), Preset::EvenVertical, &preset_ids(3)).unwrap();
        let root = v.split_info(v.root().unwrap()).unwrap();
        assert_eq!(root.dir, SplitDir::Down);
        assert!((root.ratio - 1.0 / 3.0).abs() < 1e-6);
        assert_eq!(v.split_info(root.second).unwrap().dir, SplitDir::Down);
    }

    #[test]
    fn main_presets_hoist_the_active_pane() {
        let p = panes([1, 2, 3, 4]);
        // Active pane 3 is hoisted first; the rest keep their order.
        let mv = TileTree::preset(&p, PaneId(3), Preset::MainVertical, &preset_ids(4)).unwrap();
        assert_eq!(mv.pane_ids(), panes([3, 1, 2, 4]));
        let root = mv.split_info(mv.root().unwrap()).unwrap();
        assert_eq!(root.dir, SplitDir::Right);
        assert!((root.ratio - MAIN_RATIO).abs() < 1e-6);
        // The right column stacks the remaining three panes evenly.
        let col = mv.split_info(root.second).unwrap();
        assert_eq!(col.dir, SplitDir::Down);
        assert!((col.ratio - 1.0 / 3.0).abs() < 1e-6);

        let mh = TileTree::preset(&p, PaneId(2), Preset::MainHorizontal, &preset_ids(4)).unwrap();
        assert_eq!(mh.pane_ids(), panes([2, 1, 3, 4]));
        let root = mh.split_info(mh.root().unwrap()).unwrap();
        assert_eq!(root.dir, SplitDir::Down);
        assert!((root.ratio - MAIN_RATIO).abs() < 1e-6);
        let row = mh.split_info(root.second).unwrap();
        assert_eq!(row.dir, SplitDir::Right);
        assert!((row.ratio - 1.0 / 3.0).abs() < 1e-6);
    }

    #[test]
    fn tiled_preset_builds_a_square_grid() {
        // 4 panes → 2×2: equal columns, each split into two equal rows.
        let p = panes([1, 2, 3, 4]);
        let t = TileTree::preset(&p, PaneId(1), Preset::Tiled, &preset_ids(4)).unwrap();
        assert_eq!(t.pane_ids(), p);
        let root = t.split_info(t.root().unwrap()).unwrap();
        assert_eq!(root.dir, SplitDir::Right);
        assert!((root.ratio - 0.5).abs() < 1e-6);
        for col in [root.first, root.second] {
            let c = t.split_info(col).unwrap();
            assert_eq!(c.dir, SplitDir::Down);
            assert!((c.ratio - 0.5).abs() < 1e-6);
        }
        // 5 panes → 3 equal columns of 2, 2, 1 panes.
        let p5 = panes([1, 2, 3, 4, 5]);
        let t5 = TileTree::preset(&p5, PaneId(1), Preset::Tiled, &preset_ids(5)).unwrap();
        assert_eq!(t5.pane_ids(), p5);
        let root = t5.split_info(t5.root().unwrap()).unwrap();
        assert_eq!(root.dir, SplitDir::Right);
        assert!((root.ratio - 1.0 / 3.0).abs() < 1e-6);
        let rest = t5.split_info(root.second).unwrap();
        assert_eq!(rest.dir, SplitDir::Right);
        assert!((rest.ratio - 0.5).abs() < 1e-6);
    }

    #[test]
    fn preset_rejects_bad_input() {
        assert!(TileTree::preset(&[], PaneId(1), Preset::Tiled, &preset_ids(1)).is_none());
        assert!(
            TileTree::preset(&panes([1, 2]), PaneId(9), Preset::Tiled, &preset_ids(2)).is_none()
        );
        assert!(
            TileTree::preset(&panes([1, 1]), PaneId(1), Preset::Tiled, &preset_ids(2)).is_none()
        );
        // Not enough split ids, duplicate split ids, or a split id colliding with a pane.
        assert!(
            TileTree::preset(&panes([1, 2, 3]), PaneId(1), Preset::Tiled, &preset_ids(1)).is_none()
        );
        assert!(
            TileTree::preset(
                &panes([1, 2, 3]),
                PaneId(1),
                Preset::Tiled,
                &[NodeId(5), NodeId(5)]
            )
            .is_none()
        );
        assert!(
            TileTree::preset(
                &panes([1, 2, 3]),
                PaneId(1),
                Preset::Tiled,
                &[NodeId(1), NodeId(5)]
            )
            .is_none()
        );
        // One pane needs no split ids.
        assert!(TileTree::preset(&panes([1]), PaneId(1), Preset::MainVertical, &[]).is_some());
    }

    #[test]
    fn preset_names_and_cycle_order() {
        assert_eq!(Preset::default(), Preset::Tiled);
        assert_eq!(Preset::Tiled.next(), Preset::EvenHorizontal);
        assert_eq!(Preset::EvenHorizontal.next(), Preset::EvenVertical);
        assert_eq!(Preset::EvenVertical.next(), Preset::MainVertical);
        assert_eq!(Preset::MainVertical.next(), Preset::MainHorizontal);
        assert_eq!(Preset::MainHorizontal.next(), Preset::Tiled);
        assert_eq!(
            Preset::from_name("main-vertical"),
            Some(Preset::MainVertical)
        );
        assert_eq!(Preset::from_name("bogus"), None);
    }

    #[test]
    fn swap_exchanges_panes_and_keeps_shape() {
        let mut t = TileTree::new(NodeId(1), PaneId(10));
        t.split(NodeId(1), SplitDir::Right, PaneId(2), NodeId(3)); // 10 | 2
        t.split(NodeId(2), SplitDir::Down, PaneId(4), NodeId(5)); // 10 | (2 / 4)
        assert_eq!(t.pane_ids(), panes([10, 2, 4]));
        let ratio_root = t.ratio(t.root().unwrap()).unwrap();
        assert!(t.swap_panes(PaneId(10), PaneId(4)));
        assert_eq!(t.pane_ids(), panes([4, 2, 10]));
        assert_eq!(t.leaf_count(), 3);
        assert_eq!(t.ratio(t.root().unwrap()).unwrap(), ratio_root);
        // Focus/leaf lookup follows the pane, not the node id.
        assert_eq!(
            t.pane_of(t.leaf_node(PaneId(10)).unwrap()),
            Some(PaneId(10))
        );
        assert_eq!(t.pane_of(t.leaf_node(PaneId(4)).unwrap()), Some(PaneId(4)));
        assert!(!t.swap_panes(PaneId(10), PaneId(10)));
        assert!(!t.swap_panes(PaneId(10), PaneId(99)));
        assert_eq_tree(&t, &panes([10, 2, 4]));
    }

    #[test]
    fn resize_dir_moves_nearest_divider_and_clamps() {
        let mut t = TileTree::new(NodeId(1), PaneId(10));
        t.split(NodeId(1), SplitDir::Right, PaneId(2), NodeId(3)); // 10 | 2
        let root = t.root().unwrap();
        // Right moves the divider right: the left pane grows.
        assert!(t.resize_dir(PaneId(10), ResizeDir::Right, 0.1));
        assert!((t.ratio(root).unwrap() - 0.6).abs() < 1e-6);
        // Left moves it back left.
        assert!(t.resize_dir(PaneId(2), ResizeDir::Left, 0.1));
        assert!((t.ratio(root).unwrap() - 0.5).abs() < 1e-6);
        // Right from the right-hand pane moves the same divider right (left pane grows).
        assert!(t.resize_dir(PaneId(2), ResizeDir::Right, 0.1));
        assert!((t.ratio(root).unwrap() - 0.6).abs() < 1e-6);
        // Clamps at the ratio bounds.
        for _ in 0..20 {
            t.resize_dir(PaneId(10), ResizeDir::Right, 0.2);
        }
        assert_eq!(t.ratio(root), Some(MAX_RATIO));
        for _ in 0..20 {
            t.resize_dir(PaneId(10), ResizeDir::Left, 0.2);
        }
        assert_eq!(t.ratio(root), Some(MIN_RATIO));
        // No vertical split → vertical resize is a no-op; missing pane is false.
        assert!(!t.resize_dir(PaneId(10), ResizeDir::Down, 0.1));
        assert!(!t.resize_dir(PaneId(99), ResizeDir::Right, 0.1));
        assert!(!t.resize_dir(PaneId(10), ResizeDir::Right, f32::NAN));

        // Vertical: Down moves the divider down, Up moves it up.
        let mut v = TileTree::new(NodeId(1), PaneId(10));
        v.split(NodeId(1), SplitDir::Down, PaneId(2), NodeId(3));
        let vroot = v.root().unwrap();
        assert!(v.resize_dir(PaneId(10), ResizeDir::Down, 0.1));
        assert!((v.ratio(vroot).unwrap() - 0.6).abs() < 1e-6);
        assert!(v.resize_dir(PaneId(10), ResizeDir::Up, 0.1));
        assert!((v.ratio(vroot).unwrap() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn shape_roundtrips_and_rebuilds_with_mapped_panes() {
        let mut t = TileTree::new(NodeId(1), PaneId(10));
        t.split(NodeId(1), SplitDir::Right, PaneId(2), NodeId(3));
        t.split(NodeId(2), SplitDir::Down, PaneId(4), NodeId(5));
        t.set_ratio(t.root().unwrap(), 0.4);
        let shape = t.shape().expect("shape");
        assert_eq!(shape.leaves(), panes([10, 2, 4]));
        assert_eq!(shape.split_count(), 2);
        // Remap panes 10→100, 2→200, 4→400 with fresh split ids.
        let map: BTreeMap<_, _> = [(10, 100), (2, 200), (4, 400)]
            .map(|(old, new)| (PaneId(old), PaneId(new)))
            .into();
        let rebuilt =
            TileTree::from_shape(&shape, &map, &[NodeId(50), NodeId(60)]).expect("rebuilt");
        assert_eq!(rebuilt.pane_ids(), panes([100, 200, 400]));
        // Topology and ratios match the saved shape with the remapped pane ids.
        let Some(Shape::Split {
            dir,
            ratio,
            first,
            second,
        }) = rebuilt.shape()
        else {
            panic!("expected root split");
        };
        assert_eq!(dir, SplitDir::Right);
        assert!((ratio - 0.4).abs() < 1e-6);
        assert_eq!(*first, Shape::Leaf(PaneId(100)));
        let Shape::Split {
            dir: inner_dir,
            ratio: inner_ratio,
            first: inner_first,
            second: inner_second,
        } = *second
        else {
            panic!("expected inner split");
        };
        assert_eq!(inner_dir, SplitDir::Down);
        assert!((inner_ratio - 0.5).abs() < 1e-6);
        assert_eq!(*inner_first, Shape::Leaf(PaneId(200)));
        assert_eq!(*inner_second, Shape::Leaf(PaneId(400)));
        assert_eq_tree(&rebuilt, &panes([100, 200, 400]));
        // Shape of an empty tree is None.
        assert!(TileTree::default().shape().is_none());
        // Inconsistent input is rejected.
        assert!(TileTree::from_shape(&Shape::Leaf(PaneId(99)), &map, &[]).is_none());
        let dup = Shape::Split {
            dir: SplitDir::Right,
            ratio: 0.5,
            first: Box::new(Shape::Leaf(PaneId(10))),
            second: Box::new(Shape::Leaf(PaneId(10))),
        };
        assert!(TileTree::from_shape(&dup, &map, &[NodeId(50)]).is_none());
        assert!(TileTree::from_shape(&shape, &map, &[NodeId(50)]).is_none()); // too few split ids
        assert!(TileTree::from_shape(&shape, &map, &[NodeId(50), NodeId(50)]).is_none()); // duplicate split ids
        assert!(TileTree::from_shape(&shape, &map, &[NodeId(100), NodeId(60)]).is_none()); // collides with a pane
        // Ratios clamp to the tree bounds when rebuilt.
        let wild = Shape::Split {
            dir: SplitDir::Down,
            ratio: 5.0,
            first: Box::new(Shape::Leaf(PaneId(10))),
            second: Box::new(Shape::Leaf(PaneId(2))),
        };
        let clamped = TileTree::from_shape(&wild, &map, &[NodeId(70)]).expect("clamped");
        assert_eq!(clamped.ratio(clamped.root().unwrap()), Some(MAX_RATIO));
    }

    #[test]
    fn randomized_operations_keep_invariants() {
        // Deterministic LCG, no external rand dependency.
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        for _round in 0..60 {
            let mut t = TileTree::new(NodeId(1), PaneId(1));
            let mut panes = BTreeSet::from([PaneId(1)]);
            let mut next_id = 2u64;
            for _step in 0..40 {
                let leaves: Vec<(PaneId, NodeId)> = t.leaves();
                let op = next() % 10;
                if op < 6 || leaves.len() <= 1 {
                    // split a random leaf
                    let (_, leaf) = leaves[(next() as usize) % leaves.len()];
                    let dir = if next() % 2 == 0 {
                        SplitDir::Right
                    } else {
                        SplitDir::Down
                    };
                    let new_leaf = PaneId(next_id);
                    let new_split = next_id + 1;
                    next_id += 2;
                    assert!(t.split(leaf, dir, new_leaf, NodeId(new_split)));
                    panes.insert(new_leaf);
                } else if op < 9 {
                    // close a random leaf
                    let (pane, leaf) = leaves[(next() as usize) % leaves.len()];
                    assert_eq!(t.close(leaf), Some(pane));
                    panes.remove(&pane);
                } else {
                    // drag a random split
                    let splits: Vec<NodeId> = (1..next_id)
                        .filter(|id| t.split_info(NodeId(*id)).is_some())
                        .map(NodeId)
                        .collect();
                    if let Some(id) = splits.get((next() as usize) % splits.len().max(1)) {
                        let r = (next() % 200) as f32 / 100.0 - 0.5;
                        assert!(t.set_ratio(*id, r));
                    }
                }
                let set: BTreeSet<PaneId> = t.pane_ids().into_iter().collect();
                assert_eq!(set, panes, "pane set diverged");
                t.validate(&panes)
                    .unwrap_or_else(|e| panic!("invariant: {e}"));
                assert_eq!(t.leaf_count(), panes.len());
            }
        }
    }
}
