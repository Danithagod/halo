//! Keys and what they do. The footer shows the first few, the keys window all of them.

use std::borrow::Cow;

/// Keys, and in a few words what they do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hint {
    /// Each gets a box of its own, with a space between them: `Ctrl+B x`.
    pub keys: Cow<'static, str>,
    pub does: Cow<'static, str>,
}

/// A [`Hint`] whose words are always the same.
pub const fn key(keys: &'static str, does: &'static str) -> Hint {
    Hint {
        keys: Cow::Borrowed(keys),
        does: Cow::Borrowed(does),
    }
}

impl Hint {
    pub fn boxes(&self) -> impl Iterator<Item = &str> {
        self.keys.split(' ').filter(|k| !k.is_empty())
    }

    /// What it does as a line of its own, which starts with a capital letter.
    pub fn sentence(&self) -> String {
        sentence(&self.does)
    }
}

/// `words` with a capital letter at the start, unless they start with the name of a file, an
/// address or the like.
pub fn sentence(words: &str) -> String {
    let first = words.split(' ').next().unwrap_or_default();
    if first.contains(['.', '/', '\\', ':', '_', '-']) {
        return words.into();
    }
    let mut chars = words.chars();
    let first = chars.next().map(char::to_uppercase);
    first.into_iter().flatten().chain(chars).collect()
}

/// The keys of a pane, the ones needed most first, and what else there is to know now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hints {
    pub note: &'static str,
    pub keys: Vec<Hint>,
}

impl<const N: usize> From<[Hint; N]> for Hints {
    fn from(keys: [Hint; N]) -> Self {
        Self {
            note: "",
            keys: keys.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_go_into_boxes() {
        let hint = key("Ctrl+B x", "close pane");
        assert_eq!(hint.boxes().collect::<Vec<_>>(), ["Ctrl+B", "x"]);
        assert_eq!(hint.sentence(), "Close pane");
        assert_eq!(key("", "").boxes().count(), 0);
    }

    #[test]
    fn sentences_start_with_a_capital_letter() {
        assert_eq!(sentence("copied 3 characters"), "Copied 3 characters");
        assert_eq!(sentence("éclair"), "Éclair");
        assert_eq!(sentence(""), "");
        for name in ["halo.toml has a mistake", "https://a.b", "c:\\a is gone"] {
            assert_eq!(sentence(name), name);
        }
    }
}
