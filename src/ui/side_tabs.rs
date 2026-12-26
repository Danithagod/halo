//! Workspace tabs down the side of the window, for `tabs = "vertical"`: their names, what goes on
//! in each, or every pane.

use rune::{Color, Cursor, El, Tx, col, el, row};
use rune_kit::shell::{RowStatus, Sidebar, SidebarRow, TabItemStatus};
use rune_theme_opencode::icons as theme_icons;

use crate::app::{Closing, State, Target, Workspace};
use crate::block::fit;
use crate::cli::Doing;
use crate::terminal::{Pane, short_cwd};
use crate::theme::{self, DIVIDER, GAP, TabsShow, space};
use crate::ui::command_bar::{number, pane_status, status};
use crate::ui::icons;

/// The most of the window the tabs may take.
const MAX_SHARE: f32 = 0.4;
/// The size of a layout's drawing, which has the place of the close button.
const MAP: [f32; 2] = [20.0, 14.0];
/// Letters of a folder's name after a pane.
const FOLDER_MAX: usize = 14;

/// The column, or `None` while the tabs are elsewhere.
pub fn column(s: &State, win_w: f32) -> Option<El> {
    if !s.chrome.side_tabs() {
        return None;
    }
    let k = theme::kit();
    let new = SidebarRow::new("New workspace")
        .icon(&theme_icons::PLUS)
        .height(row_h(s))
        .select_only()
        .on_select(|s: &mut State, tx: &mut Tx| {
            s.new_workspace();
            s.commit_layout(tx);
        })
        .build(k)
        .role("button")
        .key("ws-new");
    let mut list = Sidebar::new()
        .label("Workspaces")
        .inset(GAP)
        .row_gap(space::S);
    for (i, w) in s.workspaces.iter().enumerate() {
        list = list.child(workspace(s, i, w));
    }
    let edge = row()
        .key("tabs-edge")
        .role("separator")
        .label("Resize the workspace tabs")
        // Over the gap between the tabs and the panes.
        .pin(None, Some(0.0), Some(-(GAP + DIVIDER) / 2.0), Some(0.0))
        .w(DIVIDER)
        .center()
        .hit()
        .hover_group()
        .cursor(Cursor::ResizeEw)
        .on_drag(|s: &mut State, d: &mut rune::Drag, tx: &mut Tx| s.drag_tabs_edge(d, tx))
        .child(
            el().w(1.0)
                .h_full()
                .fill(k.c.border_focus.alpha(0.0))
                .group_fill(k.c.border_focus),
        );
    let width = s.chrome.tabs_w.min(win_w * MAX_SHARE).round();
    Some(
        col()
            .key("side-tabs")
            .w(width)
            .h_full()
            .min_h(0.0)
            .pt(GAP / 2.0)
            // The stage brings the gap on the right.
            .child(list.child(new).build(k).w(width + GAP))
            .child(edge),
    )
}

fn row_h(s: &State) -> f32 {
    if s.chrome.slim { 24.0 } else { 28.0 }
}

/// A workspace's row, and under it those of its panes if they are shown.
fn workspace(s: &State, index: usize, w: &Workspace) -> El {
    let k = theme::kit();
    let id = w.id;
    let active = index == s.active_ws;
    let show = s.chrome.tabs_show;
    let mark = status(s, w, active);
    let number = number(index, &w.name, active);
    let mut line = SidebarRow::new(w.name.as_str())
        .avatar(number)
        // The pane that has the keys is the marked one when they have rows of their own.
        .selected(active && show != TabsShow::Panes)
        .select_only()
        .height(row_h(s))
        .on_select(move |s: &mut State, tx: &mut Tx| s.show_workspace(id, tx))
        .on_double_click(move |s: &mut State, tx: &mut Tx| {
            s.show_workspace(id, tx);
            s.open_rename(tx);
        });
    if show == TabsShow::Details {
        line = line
            .subtitle(about(s, w))
            .height(if s.chrome.slim { 38.0 } else { 44.0 })
            .status(RowStatus::Other(map(s, w, active)));
    } else if let Some(mark) = mark {
        line = line.status(RowStatus::Other(dot(mark)));
    }
    if s.workspaces.len() > 1 {
        line = line.on_close(move |s: &mut State, tx: &mut Tx| {
            s.close(Closing::Workspace(id), tx);
        });
    }
    let line = line
        .build(k)
        .key("row")
        .description(words(mark))
        .drag_threshold(4.0)
        .on_drag(move |s: &mut State, d: &mut rune::Drag, tx: &mut Tx| {
            s.drag_side_tab(id, d, tx);
        });
    let mut group = col()
        .key(format!("ws-{}", id.0))
        .w_full()
        .on_layout_tx(move |s: &mut State, rect: [f32; 4], tx: &mut Tx| {
            // Where a pane dragged here would go.
            s.tab_rects.insert(id, rect);
            tx.live_only();
        })
        .child(line);
    if show == TabsShow::Panes {
        let panes = w.tree.pane_ids();
        let panes = panes.iter().filter_map(|id| w.panes.get(id));
        group = group.children(panes.map(|p| pane(s, p, w, active)));
    }
    if s.pane_drag
        .is_some_and(|d| d.target == Some(Target::Workspace(index)))
    {
        group = group.border(1.0, k.c.border_focus);
    }
    group
}

