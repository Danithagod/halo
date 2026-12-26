//! The tiled panes, their headers and the dividers between them.
//!
//! Panes are placed from one flat list, each keyed by its id, so a pane that moves or grows when
//! the layout changes glides there instead of being torn down and mounted under another split.

use rune::{Color, Cursor, Curve, Easing, El, Transition, Tx, col, el, icon, row, text};
use rune_kit::shell::TabItemStatus;

use crate::app::{Float, PaneDrag, State, Target};
use crate::cli::Doing;
use crate::palette::Action;
use crate::terminal::alerts::ProgressKind;
use crate::terminal::{self, Pane, commands, osc};
use crate::theme::{self, DIVIDER, GAP, space};
use crate::tiling::{NodeId, SplitDir, Tiles};
use crate::ui::side_tabs::{self, MARK};
use crate::ui::{footer, icons, keys, page, terminal_view};

pub fn stage(s: &State) -> El {
    let root = col()
        .key("stage")
        .h_full()
        .grow(1.0)
        .flex_basis(0.0)
        .min_w(0.0)
        .min_h(0.0)
        .px(GAP / 2.0)
        .pb(if s.chrome.status_rail { 0.0 } else { GAP / 2.0 })
        .on_layout_tx(|s: &mut State, rect: [f32; 4], tx: &mut Tx| {
            s.stage_rect = rect;
            if s.fit_float() {
                tx.instant();
            } else if s.overview.is_none() {
                tx.live_only();
            }
        });
    let Some(w) = s.ws().filter(|w| !w.tree.is_empty()) else {
        return root.child(empty_state(s));
    };

    let order = w.tree.pane_ids();
    let tiles = match w.zoomed.filter(|z| w.panes.contains_key(z)) {
        Some(zoomed) => Tiles {
            panes: vec![(zoomed, [0.0, 0.0, 1.0, 1.0])],
            splits: Vec::new(),
        },
        None => w.tree.tiles(),
    };
    let mut space = el()
        .key(format!("workspace-{}", w.id.0))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .transition(Transition::asymmetric(
            Transition::opacity(),
            Transition::none(),
        ))
        .transition_motion(
            Curve::tween(0.12, Easing::EASE_OUT),
            Curve::tween(0.0, Easing::EASE_OUT),
        );
    for (id, rect) in tiles.panes {
        if let Some(pane) = w.panes.get(&id) {
            let index = order.iter().position(|p| *p == id).map_or(0, |i| i + 1);
            let active = w.active == Some(id) && !s.float_focused();
            let tile = pane_el(s, pane, Some(index), active);
            space = space.child(at(rect).key(format!("tile-{id}")).child(tile));
        }
    }
    for (id, dir, ratio, rect) in tiles.splits {
        space = space
            .child(split_el(id, rect))
            .child(divider(s, id, dir, ratio, rect));
    }
    if let Some(PaneDrag {
        target: Some(Target::Pane { rect, .. }),
        ..
    }) = s.pane_drag
    {
        let accent = theme::kit().c.border_focus;
        let area = el()
            .w_full()
            .h_full()
            .fill(accent.alpha(0.16))
            .border(1.0, accent);
        space = space.child(at(rect).key("drop-area").a11y_hidden().child(area));
    }
    root.child(space)
        .children(s.float.as_ref().map(|f| float_el(s, f)))
}

/// The floating pane, with a corner that resizes it.
fn float_el(s: &State, float: &Float) -> El {
    let k = theme::kit();
    let [x, y, w, h] = float.rect;
    let grip = el()
        .key("float-grip")
        .role("separator")
        .label("Resize the floating pane")
        .pin(None, None, Some(0.0), Some(0.0))
        .size(14.0, 14.0)
        .hit()
        .cursor(Cursor::ResizeNwse)
        .on_drag(|s: &mut State, d: &mut rune::Drag, tx: &mut Tx| s.drag_float(true, d, tx))
        .child(
            el().pin(None, None, Some(3.0), Some(3.0))
                .size(7.0, 7.0)
                .border_sides([0.0, 1.0, 1.0, 0.0], k.c.border_strong),
        );
    el().key(format!("float-{}", float.pane.id))
        .absolute(x, y)
        .size(w, h)
        .transition(Transition::opacity())
        .child(pane_el(s, &float.pane, None, float.focused))
        .child(grip)
}

/// A box over `rect`, given in fractions of the stage, inset by half the gap between tiles.
fn at([x, y, w, h]: [f32; 4]) -> El {
    el().pin_frac(Some(x), Some(y), Some(1.0 - x - w), Some(1.0 - y - h))
        .padding(GAP / 2.0)
}

