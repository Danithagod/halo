//! Puts Markdown in order: tables line up, numbers count, there is one empty line between two
//! blocks. What it says stays the same: a piece that would read differently is left as it is.

use std::ops::Range;

use rune_markdown::{Alignment, Event, Parser, Tag, TagEnd};

use super::dress::{OPTIONS, bullet_len, front_matter, line_end, line_start, pieces, quote_len};
use super::text_width;

/// Tables wider than this don't line up: every line of one would break.
const TABLE_MAX: usize = 120;

pub fn tidy(text: &str) -> String {
    let front = front_matter(text);
    let mut out = text[..front].to_string();
    if front > 0 && !text[front..].trim().is_empty() {
        out.push('\n');
    }
    // The items of a list with space between them belong together.
    let mut groups: Vec<Range<usize>> = Vec::new();
    for piece in pieces(&text[front..]) {
        let piece = front + piece.start..front + piece.end;
        let item = |r: &Range<usize>| bullet_len(&text[r.clone()]).is_some();
        match groups.last_mut() {
            Some(last) if item(last) && item(&piece) => last.end = piece.end,
            _ => groups.push(piece),
        }
    }
    let count = groups.len();
    for (i, group) in groups.into_iter().enumerate() {
        let piece = text[group].trim_end_matches('\n');
        // Space at the start stays: it could be code.
        let piece = if i == 0 {
            piece.trim_start_matches('\n')
        } else {
            piece
        };
        if piece.trim().is_empty() {
            continue;
        }
        let new = in_order(piece, i == 0 && front == 0);
        let same = new == piece || meaning(&new) == meaning(piece);
        out.push_str(if same { &new } else { piece });
        out.push_str(if i + 1 < count { "\n\n" } else { "\n" });
    }
    // The pieces were read one by one: together they have to say the same as well.
    let whole = |t: &str| meaning(&format!("{}\n", t[front..].trim_end_matches('\n')));
    if whole(&out) != whole(text) {
        return text.to_string();
    }
    out
}

/// What a text says, without how it is written.
fn meaning(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut words = false;
    for event in Parser::new_ext(text, OPTIONS) {
        if let Event::Text(t) = &event {
            if words && let Some(last) = out.last_mut() {
                last.push_str(t);
            } else {
                out.push(t.to_string());
            }
            words = true;
        } else {
            words = false;
            out.push(match event {
                Event::Html(t) => t.trim().to_string(),
                other => format!("{other:?}"),
            });
        }
    }
    out
}

struct Edits<'a> {
    text: &'a str,
    all: Vec<(Range<usize>, String)>,
    /// Lines that must stay as they are.
    fixed: Vec<Range<usize>>,
}

impl Edits<'_> {
    fn set(&mut self, range: Range<usize>, to: impl Into<String>) {
        let to = to.into();
        if self.text[range.clone()] != to {
            self.all.push((range, to));
        }
    }

    fn apply(mut self) -> String {
        // The widest at a place counts.
        self.all
            .sort_by_key(|(r, _)| (r.start, std::cmp::Reverse(r.end)));
        let mut out = String::with_capacity(self.text.len() + 64);
        let mut at = 0;
        for (range, to) in self.all {
            if range.start < at {
                continue;
            }
            out.push_str(&self.text[at..range.start]);
            out.push_str(&to);
            at = range.end;
        }
        out.push_str(&self.text[at..]);
        out
    }
}

/// The numbers of the lists open now: what the next item gets.
type Counts = Vec<Option<u64>>;

