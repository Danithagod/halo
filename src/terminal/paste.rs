//! Paste safety: which pastes to ask about, and what is taken out of all of them.

use crate::plain::is_hidden;

/// Longest paste that goes in without asking.
pub const LARGE: usize = 5_000;

/// Why a paste needs a yes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    /// The program would run the lines one by one as they arrive.
    Lines(usize),
    /// This many characters.
    Large(usize),
    /// It holds characters that can't be seen, or that show the text in another order.
    Hidden,
}

/// Whether to ask before pasting `text` into a program. `bracketed` says the program can tell a
/// paste from typing, so its line breaks don't run anything.
pub fn risk(text: &str, bracketed: bool) -> Option<Risk> {
    if !bracketed && text.contains(['\n', '\r']) {
        return Some(Risk::Lines(lines(text).count()));
    }
    let chars = text.chars().count();
    if chars > LARGE {
        return Some(Risk::Large(chars));
    }
    // A mark at the very start is what some programs begin a text with.
    let mut rest = text.trim_start_matches('\u{FEFF}').chars();
    rest.any(|c| is_hidden(c) && !c.is_control())
        .then_some(Risk::Hidden)
}

/// The lines a program would run. A lone carriage return is Enter too.
pub fn lines(text: &str) -> impl Iterator<Item = &str> {
    let ended = text.strip_suffix('\n').unwrap_or(text);
    let ended = ended.strip_suffix('\r').unwrap_or(ended);
    (ended.split('\n')).flat_map(|l| l.strip_suffix('\r').unwrap_or(l).split('\r'))
}

/// A control character with no business in a paste. Without them a paste can't move the cursor,
/// send an escape sequence or end bracketed paste early.
pub fn is_unsafe(c: char) -> bool {
    c.is_control() && !matches!(c, '\t' | '\n' | '\r')
}

/// `text` on one line: line breaks and the blanks around them become one space.
pub fn one_line(text: &str) -> String {
    // A lone carriage return is Enter too.
    text.split(['\r', '\n'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_breaks_ask_only_when_the_program_would_run_them() {
        assert_eq!(risk("git status", false), None);
        assert_eq!(risk("cd /\nls", false), Some(Risk::Lines(2)));
        // A single command with its line break runs at once too.
        assert_eq!(risk("shutdown\r\n", false), Some(Risk::Lines(1)));
        assert_eq!(risk("cd /\nls", true), None);
    }

    #[test]
    fn what_cannot_be_seen_asks() {
        assert_eq!(risk("rm \u{202e}txt.x\u{202c}", true), Some(Risk::Hidden));
        assert_eq!(risk("a\u{200b}b", false), Some(Risk::Hidden));
        for fine in ["\u{feff}ls", "👩\u{200d}💻", "می\u{200c}خواهم", "a\tb\x1b"] {
            assert_eq!(risk(fine, true), None, "{fine:?}");
        }
    }

    #[test]
    fn large_pastes_always_ask() {
        let text = "x".repeat(LARGE + 1);
        assert_eq!(risk(&text, true), Some(Risk::Large(LARGE + 1)));
        assert_eq!(risk(&text[1..], true), None);
    }

    #[test]
    fn one_line_joins_with_single_spaces() {
        assert_eq!(
            one_line("cargo build \\\r\n  --release\n\n"),
            "cargo build \\ --release"
        );
    }

    #[test]
    fn a_lone_carriage_return_is_enter() {
        assert_eq!(risk("a\rb\rc", false), Some(Risk::Lines(3)));
        assert_eq!(risk("a\r\nb\r\n", false), Some(Risk::Lines(2)));
        assert_eq!(risk("a\r", false), Some(Risk::Lines(1)));
        let all: Vec<&str> = lines("a\rb\r\n\r\nc\nd\r").collect();
        assert_eq!(all, ["a", "b", "", "c", "d"]);
        assert_eq!(one_line("a\rrm x\r"), "a rm x");
    }
}
