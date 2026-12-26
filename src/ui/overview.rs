//! Every workspace at once, each as a card with its layout in small.

use rune::{El, ScrollSpec, TextStyle, Tx, col, el, icon, row, text};
use rune_kit::{ControlSize, IconButton, IconButtonVariant};
use rune_theme_opencode::icons as theme_icons;

use crate::app::overview::{CARD_GAP, MARGIN};
use crate::app::{Closing, State, Workspace};
use crate::hints::key;
use crate::terminal::Pane;
use crate::theme::{self, TITLEBAR_H, space};
use crate::ui::command_bar::{number, pane_status, status};
use crate::ui::icons;
use crate::ui::keys::hint;
use crate::ui::side_tabs::{dot, folder, title, words};

const CARD_MAX: f32 = 380.0;
const HEADER_H: f32 = 32.0;
/// Height of a layout for its width.
const SHAPE: f32 = 0.56;
/// The least a pane's box needs to say its folder too.
const TWO_LINES_H: f32 = 48.0;
/// Text from the terminals, too small to work with but enough to know them by.
const LINE_H: f32 = 10.0;

pub fn overlay(s: &State, win_w: f32) -> Option<El> {
    let selected = s.overview?.min(s.workspaces.len());
    let k = theme::kit();
    let columns = s.overview_columns();
    let gaps = CARD_GAP * (columns - 1) as f32;
    let width = ((win_w - 2.0 * MARGIN - gaps) / columns as f32)
        .min(CARD_MAX)
        .floor();
    let mut cards: Vec<El> = (s.workspaces.iter().enumerate())
        .map(|(i, w)| card(s, i, w, i == selected, width))
        .collect();
    cards.push(new_card(cards.len() == selected, cards.len(), width));
    let mut rows = Vec::new();
    while !cards.is_empty() {
        let rest = cards.split_off(columns.min(cards.len()));
        rows.push(row().gap(CARD_GAP).children(cards));
        cards = rest;
    }
    let grid = col()
        .key("overview-grid")
        .role("group")
        .label("Workspaces")
        .w_full()
        .grow(1.0)
        .flex_basis(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            row()
                .w_full()
                .justify_center()
                .py(MARGIN)
                .child(col().gap(CARD_GAP).children(rows)),
        );
    let hints = row()
        .w_full()
        .justify_center()
        .gap(space::XL)
        .pb(space::L)
        .child(hint(&key("↑↓←→", "select")))
        .child(hint(&key("Enter", "go")))
        .child(hint(&key("Shift+↑↓←→", "move")))
        .child(hint(&key("Del", "close")))
        .child(hint(&key("Esc", "back")));
    Some(
        col()
            .key("overview")
            .role("dialog")
            .label("All workspaces")
            // The titlebar stays in reach.
            .pin(Some(0.0), Some(TITLEBAR_H), Some(0.0), Some(0.0))
            .fill(k.c.bg_deep)
            .hit()
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.overview = None;
                s.commit_layout(tx);
            })
            .child(grid)
            .child(hints),
    )
}

fn frame(key: String, selected: bool, width: f32) -> El {
    let k = theme::kit();
    let edge = if selected {
        k.c.border_focus
    } else {
        k.c.border_muted
    };
    col()
        .key(key)
        .role("button")
        .w(width)
        .fill(k.c.bg_base)
        .border(1.0, edge)
        .hover_group()
}

fn card(s: &State, index: usize, w: &Workspace, selected: bool, width: f32) -> El {
    let k = theme::kit();
    let id = w.id;
    let active = index == s.active_ws;
    let mark = status(s, w, active);
    let number = number(index, &w.name, active);
    let name = text(w.name.clone())
        .font(k.ty.ui_medium)
        .color(k.c.text_base)
        .truncate()
        .min_w(0.0)
        .shrink();
    let mut header = row()
        .w_full()
        .h(HEADER_H)
        .pl(space::L)
        .pr(space::S)
        .gap(space::M)
        .items_center()
        .child(number)
        .child(name)
        .children(mark.map(dot))
        .child(el().grow(1.0));
    if s.workspaces.len() > 1 {
        header = header.child(
            IconButton::new(k.glyph.close)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .label("Close workspace")
                .on_press(move |s: &mut State, tx: &mut Tx| s.close(Closing::Workspace(id), tx))
                .build(k)
                .key("close"),
        );
    }
    frame(format!("card-{}", id.0), selected, width)
        .label(w.name.clone())
        .description(words(mark))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.overview = None;
            s.show_workspace(id, tx);
        })
        .child(header)
        .child(layout(s, w, active, width))
}

