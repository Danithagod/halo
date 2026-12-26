//! Text from elsewhere, shown so that what it holds is what is seen. A file named
//! `photo<U+202E>gnp.exe` would otherwise read `photoexe.png`.

use std::borrow::Cow;

/// Whether a character isn't seen itself but changes what is: control characters, those that turn
/// the direction of the text around, and those that take no room. The joiners that some scripts
/// and emoji need are let through.
pub fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{AD}'
                | '\u{61C}'
                | '\u{115F}'
                | '\u{1160}'
                | '\u{180E}'
                | '\u{200B}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{3164}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{FFF9}'..='\u{FFFB}'
                | '\u{E0000}'..='\u{E0FFF}'
        )
}

/// `text` with a dot for each hidden character.
pub fn shown(text: &str) -> Cow<'_, str> {
    if text.chars().any(is_hidden) {
        Cow::Owned(
            text.chars()
                .map(|c| if is_hidden(c) { '·' } else { c })
                .collect(),
        )
    } else {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_characters_are_shown_as_dots() {
        assert_eq!(shown("photo\u{202e}gnp.exe"), "photo·gnp.exe");
        assert_eq!(shown("a\u{200b}b\u{7}\u{e0041}"), "a·b··");
        // Joined emoji, accents and other scripts stay as they are.
        for text in ["👩\u{200d}💻.md", "naïve", "می\u{200c}خواهم", "日本語"] {
            assert!(matches!(shown(text), Cow::Borrowed(_)), "{text}");
        }
    }
}