/// Draws nothing: it measures the split, which turns a divider's drag into a ratio.
fn split_el(id: NodeId, [x, y, w, h]: [f32; 4]) -> El {
    el().key(format!("split-{id}"))
        .pin_frac(Some(x), Some(y), Some(1.0 - x - w), Some(1.0 - y - h))
        .a11y_hidden()
        .on_layout_tx(move |s: &mut State, [_, _, w, h], tx: &mut Tx| {
            s.note_split_extent(id, w, h);
            tx.live_only();
        })
}

/// The gap between two tiles. It shows a line only while it can be, or is being, dragged. Its ends
/// stop short of the dividers they meet, so each has its own place to press.
fn divider(s: &State, id: NodeId, dir: SplitDir, ratio: f32, [x, y, w, h]: [f32; 4]) -> El {
    let k = theme::kit();
    let accent = k.c.border_focus;
    let rest = if s.dragging_split == Some(id) {
        accent
    } else {
        accent.alpha(0.0)
    };
    let line = el().fill(rest).group_fill(accent);
    let bar = row()
        .key(format!("divider-{id}"))
        .role("separator")
        .label("Resize panes")
        .center()
        .hit()
        .hover_group()
        .on_drag(move |s: &mut State, d: &mut rune::Drag, tx: &mut Tx| s.drag_divider(id, d, tx));
    match dir {
        SplitDir::Right => bar
            .pin_frac(Some(x + w * ratio), Some(y), None, Some(1.0 - y - h))
            .ml(-DIVIDER / 2.0)
            .w(DIVIDER)
            .my(DIVIDER / 2.0)
            .cursor(Cursor::ResizeEw)
            .child(line.w(1.0).h_full()),
        SplitDir::Down => bar
            .pin_frac(Some(x), Some(y + h * ratio), Some(1.0 - x - w), None)
            .mt(-DIVIDER / 2.0)
            .h(DIVIDER)
            .mx(DIVIDER / 2.0)
            .cursor(Cursor::ResizeNs)
            .child(line.h(1.0).w_full()),
    }
}

/// How long a command has to take for the header to say so.
const SLOW: std::time::Duration = std::time::Duration::from_secs(2);