/// `first` when nothing stands before it, where three dashes would mean something else.
fn in_order(text: &str, first: bool) -> String {
    let events: Vec<(Event, Range<usize>)> =
        Parser::new_ext(text, OPTIONS).into_offset_iter().collect();
    let mut e = Edits {
        text,
        all: Vec::new(),
        fixed: Vec::new(),
    };
    let mut counts: Counts = Vec::new();
    // Whether the signs of a list tell it apart from the one next to it.
    let mut apart: Vec<bool> = Vec::new();
    let mut depth = 0;
    let mut last_end: Option<usize> = None;
    let mut breaks = Vec::new();
    for (i, (event, range)) in events.iter().enumerate() {
        let top = depth == 0;
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        // One empty line between two blocks.
        if top && !matches!(event, Event::End(_)) {
            if let Some(end) = last_end {
                let start = line_start(text, range.start).max(end);
                if text[end..start].trim().is_empty() && start > end {
                    e.set(end..start, "\n\n");
                }
            }
            last_end = Some(range.start + text[range.clone()].trim_end().len());
        }
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                heading(&mut e, &events[i..], range, *level as usize);
            }
            Event::Start(Tag::List(first)) => {
                counts.push(*first);
                let before = i > 0 && matches!(events[i - 1].0, Event::End(TagEnd::List(_)));
                apart.push(before || list_after(&events[i..]));
            }
            Event::End(TagEnd::List(_)) => {
                counts.pop();
                apart.pop();
            }
            Event::Start(Tag::Item) => {
                let apart = apart.last() == Some(&true);
                if let (Some(count), false) = (counts.last_mut(), apart) {
                    bullet(&mut e, range, count);
                }
            }
            Event::TaskListMarker(true) => e.set(range.start..range.start + 3, "[x]"),
            Event::Start(Tag::CodeBlock(_)) => {
                e.fixed.push(line_start(text, range.start)..range.end);
            }
            Event::Start(Tag::HtmlBlock) => e.fixed.push(range.clone()),
            Event::Start(Tag::Table(alignments)) => table(&mut e, range, alignments),
            Event::Rule if top && (range.start > 0 || !first) => {
                let end = range.start + text[range.clone()].trim_end().len();
                e.set(range.start..end, "---");
            }
            Event::HardBreak => breaks.push(range.start),
            _ => {}
        }
    }
    // Space at the ends of lines, and more than one empty line.
    let mut at = 0;
    let mut empty = 0;
    for line in text.split_inclusive('\n') {
        let end = at + line.trim_end_matches('\n').len();
        let here = at;
        at += line.len();
        if e.fixed.iter().any(|r| r.start < at && here < r.end) {
            empty = 0;
            continue;
        }
        let kept = here + line.trim_end().len();
        if kept == here {
            empty += 1;
            if empty > 1 {
                e.set(here..at, "");
                continue;
            }
        } else {
            empty = 0;
        }
        if kept < end {
            // Two spaces are a line break.
            let hard = breaks.iter().any(|b| (kept..=end).contains(b)) && end - kept >= 2;
            e.set(kept..end, if hard { "  " } else { "" });
        }
    }
    e.apply()
}

/// Whether another list comes right after the one that starts these events.
fn list_after(events: &[(Event, Range<usize>)]) -> bool {
    let mut depth = 0;
    for (i, (event, _)) in events.iter().enumerate() {
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return matches!(events.get(i + 1), Some((Event::Start(Tag::List(_)), _)));
        }
    }
    false
}

fn heading(e: &mut Edits, events: &[(Event, Range<usize>)], range: &Range<usize>, level: usize) {
    let end = events
        .iter()
        .position(|(event, _)| matches!(event, Event::End(TagEnd::Heading(_))))
        .unwrap_or(0);
    let Some((_, first)) = events.get(1).filter(|_| end > 1) else {
        return;
    };
    let inner = first.start..events[1..end].iter().map(|(_, r)| r.end).max().unwrap_or(0);
    let all = range.start..range.start + e.text[range.clone()].trim_end().len();
    let words = e.text[inner].trim();
    if !words.contains('\n') {
        e.set(all, format!("{} {words}", "#".repeat(level)));
    }
}

fn bullet(e: &mut Edits, range: &Range<usize>, count: &mut Option<u64>) {
    let text = e.text;
    let Some(n) = bullet_len(&text[range.start..line_end(text, range.start)]) else {
        return;
    };
    let sign = range.start..range.start + n;
    let Some(number) = count else {
        return e.set(sign, "-");
    };
    let new = format!("{number}{}", &text[sign.end - 1..sign.end]);
    *number += 1;
    let (old, wide) = (sign.len(), new.len());
    e.set(sign, new);
    if old == wide {
        return;
    }
    // What belongs to the item stays below its text.
    let mut at = line_end(text, range.start) + 1;
    while at < range.end {
        let end = line_end(text, at);
        let spaces = text[at..end].len() - text[at..end].trim_start_matches(' ').len();
        if spaces < end - at {
            if wide > old {
                e.set(at..at, " ".repeat(wide - old));
            } else {
                e.set(at..at + spaces.min(old - wide), "");
            }
        }
        at = end + 1;
    }
}

/// The cells of a row. `\|` is no border.
pub fn cells(row: &str) -> Vec<&str> {
    let row = row.trim();
    let row = row.strip_prefix('|').unwrap_or(row);
    let mut out = Vec::new();
    let (mut start, mut escaped) = (0, false);
    for (i, b) in row.bytes().enumerate() {
        if b == b'|' && !escaped {
            out.push(row[start..i].trim());
            start = i + 1;
        }
        escaped = b == b'\\' && !escaped;
    }
    if !row[start..].trim().is_empty() || out.is_empty() {
        out.push(row[start..].trim());
    }
    out
}

