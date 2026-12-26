//! Keys in small boxes: the one way Halo writes them.

use rune::{El, row, text};
use rune_kit::Keybind;

use crate::block::text_width;
use crate::hints::Hint;
use crate::theme::{self, KEY_H, KEY_PAD, space};

/// The key boxes alone.
pub fn boxes(keys: &str) -> El {
    let boxes: Vec<&str> = keys.split(' ').filter(|k| !k.is_empty()).collect();
    Keybind::new(&boxes).keep_case().build(theme::kit())
}

/// Key boxes and what they do.
pub fn hint(hint: &Hint) -> El {
    let k = theme::kit();
    row()
        .gap(space::M)
        .items_center()
        .child(boxes(&hint.keys))
        .child(
            text(hint.does.to_string())
                .font(k.ty.small)
                .color(k.c.text_faint),
        )
}

/// A few of them next to each other, for the foot of a card.
pub fn foot(hints: impl IntoIterator<Item = Hint>) -> El {
    row()
        .gap(space::XL)
        .children(hints.into_iter().map(|h| hint(&h)))
}

/// The width of `words` in small text. All of the interface is in one monospaced font.
pub fn words_w(words: &str) -> f32 {
    text_width(words) as f32 * theme::kit().ty.small.size * theme::ADVANCE
}

/// The width of the key boxes.
pub fn boxes_w(hint: &Hint) -> f32 {
    let boxes = hint
        .boxes()
        .map(|b| (words_w(b) + 2.0 * KEY_PAD).max(KEY_H) + 2.0);
    (boxes.sum::<f32>() - 2.0).max(0.0)
}

pub fn hint_w(hint: &Hint) -> f32 {
    boxes_w(hint) + space::M + words_w(&hint.does)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hints::key;

    /// The widths are reckoned, not measured: they have to be the ones the text really has.
    #[test]
    fn widths_are_as_drawn() {
        let state = crate::app::State::demo_quad();
        let env = rune::Env::new(true, 1.0);
        let mut rt = rune::Runtime::new(state, crate::ui::view, (900.0, 600.0), env);
        for font in theme::FONTS {
            rt.add_font(*font);
        }
        rt.frame(1.0 / 60.0);
        let k = theme::kit().clone();
        let named = rune::TextStyle {
            family: rune::Family::Named(theme::FONT_NAME),
            ..k.ty.small
        };
        for h in [
            key("Ctrl+B", "commands"),
            key("Ctrl+B x", "close"),
            key("↑↓←→", "select"),
        ] {
            let wide = |t: &str| rune::text::measure(t, &[], named, None).0;
            let boxes = h.boxes().map(|b| (wide(b) + 2.0 * KEY_PAD).max(KEY_H));
            let gaps = 2.0 * (h.boxes().count() - 1) as f32;
            let drawn = boxes.sum::<f32>() + gaps + space::M + wide(&h.does);
            assert!((hint_w(&h) - drawn).abs() < 1.5, "{h:?}: {drawn}");
        }
    }
}
