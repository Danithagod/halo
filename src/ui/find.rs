//! The find bar, over the top right corner of the pane it searches. Typing rescans the searched pane; Enter
//! and Shift+Enter step through the matches (`app::on_key_capture`).

use rune::{El, Tx, el};
use rune_kit::FindBar;

use crate::app::{FIND_INPUT_KEY, State};
use crate::theme;

const WIDTH: f32 = 380.0;
const NARROW: f32 = 240.0;
/// From the pane's right edge and the bottom of its header.
const MARGIN: f32 = 8.0;

/// The find bar, or `None` when it is closed.
pub fn overlay(s: &State, win_w: f32) -> Option<El> {
    let k = theme::kit();
    let [x, y, w, _] = s.find_pane()?.rect;
    // A pane that wasn't laid out yet, or that is too narrow, doesn't hold the bar.
    let width = WIDTH.min((w - 2.0 * MARGIN).max(NARROW));
    let left = (x + w - width - MARGIN).clamp(MARGIN, (win_w - width - MARGIN).max(MARGIN));
    let mut bar = FindBar::new(&s.find_query)
        .key("find-card")
        .input_key(FIND_INPUT_KEY)
        .label("Find in terminal")
        .input_label("Find in terminal")
        .placeholder("Find")
        .width(Some(width))
        .on_edit(|s: &mut State| &mut s.find_query)
        .on_change(|s: &mut State, tx: &mut Tx| {
            s.recompute_find();
            tx.instant();
        })
        .on_step(|s: &mut State, forward, tx: &mut Tx| s.find_jump(forward, tx))
        .on_close(|s: &mut State, tx: &mut Tx| {
            s.close_find();
            s.commit_layout(tx);
        });
    if !s.find_query.text.is_empty() {
        let (active, count) = s.find_count();
        bar = bar.matches(active, count);
    }
    Some(
        el().key("find-overlay")
            .absolute(left, y.max(theme::TITLEBAR_H + s.chrome.header_h) + MARGIN)
            .w(width)
            .child(bar.build(k)),
    )
}