fn table(e: &mut Edits, range: &Range<usize>, alignments: &[Alignment]) {
    let text = e.text;
    let start = line_start(text, range.start);
    let all = start..range.start + text[range.clone()].trim_end().len();
    let rows: Vec<&str> = text[all.clone()].split('\n').collect();
    e.fixed.push(all.clone());
    if let Some(new) = lined_up(&rows, alignments) {
        e.set(all, new);
    }
}

/// A table with its columns lined up. What stands before its rows stays, such as the sign of a
/// quote.
/// Bytes of what stands before the table in a row of it: quotes and the space of a list.
pub fn before_cells(row: &str) -> usize {
    let n = quote_len(row);
    let spaces = row[n..].len() - row[n..].trim_start_matches(' ').len();
    // The first row of one in a list has its bullet before it.
    let bullet = bullet_len(&row[n + spaces..]).map_or(0, |b| b + 1);
    (n + spaces + bullet).min(row.len())
}

pub fn lined_up(rows: &[&str], alignments: &[Alignment]) -> Option<String> {
    let split: Vec<(&str, Vec<&str>)> = rows
        .iter()
        .map(|row| {
            let at = before_cells(row);
            (&row[..at], cells(&row[at..]))
        })
        .collect();
    let columns = split.iter().map(|(_, c)| c.len()).max()?;
    let mut wide = vec![3; columns];
    for (i, (_, cells)) in split.iter().enumerate() {
        for (n, cell) in cells.iter().enumerate().filter(|_| i != 1) {
            wide[n] = wide[n].max(text_width(cell));
        }
    }
    if wide.iter().map(|w| w + 3).sum::<usize>() > TABLE_MAX {
        wide.fill(0);
    }
    let align = |n: usize| alignments.get(n).copied().unwrap_or(Alignment::None);
    let mut out = String::new();
    for (i, (before, cells)) in split.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(before);
        out.push('|');
        for n in 0..cells.len().max(alignments.len()) {
            let w = wide.get(n).copied().unwrap_or(0);
            let cell = cells.get(n).copied().unwrap_or("");
            if i == 1 {
                let (left, right) = match align(n) {
                    Alignment::None => ("-", "-"),
                    Alignment::Left => (":", "-"),
                    Alignment::Center => (":", ":"),
                    Alignment::Right => ("-", ":"),
                };
                let line = "-".repeat(w.max(3) - 2);
                out.push_str(&format!(" {left}{line}{right} |"));
                continue;
            }
            let space = w.saturating_sub(text_width(cell));
            let left = match align(n) {
                Alignment::Right => space,
                Alignment::Center => space / 2,
                _ => 0,
            };
            let (a, b) = (" ".repeat(left), " ".repeat(space - left));
            out.push_str(&format!(" {a}{cell}{b} |"));
        }
    }
    Some(out)
}

