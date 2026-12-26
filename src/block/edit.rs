//! Text typed into a block: a commit message, a card.

use rune::Key;

use super::{Canvas, Fill, Paint, Press, Tone, keep_in_view, span};

/// What a tab is drawn as.
const TAB: &str = "    ";

/// Cells a character takes here.
fn width(c: char) -> usize {
    if c == '\t' {
        TAB.len()
    } else {
        super::width(c)
    }
}

/// The lines `text` takes when long ones are broken between words, as byte ranges.
pub fn wrap(text: &str, cols: usize) -> Vec<(usize, usize)> {
    let cols = cols.max(4);
    let mut out = Vec::new();
    let mut start = 0;
    for line in text.split('\n') {
        let end = start + line.len();
        let (mut from, mut used, mut gap) = (start, 0, None);
        for (i, c) in line.char_indices() {
            let i = start + i;
            // A space may stand past the edge, where it isn't missed.
            if c != ' ' && used + width(c) > cols {
                let to = gap.filter(|g| *g > from).unwrap_or(i);
                out.push((from, to));
                used = text[to..i].chars().map(width).sum();
                (from, gap) = (to, None);
            }
            used += width(c);
            if c == ' ' {
                gap = Some(i + 1);
            }
        }
        out.push((from, end));
        start = end + 1;
    }
    out
}

/// How much earlier text is kept.
const UNDO_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub struct Edit {
    text: String,
    /// Where typing goes, in bytes.
    at: usize,
    top: usize,
    /// The column Up and Down try to keep.
    column: Option<usize>,
    /// The width of the last drawing: Up and Down move by the lines on show.
    cols: usize,
    /// Earlier texts, and where typing went.
    undo: Vec<(String, usize)>,
    /// The last change was a typed letter, which the next one joins.
    typing: bool,
}

