//! The quake console: one shell of its own that drops from under the titlebar.

use rune::{Cx, El, Spring, Transition, Tx, col, el, row, text};

use crate::app::State;
use crate::hints::key;
use crate::terminal::Pane;
use crate::theme::{self, space};
use crate::ui::keys::hint;
use crate::ui::terminal_view;

/// Height of the console in a window `win_h` tall.
pub fn panel_height(win_h: f32) -> f32 {
    (win_h * 0.46).clamp(200.0, 560.0)
}

/// The console over a scrim. The layer they are in stays while the console is closed, so the scrim
/// fades and the panel slides, opaque, each on its own.
pub fn overlay(s: &State, win_h: f32) -> El {
    let layer = el()
        .key("quake-overlay")
        .pin(Some(0.0), Some(theme::TITLEBAR_H), Some(0.0), Some(0.0))
        .clip_rounded(0.0);
    let Some(pane) = s
        .quake
        .as_ref()
        .filter(|_| s.quake_open && s.quake_window.is_none())
    else {
        return layer;
    };
    let k = theme::kit();
    let h = panel_height(win_h);
    let panel = col()
        .key("quake-panel")
        .role("dialog")
        .label("Quake console")
        .w_full()
        .h(h)
        .min_w(0.0)
        .min_h(0.0)
        .fill(theme::term().bg)
        .border_sides([1.0, 0.0, 1.0, 0.0], k.c.border_focus)
        .transition(Transition::offset(0.0, -h))
        .transition_motion(Spring::new(0.24, 0.0), Spring::new(0.18, 0.0))
        .on_press(|_: &mut State| {})
        .child(header(s, pane))
        .child(terminal_view::build(s, pane, true));
    layer
        .child(
            el().key("quake-scrim")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .fill(k.c.scrim)
                .on_press(|s: &mut State, tx: &mut Tx| s.close_quake(tx)),
        )
        .child(panel)
}

fn header(s: &State, pane: &Pane) -> El {
    let k = theme::kit();
    row()
        .key("quake-header")
        .w_full()
        .h(s.chrome.header_h)
        .px(s.chrome.pad_x)
        .gap(space::M)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .child(text("quake").font(k.ty.small_medium).color(k.c.text_accent))
        .child(
            text(pane.label().to_string())
                .font(k.ty.small_medium)
                .color(k.c.text_base),
        )
        .child(
            text(pane.title())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .grow(1.0)
                .shrink()
                .truncate(),
        )
        .child(hint(&key("Esc", "close")))
}

/// The console's own window. Dialogs it asks for open here while it is in front.
pub fn window(s: &State, cx: &mut Cx<State>) -> El {
    let k = theme::kit();
    let (w, h) = cx.window_size();
    let mut root = col()
        .key("quake-root")
        .w_full()
        .h_full()
        .fill(theme::term().bg)
        .border(1.0, k.c.border_focus);
    if let Some(pane) = &s.quake {
        root = root
            .child(header(s, pane))
            .child(terminal_view::build(s, pane, s.quake_open));
    }
    if s.quake_open {
        root = root.children(super::dialogs(s, w, h));
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_height_follows_the_window_within_limits() {
        assert!((panel_height(900.0) - 414.0).abs() < 1e-3);
        assert_eq!(panel_height(300.0), 200.0);
        assert_eq!(panel_height(4000.0), 560.0);
    }
}