/// Where a cursor at `at` in `old` belongs in `new`, which says the same.
pub fn moved(old: &str, new: &str, at: usize) -> usize {
    let real = |c: char| c.is_alphanumeric();
    let before = old[..at].chars().filter(|c| real(*c)).count();
    let next = old[at..].chars().next();
    let mut seen = 0;
    let mut to = new.len();
    for (i, c) in new.char_indices() {
        if seen == before {
            to = i;
            break;
        }
        seen += usize::from(real(c));
    }
    // On the same side of spaces and signs as before.
    if let Some(c) = next.filter(|c| real(*c)) {
        to = new[to..].find(c).map_or(to, |i| to + i);
    }
    to
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn check(from: &str, to: &str) {
        let new = tidy(from);
        assert_eq!(new, to);
        assert_eq!(tidy(&new), new, "twice is once");
    }

    #[test]
    fn blocks_get_one_empty_line_between_them() {
        check(
            "\n\n# A\ntext  \nmore \n- a\n\n\n\n## B ##\n\n\n```\nx  \n\n\n\ny\n```\nend",
            "# A\n\ntext  \nmore\n\n- a\n\n## B\n\n```\nx  \n\n\n\ny\n```\n\nend\n",
        );
        check("Title\n===\nx\n***\ny\n", "# Title\n\nx\n\n---\n\ny\n");
        check("a\n\n* * *\n\nb", "a\n\n---\n\nb\n");
        check("***\na", "***\n\na\n");
        check("", "");
        check("    code\n\n\ntext", "    code\n\ntext\n");
        check("---\na:   b\n---\n#  T", "---\na:   b\n---\n\n# T\n");
        check(
            "[a]: https://b.c\ntext [a]\n",
            "[a]: https://b.c\ntext [a]\n",
        );
    }

    #[test]
    fn lists_have_one_sign_and_count() {
        check("* a\n+ b\n", "* a\n\n+ b\n");
        check("* a\n  * b\n* c", "- a\n  - b\n- c\n");
        check("1. a\n1. b\n5. c", "1. a\n2. b\n3. c\n");
        check("3) a\n3) b", "3) a\n4) b\n");
        check("1. a\n\n1. b\n\n\n1. c", "1. a\n\n2. b\n\n3. c\n");
        check("- [X] a\n- [ ] b", "- [x] a\n- [ ] b\n");
        // Ten is wider than nine, and what is below it moves along.
        let from = format!(
            "{}1. x\n   more\n\n   ```\n   code\n   ```\n",
            "1. a\n".repeat(9)
        );
        let new = tidy(&from);
        assert!(
            new.ends_with("9. a\n10. x\n    more\n\n    ```\n    code\n    ```\n"),
            "{new}"
        );
        assert_eq!(tidy(&new), new);
    }

    #[test]
    fn tables_line_up() {
        check(
            "|a|long name|n|\n|-|:-:|--:|\n|`x\\|y`|b|1|\n|日本|c|",
            "| a      | long name |   n |\n| ------ | :-------: | --: |\n\
             | `x\\|y` |     b     |   1 |\n| 日本   |     c     |     |\n",
        );
        check(
            "> |a|b|\n> |-|-|\n> |1|2|",
            "> | a   | b   |\n> | --- | --- |\n> | 1   | 2   |\n",
        );
        let long = "w".repeat(130);
        check(
            &format!("|a|b|\n|---|:-|\n|{long}|x|"),
            &format!("| a | b |\n| --- | :-- |\n| {long} | x |\n"),
        );
        assert_eq!(cells("a | b"), ["a", "b"]);
        assert_eq!(cells("| a || "), ["a", ""]);
    }

    #[test]
    fn what_a_text_says_never_changes() {
        let files = [
            include_str!("../../README.md"),
            include_str!("../../assets/demo/plan.md"),
            "<!--\n* a\n\n\n\n* b\n-->\n\n<pre>\n\n\n\n1. a\n1. b\n</pre>\n\nx",
            "- a\n\n      code\n\n\n      more\n- b\n\n  > q\n  >\n  >\n  > r\n",
            "1. a\n   - b\n2. c\n10. d\n    - e\n",
            "a\\\nb  \nc\n\n~~~md\n# x\n~~~\n\n* * a\n* * b\n",
        ];
        for text in files {
            let text = text.replace("\r\n", "\n");
            let new = tidy(&text);
            assert_eq!(meaning(&new), meaning(&text));
            assert_eq!(tidy(&new), new);
        }
        // Half a text neither breaks nor changes.
        let text = files[3].to_string() + files[5] + "|a|b\n|-|-\n|1";
        for (i, _) in text.char_indices() {
            let new = tidy(&text[..i]);
            // How many lines end after it is no difference.
            let whole = format!("{}\n", text[..i].trim_end_matches('\n'));
            assert_eq!(meaning(&new), meaning(&whole), "{:?}", &text[..i]);
        }
    }

    #[test]
    fn the_cursor_stays_at_its_word() {
        let old = "|a|b c|\n|-|-|\n|x|yz|";
        let new = tidy(old);
        let at = moved(old, &new, old.find("yz").unwrap());
        assert!(new[at..].starts_with("yz"));
        let at = moved(old, &new, old.find('z').unwrap());
        assert!(new[at..].starts_with("z "));
        assert_eq!(moved("", "", 0), 0);
        assert_eq!(moved("a", "a\n", 1), 1);
    }

    #[test]
    fn code_that_looks_closed_or_open_stays_as_it_is() {
        for text in [
            "```\na\n    ```\n\n\n\n1. x\n1. y\n```\n",
            "```a`b\n\n\n1. x\n1. y\n",
            "---\n# a comment\ntitle: x\n---\n\n\n# Head\n",
            "---\n# Head\n---\n\n\ntext\n",
        ] {
            let new = tidy(text);
            let at = front_matter(text);
            assert_eq!(new[..at], text[..at]);
            assert_eq!(meaning(&new[at..]), meaning(&text[at..]), "{text:?}");
            assert_eq!(tidy(&new), new);
        }
        assert!(front_matter("---\n# a comment\ntitle: x\n---\n") > 0);
        assert_eq!(front_matter("---\n# Head\n---\n"), 0);
    }
}