/// The panes of a workspace where they are, by name.
fn layout(s: &State, w: &Workspace, active: bool, width: f32) -> El {
    let height = (width * SHAPE).round();
    const EDGE: f32 = 8.0;
    const GAP: f32 = 4.0;
    // One gap more than the room, for the one after the last pane.
    let place = |at: f32, size: f32| (at * (size + GAP)).round();
    let (inner_w, inner_h) = (width - 2.0 * EDGE, height - EDGE);
    let mut map = el().w(width).h(height);
    for (id, [x, y, pw, ph]) in w.tree.tiles().panes {
        let Some(pane) = w.panes.get(&id) else {
            continue;
        };
        let (left, top) = (place(x, inner_w), place(y, inner_h));
        let size = [
            (place(x + pw, inner_w) - left - GAP).max(1.0),
            (place(y + ph, inner_h) - top - GAP).max(1.0),
        ];
        let tile = tile(s, pane, active, w.active == Some(id), size);
        map = map.child(tile.absolute(EDGE + left, top));
    }
    map
}

fn tile(s: &State, pane: &Pane, on_screen: bool, active: bool, [w, h]: [f32; 2]) -> El {
    let k = theme::kit();
    let mark = pane_status(s, pane, on_screen);
    let kind = pane.block.as_ref().map(|held| held.block.kind());
    let color = if active {
        k.c.text_base
    } else {
        k.c.text_muted
    };
    let mut tile = col()
        .size(w, h)
        .px(space::M)
        .py(space::S)
        .clip_rounded(0.0)
        .fill(k.c.bg_deep)
        .border(
            1.0,
            if active {
                k.c.border_strong
            } else {
                k.c.border_muted
            },
        )
        .child(
            row()
                .w_full()
                .gap(space::M)
                .items_center()
                .child(icon(icons::pane(kind), 12.0).color(k.c.icon_muted))
                .child(
                    text(title(pane).to_string())
                        .font(k.ty.small)
                        .color(color)
                        .truncate()
                        .min_w(0.0)
                        .grow(1.0),
                )
                .children(mark.map(dot)),
        );
    if pane.block.is_some() || h < TWO_LINES_H {
        return tile;
    }
    tile = tile.child(
        text(folder(pane))
            .font(k.ty.small)
            .color(k.c.text_faint)
            .truncate(),
    );
    let lines = s
        .overview_lines
        .get(&pane.id)
        .map_or(&[][..], Vec::as_slice);
    let room = ((h - TWO_LINES_H) / LINE_H) as usize;
    let small = TextStyle {
        size: 7.5,
        line_height: LINE_H,
        ..s.term_style
    };
    let shown = &lines[lines.len().saturating_sub(room)..];
    tile.child(
        col()
            .pt(space::M)
            .a11y_hidden()
            .children(shown.iter().map(|line| {
                text(line.clone())
                    .font(small)
                    .color(k.c.text_faint)
                    .h(LINE_H)
            })),
    )
}

fn new_card(selected: bool, index: usize, width: f32) -> El {
    let k = theme::kit();
    let height = HEADER_H + (width * SHAPE).round();
    frame("card-new".into(), selected, width)
        .label("New workspace")
        .h(height)
        .center()
        .gap(space::M)
        .fill(k.c.bg_deep)
        .on_press(move |s: &mut State, tx: &mut Tx| s.overview_take(index, tx))
        .child(icon(&theme_icons::PLUS, 16.0).color(k.c.icon_muted))
        .child(text("New workspace").font(k.ty.small).color(k.c.text_muted))
}
