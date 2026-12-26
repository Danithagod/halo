//! The titlebar: workspace tabs, the new-workspace button and the command palette button.
//! Windows draws the caption buttons at its right end; the empty stretches drag the window.

use rune::{Cx, El, Tx, icon, row, text};
use rune_kit::shell::{TabItem, TabItemStatus, TabOrientation, TabStrip, WindowTitlebar};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant};
use rune_theme_opencode::icons;

use crate::app::{Closing, State, Workspace};
use crate::cli::Doing;
use crate::palette::Action;
use crate::terminal::Pane;
use crate::theme::{self, space};
use crate::ui::icons as ui_icons;
use crate::ui::side_tabs::{dot, words};

const TABS: &str = "workspaces";

/// The number of a workspace, which a key goes to. A name that ends in it says it already.
pub fn number(index: usize, name: &str, active: bool) -> El {
    let k = theme::kit();
    let color = if active {
        k.c.text_accent
    } else {
        k.c.text_faint
    };
    let number = (index + 1).to_string();
    if name.rsplit(' ').next() == Some(number.as_str()) {
        icon(&ui_icons::TERMINAL, 14.0).color(color).a11y_hidden()
    } else {
        text(number).font(k.ty.small).color(color)
    }
}

/// What a pane's mark says. `seen` panes are on screen, and say only that they work.
pub fn pane_status(s: &State, p: &Pane, seen: bool) -> Option<TabItemStatus> {
    let doing = s.doing(p);
    let news = p.view.bell || s.needs.iter().any(|n| n.pane == p.id);
    match doing {
        Some(Doing::Waiting) if !seen => Some(TabItemStatus::Attention),
        Some(Doing::Working) if seen || !news => Some(TabItemStatus::Busy),
        Some(Doing::Done) if news && !seen => Some(TabItemStatus::Unread),
        Some(Doing::Done) => None,
        _ if news && !seen => Some(TabItemStatus::Attention),
        _ => None,
    }
}

/// What a workspace's tab says about its panes: the most pressing of what they say.
pub fn status(s: &State, w: &Workspace, active: bool) -> Option<TabItemStatus> {
    let all = || w.panes.values().filter_map(|p| pane_status(s, p, active));
    [
        TabItemStatus::Attention,
        TabItemStatus::Busy,
        TabItemStatus::Unread,
    ]
    .into_iter()
    .find(|status| all().any(|s| s == *status))
}

pub fn bar(s: &State, cx: &mut Cx<State>) -> El {
    let k = theme::kit();
    let bar = WindowTitlebar::from_insets(cx.chrome_insets())
        .height(theme::TITLEBAR_H)
        .leading_padding(theme::GAP)
        .trailing_padding(theme::GAP)
        .fill(k.c.bg_deep);
    let name = || s.ws().map_or("halo", |w| w.name.as_str());
    if !s.chrome.command_bar {
        return bar.title(name()).build(k);
    }
    if s.chrome.vertical_tabs {
        return bar.title(name()).trailing(actions(s)).build(k);
    }

    let ids: Vec<String> = s.workspaces.iter().map(|w| w.id.0.to_string()).collect();
    let find = |s: &State, id: &str| s.workspaces.iter().position(|w| w.id.0.to_string() == id);
    let closable = s.workspaces.len() > 1;
    let tabs = s
        .workspaces
        .iter()
        .zip(&ids)
        .enumerate()
        .map(|(i, (w, id))| {
            let active = i == s.active_ws;
            // The strip would draw its marks round.
            let mark = status(s, w, active).map(|m| dot(m).role("img").label(words(Some(m))));
            let number = number(i, &w.name, active).on_layout_tx({
                let id = w.id;
                // Where a pane dragged up here would go.
                move |s: &mut State, [x, ..]: [f32; 4], tx: &mut Tx| {
                    s.tab_rects.insert(id, [x - 10.0, 0.0, 0.0, 0.0]);
                    tx.live_only();
                }
            });
            TabItem::new(id.as_str(), w.name.as_str())
                .avatar(
                    row()
                        .gap(space::S)
                        .items_center()
                        .child(number)
                        .children(mark),
                )
                .closable(closable)
        });
    let new = IconButton::new(&icons::PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label("New workspace")
        .on_press(|s: &mut State, tx: &mut Tx| {
            s.new_workspace();
            s.commit_layout(tx);
        })
        .build(k)
        .key("ws-new");
    let strip = TabStrip::new(TABS, TabOrientation::Horizontal)
        .label("Workspaces")
        .tabs(tabs)
        .active(ids.get(s.active_ws).map(String::as_str))
        .viewport_width(cx.layout_size(TABS).map(|size| size[0]))
        .intrinsic_widths(true)
        .row_height(26.0)
        .tab_radius(0.0)
        .gap(space::S)
        .fill(k.c.bg_deep)
        .trailing_action(new)
        .trailing_width(28.0)
        .drag_state(&s.tab_drag, |s: &mut State| &mut s.tab_drag)
        .on_reorder(move |s: &mut State, moved, tx| {
            if let Some(i) = find(s, &moved.id) {
                s.move_workspace(s.workspaces[i].id, moved.to);
                s.commit_layout(tx);
            }
        })
        .on_select(move |s: &mut State, id, tx| {
            if let Some(i) = find(s, id) {
                s.show_workspace(s.workspaces[i].id, tx);
            }
        })
        .on_close(move |s: &mut State, id, tx| {
            if let Some(i) = find(s, id) {
                s.close(Closing::Workspace(s.workspaces[i].id), tx);
            }
        })
        .on_double_click(move |s: &mut State, id, tx| {
            if let Some(i) = find(s, id) {
                s.select_workspace(i);
                s.open_rename(tx);
            }
        })
        .build(k);
    bar.tabs(strip).trailing(actions(s)).build(k)
}

/// The buttons at the right end.
fn actions(s: &State) -> El {
    let k = theme::kit();
    let commands = IconButton::new(k.glyph.search)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label("Command palette")
        .on_press(|s: &mut State, tx: &mut Tx| s.open_palette(tx))
        .build(k)
        .key("open-palette");
    let mut actions = row().items_center().gap(space::S);
    let waiting = s.waiting();
    if waiting > 0 {
        let count = Button::new(format!("{waiting} waiting"))
            .variant(ButtonVariant::GhostMuted)
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.run_action(Action::NeedsYou, tx);
            })
            .build(k)
            .key("needs-you");
        actions = actions.child(count);
    }
    actions.child(commands)
}