/// A pane and its header. `index` is its number in the layout, or `None` while it floats.
fn pane_el(s: &State, pane: &Pane, index: Option<usize>, active: bool) -> El {
    let k = theme::kit();
    let id = pane.id;
    let meta = &pane.view.meta;
    let (state, state_color) = if let Some(code) = meta.exit_code {
        (Some(format!("exit {code}")), k.c.warning.fg)
    } else if meta.scrollback > 0 {
        (Some(format!("↑ {}", meta.scrollback)), k.c.text_accent)
    } else {
        (None, k.c.text_faint)
    };
    let spoken = if pane.is_exited() {
        "exited"
    } else if let Some(held) = &pane.block {
        held.block.kind()
    } else if pane.is_live() {
        "live"
    } else {
        "demo"
    };

    // The footer says it for the pane that has the keys: here only what is different.
    let said = s.here().filter(|_| s.chrome.status_rail);
    let said = said.and_then(|p| s.branch_of(p));
    let branch = s.branch_of(pane).filter(|b| said != Some(b));
    let branch = branch.map(|b| footer::branch(b, k.c.text_faint));

    // A box is a key: what a pane is doing is a mark and a word.
    let word = |t: String, color: Color| text(t).font(k.ty.small).color(color);
    let marked = |color: Color, t: String| {
        let square = el().size(MARK, MARK).fill(color);
        row()
            .gap(space::M)
            .items_center()
            .child(square)
            .child(word(t, color))
    };
    let doing = s.doing(pane);
    let mut states = row().gap(space::L).items_center();
    if let Some(cmd) = pane.view.command.as_deref() {
        states = states.child(word(osc::command_label(cmd), k.c.text_faint));
    } else if let Some(end) = pane.view.outcome {
        let took = commands::duration_label(end.took);
        match end.status {
            Some(status) if end.failed() => {
                let label = if end.took >= SLOW {
                    format!("exit {status} · {took}")
                } else {
                    format!("exit {status}")
                };
                states = states.child(marked(k.c.danger.fg, label));
            }
            _ if end.took >= SLOW => states = states.child(word(took, k.c.text_faint)),
            _ => {}
        }
    }
    if let Some(doing) = doing {
        let name = doing.name().to_string();
        states = states.child(match doing {
            Doing::Working => row()
                .gap(space::M)
                .items_center()
                .child(side_tabs::dot(TabItemStatus::Busy))
                .child(word(name, k.c.text_muted)),
            Doing::Waiting => marked(k.c.warning.fg, name),
            Doing::Done => marked(k.c.success.fg, name),
        });
    }
    if pane.view.bell && doing.is_none() {
        states = states.child(marked(k.c.warning.fg, "bell".into()));
    }
    if terminal::mouse::enabled(meta.mouse_mode) {
        states = states.child(word("mouse".into(), k.c.text_faint));
    }
    if meta.kitty_flags != 0 {
        states = states.child(word("kitty".into(), k.c.text_faint));
    }
    if let Some(state) = state {
        states = states.child(word(state, state_color));
    }

    let facts = pane.block.as_ref().map(|held| held.block.facts());
    let facts =
        (facts.into_iter().flatten()).map(|fact| text(fact).font(k.ty.small).color(k.c.text_faint));

    let header = row()
        .key(format!("pane-header-{id}"))
        .w_full()
        .h(s.chrome.header_h)
        .px(s.chrome.pad_x)
        .gap(space::M)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .on_drag(move |s: &mut State, d: &mut rune::Drag, tx: &mut Tx| {
            if index.is_some() {
                s.drag_pane(id, d, tx);
            } else {
                s.drag_float(false, d, tx);
            }
        })
        .child(
            text(index.map_or("float".into(), |i| i.to_string()))
                .font(k.ty.small)
                .color(if active {
                    k.c.text_accent
                } else {
                    k.c.text_faint
                }),
        )
        .child(
            text(pane.label().to_string())
                .font(k.ty.small_medium)
                .color(if active {
                    k.c.text_base
                } else {
                    k.c.text_muted
                }),
        )
        .child(
            text(match &pane.block {
                // Its own bar says where it is.
                Some(held) if held.block.kind() == "browse" => String::new(),
                _ => pane.title(),
            })
            .font(k.ty.small)
            .color(k.c.text_faint)
            .grow(1.0)
            .shrink()
            .truncate(),
        )
        .children(branch)
        .children(facts)
        .child(states)
        .children(page::modes(s, pane));
    // A program that says how far it is gets a line along the bottom of the header.
    let progress = pane.view.progress.map(|p| {
        let (color, part) = match p.kind {
            ProgressKind::Normal => (k.c.border_focus, f32::from(p.percent) / 100.0),
            ProgressKind::Failed => (k.c.danger.fg, 1.0),
            ProgressKind::Paused => (k.c.warning.fg, f32::from(p.percent) / 100.0),
            ProgressKind::Unknown => (k.c.text_faint, 1.0),
        };
        el().key(format!("progress-{id}"))
            .pin_frac(Some(0.0), None, Some(1.0 - part), Some(0.0))
            .h(1.0)
            .fill(color)
    });
    let header = header.children(progress);

    col()
        .key(format!("pane-{id}"))
        .role("group")
        .label(match index {
            Some(i) => format!("Pane {i}, {}, {spoken}", pane.label()),
            None => format!("Floating pane, {}, {spoken}", pane.label()),
        })
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .clip_rounded(0.0)
        .fill(theme::term().bg)
        .border(
            1.0,
            if active {
                k.c.border_focus
            } else {
                k.c.border_base
            },
        )
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.focus_pane(id);
            s.commit_layout(tx);
        })
        .child(header)
        .child(page::build(s, pane).unwrap_or_else(|| terminal_view::build(s, pane, active)))
}

/// What to begin with, where there is no pane.
const FIRST: [(Action, &str); 3] = [
    (Action::NewWorkspace, "New workspace"),
    (Action::Presets, "Open a preset"),
    (Action::Palette, "All commands"),
];

fn empty_state(s: &State) -> El {
    let k = theme::kit();
    let rows = FIRST.map(|(action, does)| {
        row()
            .key(action.name())
            .role("button")
            .label(does)
            .w(280.0)
            .h(32.0)
            .px(space::L)
            .items_center()
            .hit()
            .fill(theme::pointed().alpha(0.0))
            .hover_fill(theme::pointed())
            .on_press(move |s: &mut State, tx: &mut Tx| {
                s.run_action(action, tx);
            })
            .child(text(does).font(k.ty.ui).color(k.c.text_base).grow(1.0))
            .child(keys::boxes(&s.keymap.hint(action)))
    });
    col()
        .key("empty-state")
        .w_full()
        .h_full()
        .center()
        .gap(space::XXL)
        .child(icon(&icons::MARK, 48.0).color(k.c.text_base).a11y_hidden())
        .child(col().children(rows))
}