fn pane(s: &State, pane: &Pane, w: &Workspace, active: bool) -> El {
    let k = theme::kit();
    let id = pane.id;
    let kind = pane.block.as_ref().map(|held| held.block.kind());
    let mark = pane_status(s, pane, active);
    let mut line = SidebarRow::new(title(pane))
        .icon(icons::pane(kind))
        .depth(1)
        .height(if s.chrome.slim { 22.0 } else { 24.0 })
        .title_style(k.ty.small)
        .selected(active && w.active == Some(id) && !s.float_focused())
        .select_only()
        .on_select(move |s: &mut State, tx: &mut Tx| s.go_to_pane(id, tx))
        .on_close(move |s: &mut State, tx: &mut Tx| s.close(Closing::Pane(id), tx));
    if pane.block.is_none() {
        line = line.detail(fit(&folder(pane), FOLDER_MAX));
    }
    if let Some(mark) = mark {
        line = line.status(RowStatus::Other(dot(mark)));
    }
    line.build(k)
        .key(format!("pane-{id}"))
        .description(words(mark))
}

/// The name of the folder a terminal is in.
pub fn folder(pane: &Pane) -> String {
    let path = short_cwd(pane.view.cwd.as_deref().unwrap_or(&pane.cwd));
    let name = path.rsplit('/').find(|part| !part.is_empty());
    name.unwrap_or(&path).to_string()
}

/// The first line of the command that runs in a terminal.
fn command(pane: &Pane) -> Option<&str> {
    let command = pane.view.command.as_deref()?.trim().lines().next()?;
    (pane.block.is_none() && !pane.is_exited()).then_some(command)
}

/// What a pane's row calls it: its name, or else its command, or else its shell.
pub fn title(pane: &Pane) -> &str {
    let command = command(pane).filter(|_| pane.name.is_none());
    command.unwrap_or(pane.label())
}

/// What goes on in the pane that has the keys: its command or folder, and the branch.
fn about(s: &State, w: &Workspace) -> String {
    let Some(pane) = w.active.and_then(|id| w.panes.get(&id)) else {
        return String::new();
    };
    let what = match (&pane.block, command(pane)) {
        (Some(held), _) => held.block.kind().to_string(),
        (None, Some(command)) => command.to_string(),
        (None, None) => folder(pane),
    };
    match s.branch_of(pane) {
        Some(b) => format!("{what} · {}{}", b.name, if b.changed { "*" } else { "" }),
        None => what,
    }
}

/// The workspace's layout in small. A pane that wants something is colored.
fn map(s: &State, w: &Workspace, active: bool) -> El {
    let k = theme::kit();
    // One more than the drawing, for the gap after the last pane.
    let place = |at: f32, size: f32| (at * (size + 1.0)).round();
    let mut map = el().size(MAP[0], MAP[1]);
    for (id, [x, y, pw, ph]) in w.tree.tiles().panes {
        let Some(pane) = w.panes.get(&id) else {
            continue;
        };
        let (left, top) = (place(x, MAP[0]), place(y, MAP[1]));
        let width = place(x + pw, MAP[0]) - left - 1.0;
        let height = place(y + ph, MAP[1]) - top - 1.0;
        let color = match (pane_status(s, pane, active), s.doing(pane)) {
            (Some(TabItemStatus::Attention), _) => k.c.warning.fg,
            (Some(TabItemStatus::Unread), _) | (_, Some(Doing::Done)) => k.c.success.fg,
            _ if w.active == Some(id) && active => k.c.text_accent,
            _ if w.active == Some(id) => k.c.text_faint,
            _ => k.c.border_strong,
        };
        map = map.child(
            el().absolute(left, top)
                .size(width.max(1.0), height.max(1.0))
                .fill(color),
        );
    }
    map
}

/// The side of a mark that says how something is.
pub const MARK: f32 = 6.0;

pub fn dot(status: TabItemStatus) -> El {
    let k = theme::kit();
    let square = |color: Color| el().size(MARK, MARK).fill(color);
    match status {
        // Not a turning mark, which would draw frames for as long as an agent works.
        TabItemStatus::Busy => el().size(MARK, MARK).border(1.0, k.c.text_muted),
        TabItemStatus::Attention => square(k.c.warning.fg),
        _ => square(k.c.text_accent),
    }
}

/// What a mark says, for screen readers.
pub fn words(status: Option<TabItemStatus>) -> &'static str {
    match status {
        None => "",
        Some(TabItemStatus::Busy) => "Working",
        Some(TabItemStatus::Attention) => "Needs attention",
        Some(_) => "Something new",
    }
}
