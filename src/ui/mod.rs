//! The window: titlebar, stage and status bar, with overlays above them.

pub mod browse;
pub mod command_bar;
pub mod confirm;
pub mod diagram;
pub mod files;
pub mod find;
pub mod footer;
pub mod help;
pub mod icons;
pub mod keys;
pub mod menu;
pub mod overview;
pub mod page;
pub mod palette;
pub mod picker;
pub mod presets;
pub mod quake;
pub mod rows;
#[cfg(test)]
mod rules;
pub mod settings;
#[cfg(windows)]
pub mod setup;
pub mod side_tabs;
pub mod stage;
pub mod terminal_view;
pub mod write;

use rune::{Anim, Cx, El, col, row};

use crate::app::State;
use crate::theme;

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = theme::kit();
    let (win_w, win_h) = cx.window_size();
    cx.caption_color(k.c.icon_base);

    let mut body = col()
        .key("halo-body")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(command_bar::bar(s, cx))
        .child(
            row()
                .key("halo-middle")
                .w_full()
                .grow(1.0)
                .flex_basis(0.0)
                .min_h(0.0)
                .children(side_tabs::column(s, win_w))
                .child(stage::stage(s)),
        );
    if s.chrome.status_rail {
        body = body.child(footer::bar(s, win_w));
    }

    let mut layer = vec![quake::overlay(s, win_h)];
    if !s.quake_in_front() {
        layer.extend(dialogs(s, win_w, win_h));
    }
    layer.extend(footer::overlay(s, win_w));
    layer.extend(footer::commands(s));

    col()
        .key("halo-root")
        .w_full()
        .h_full()
        .fill(k.c.bg_deep)
        // What the mouse points at is lit at once, and not a moment longer.
        .hover_motion_within(Anim::INSTANT, Anim::INSTANT)
        .child(body)
        .children(layer)
}

/// Everything that opens over a window, for the one in front.
fn dialogs(s: &State, w: f32, h: f32) -> Vec<El> {
    let mut layer = Vec::new();
    layer.extend(overview::overlay(s, w));
    layer.extend(find::overlay(s, w));
    layer.extend(palette::overlay(s, w, h));
    layer.extend(picker::overlay(s, w, h));
    layer.extend(settings::keys(s, w, h));
    palette::rename_dialog(s, &mut layer);
    presets::dialog(s, &mut layer);
    settings::dialog(s, [w, h], &mut layer);
    help::dialog(s, [w, h], &mut layer);
    menu::overlay(s, &mut layer);
    browse::menu(s, &mut layer);
    confirm::dialog(s, &mut layer);
    layer
}