impl Edit {
    pub fn new(text: &str) -> Self {
        Self {
            text: text.into(),
            at: text.len(),
            ..Self::default()
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Keep the text as it is, to come back to.
    fn remember(&mut self, typing: bool) {
        if !(typing && self.typing) {
            self.undo.push((self.text.clone(), self.at));
            while self.undo.len() > 1
                && self.undo.iter().map(|u| u.0.len()).sum::<usize>() > UNDO_BYTES
            {
                self.undo.remove(0);
            }
        }
        self.typing = typing;
    }

    /// The place in a line that is `column` cells in, or its end.
    fn nearest(&self, (start, end): (usize, usize), column: usize) -> usize {
        let mut used = 0;
        let fits = |(_, c): &(usize, char)| {
            used += width(*c);
            used <= column
        };
        let last = self.text[start..end].char_indices().take_while(fits).last();
        start + last.map_or(0, |(i, c)| i + c.len_utf8())
    }

    /// Put text in, on one line unless `many`.
    pub fn insert(&mut self, text: &str, many: bool) {
        let text = text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\t', "    ");
        let keep = |c: char| if c == '\n' { many } else { !c.is_control() };
        let text: String = if many {
            text.chars().filter(|c| keep(*c)).collect()
        } else {
            text.replace('\n', " ")
                .chars()
                .filter(|c| keep(*c))
                .collect()
        };
        if text.is_empty() {
            return;
        }
        // A word is taken back at once, and so is a paste.
        self.remember(text.chars().count() == 1 && !text.starts_with([' ', '\n']));
        self.text.insert_str(self.at, &text);
        self.at += text.len();
        self.column = None;
    }

    fn before(&self, word: bool) -> usize {
        let start = &self.text[..self.at];
        if !word {
            return start.char_indices().next_back().map_or(0, |(i, _)| i);
        }
        let kept = start.trim_end_matches(|c: char| !c.is_alphanumeric());
        kept.trim_end_matches(char::is_alphanumeric).len()
    }

    fn after(&self, word: bool) -> usize {
        let rest = &self.text[self.at..];
        if !word {
            return self.at + rest.chars().next().map_or(0, char::len_utf8);
        }
        let left = rest.trim_start_matches(|c: char| !c.is_alphanumeric());
        self.text.len() - left.trim_start_matches(char::is_alphanumeric).len()
    }

    /// A key, except those that mean something to the block around. `many` allows line breaks.
    pub fn key(&mut self, press: &Press, many: bool) {
        let word = press.ctrl;
        let column = self.column.take();
        if press.ctrl
            && !press.alt
            && matches!(press.key, Key::Text(t) if t.eq_ignore_ascii_case("z"))
        {
            if let Some((text, at)) = self.undo.pop() {
                (self.text, self.at, self.typing) = (text, at, false);
            }
            return;
        }
        if !matches!(press.key, Key::Text(_) | Key::Enter) {
            if matches!(press.key, Key::Backspace | Key::Delete) {
                self.remember(false);
            }
            self.typing = false;
        }
        match press.key {
            Key::Left => self.at = self.before(word),
            Key::Right => self.at = self.after(word),
            Key::Up | Key::Down => {
                let lines = self.lines();
                let line = Self::line_of(&lines, self.at);
                let here: usize = self.text[lines[line].0..self.at].chars().map(width).sum();
                let column = column.unwrap_or(here);
                let to = if *press.key == Key::Up {
                    line.checked_sub(1)
                } else {
                    Some(line + 1)
                };
                if let Some(line) = to.and_then(|to| lines.get(to)).copied() {
                    self.at = self.nearest(line, column);
                }
                self.column = Some(column);
            }
            Key::Home if word => self.at = 0,
            Key::End if word => self.at = self.text.len(),
            Key::Home => self.at = self.text[..self.at].rfind('\n').map_or(0, |i| i + 1),
            Key::End => {
                self.at += self.text[self.at..]
                    .find('\n')
                    .unwrap_or(self.text.len() - self.at)
            }
            Key::Backspace => {
                let from = self.before(word);
                self.text.replace_range(from..self.at, "");
                self.at = from;
            }
            Key::Delete => self.text.replace_range(self.at..self.after(word), ""),
            Key::Enter if many => self.insert("\n", true),
            _ => {
                if let Some(text) = press.typed() {
                    self.insert(text, many);
                }
            }
        }
    }

    fn lines(&self) -> Vec<(usize, usize)> {
        wrap(&self.text, self.cols)
    }

    fn line_of(lines: &[(usize, usize)], at: usize) -> usize {
        lines
            .iter()
            .rposition(|(start, _)| *start <= at)
            .unwrap_or(0)
    }

    /// Draw it from `row` on, at most `rows` high. Returns how many rows it took.
    pub fn draw(&mut self, c: &mut Canvas, row: usize, rows: usize, fill: Fill) -> usize {
        // One cell is for the cursor after a full line.
        self.cols = c.cols.saturating_sub(1);
        let lines = self.lines();
        let line = Self::line_of(&lines, self.at);
        let rows = rows.min(lines.len());
        self.top = keep_in_view(self.top, line, rows).min(lines.len() - rows);
        for (i, (start, end)) in lines.iter().copied().enumerate().skip(self.top).take(rows) {
            let row = row + i - self.top;
            let part = |from: usize, to: usize| self.text[from..to].replace('\t', TAB);
            if i != line {
                c.line(row, fill, &[span(part(start, end), Tone::Text)]);
                continue;
            }
            let at = self.at.min(end);
            let next = self.text[at..end].chars().next();
            let after = at + next.map_or(0, char::len_utf8);
            let under = next.map_or(" ".to_string(), |_| part(at, after));
            let cursor = Paint {
                reverse: true,
                ..Paint::from(Tone::Accent)
            };
            c.line(
                row,
                fill,
                &[
                    span(part(start, at), Tone::Text),
                    span(under, cursor),
                    span(part(after, end), Tone::Text),
                ],
            );
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(e: &mut Edit, key: Key, ctrl: bool) {
        e.key(
            &Press {
                key: &key,
                ctrl,
                alt: false,
                shift: false,
            },
            true,
        );
    }

    #[test]
    fn typing_moving_and_deleting() {
        let mut e = Edit {
            cols: 40,
            ..Edit::new("héllo wörld")
        };
        press(&mut e, Key::Left, true);
        press(&mut e, Key::Text("big ".into()), false);
        assert_eq!(e.text(), "héllo big wörld");
        press(&mut e, Key::Backspace, true);
        assert_eq!(e.text(), "héllo wörld");
        press(&mut e, Key::Home, false);
        press(&mut e, Key::Delete, false);
        press(&mut e, Key::Delete, false);
        assert_eq!(e.text(), "llo wörld");
        press(&mut e, Key::End, false);
        press(&mut e, Key::Enter, false);
        press(&mut e, Key::Text("x".into()), false);
        press(&mut e, Key::Up, false);
        press(&mut e, Key::Text("!".into()), false);
        assert_eq!(e.text(), "l!lo wörld\nx");
        press(&mut e, Key::Down, false);
        press(&mut e, Key::Text("?".into()), false);
        assert_eq!(e.text(), "l!lo wörld\nx?");
    }

    #[test]
    fn a_paste_keeps_its_lines_only_where_they_fit() {
        let mut e = Edit::default();
        e.insert("a\r\nb\x1b[2J\tc", true);
        assert_eq!(e.text(), "a\nb[2J    c");
        let mut e = Edit::default();
        e.insert("a\r\nb", false);
        assert_eq!(e.text(), "a b");
    }

    #[test]
    fn long_lines_wrap_between_words_and_stay_in_view() {
        let mut e = Edit::new("one two three four five");
        let mut c = Canvas::new(3, 11);
        assert_eq!(e.draw(&mut c, 0, 2, Fill::None), 2);
        assert_eq!(
            [c.plain(0).trim_end(), c.plain(1).trim_end()],
            ["three four", "five"]
        );
        press(&mut e, Key::Up, false);
        press(&mut e, Key::Up, false);
        e.draw(&mut c, 0, 2, Fill::None);
        assert_eq!(c.plain(0).trim_end(), "one two");
    }

    #[test]
    fn changes_are_taken_back_by_the_word() {
        let mut e = Edit::default();
        for c in "one two".chars() {
            press(&mut e, Key::Text(c.to_string()), false);
        }
        e.insert("pasted text", true);
        press(&mut e, Key::Backspace, false);
        let mut seen = Vec::new();
        for _ in 0..5 {
            press(&mut e, Key::Text("z".into()), true);
            seen.push(e.text().to_string());
        }
        assert_eq!(seen, ["one twopasted text", "one two", "one ", "one", ""]);
    }
}
