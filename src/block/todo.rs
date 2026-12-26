//! `TODO.md` as columns of cards: headings are columns, `- [ ]` lines are cards. Every change
//! touches the lines of one card and leaves the rest byte for byte as it was.

use std::ops::Range;

/// Some editors on Windows start a file with it.
const MARK: char = '\u{feff}';

/// What a new board starts with.
pub const TEMPLATE: &str = "# To do\n\n## Next\n\n## Doing\n\n## Done\n";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    /// Its lines, with what is indented below it.
    pub lines: Range<usize>,
    pub done: bool,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub cards: Vec<Card>,
    /// The line after which there is nothing but blanks.
    end: usize,
}

/// A card's column, and its place there.
pub type At = (usize, usize);

/// The text after the box, and whether it is ticked.
fn card(line: &str) -> Option<(bool, &str)> {
    let rest = line.strip_prefix(' ').unwrap_or(line);
    let rest = ["- [", "* [", "+ ["]
        .iter()
        .find_map(|b| rest.strip_prefix(b))?;
    let done = match rest.chars().next()? {
        ' ' => false,
        'x' | 'X' => true,
        _ => return None,
    };
    let text = rest[1..].strip_prefix(']')?;
    (text.is_empty() || text.starts_with([' ', '\t', '\r', '\n'])).then(|| (done, text.trim()))
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    let rest = &line[level..];
    let ok = (1..=6).contains(&level) && (rest.trim().is_empty() || rest.starts_with([' ', '\t']));
    ok.then(|| (level, rest.trim().trim_end_matches('#').trim_end()))
}

fn split(text: &str) -> Vec<String> {
    text.split_inclusive('\n').map(String::from).collect()
}

pub fn columns(text: &str) -> Vec<Column> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut out = vec![(0, Column::default())];
    let mut fence: Option<(char, usize)> = None;
    let mut i = 0;
    while i < lines.len() {
        let line = if i == 0 {
            lines[0].trim_start_matches(MARK)
        } else {
            lines[i]
        };
        let inner = line.trim();
        let sign = inner.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = |s| inner.chars().take_while(|c| *c == s).count();
        let mark = sign.map(|s| (s, run(s))).filter(|m| m.1 >= 3);
        let Some((_, column)) = out.last_mut() else {
            break;
        };
        if mark.is_some() || fence.is_some() {
            fence = match (fence, mark) {
                (None, _) => mark,
                // As many signs as it began with, and nothing else.
                (Some((s, n)), Some((sign, run)))
                    if s == sign && run >= n && inner.len() == run =>
                {
                    None
                }
                (open, _) => open,
            };
        } else if let Some((level, name)) = heading(line) {
            out.push((
                level,
                Column {
                    name: name.into(),
                    cards: Vec::new(),
                    end: i + 1,
                },
            ));
            i += 1;
            continue;
        } else if let Some((done, text)) = card(line) {
            let start = i;
            i += 1;
            while let Some(line) = lines.get(i) {
                if line.trim().is_empty() {
                    // They are looked at once, however many there are.
                    let next = (i..lines.len()).find(|n| !lines[*n].trim().is_empty());
                    match next.filter(|n| is_indented(lines[*n])) {
                        Some(next) => i = next,
                        None => break,
                    }
                } else if belongs(line) {
                    i += 1;
                } else {
                    break;
                }
            }
            column.cards.push(Card {
                lines: start..i,
                done,
                text: text.into(),
            });
            column.end = i;
            continue;
        }
        if !line.trim().is_empty() {
            column.end = i + 1;
        }
        i += 1;
    }
    // Titles and text without cards aren't columns, but `##` headings always are.
    out.into_iter()
        .filter(|(l, c)| *l == 2 || !c.cards.is_empty())
        .map(|(_, c)| c)
        .collect()
}

fn is_indented(line: &str) -> bool {
    line.starts_with("  ") || line.starts_with('\t')
}

/// Whether a line with something in it still is part of the card above it.
fn belongs(line: &str) -> bool {
    if is_indented(line) {
        return true;
    }
    let t = line.trim_start();
    let list = t.starts_with(['-', '*', '+', '>', '|', '<'])
        || t.starts_with(|c: char| c.is_ascii_digit());
    !(list || heading(line).is_some() || t.starts_with("```") || t.starts_with("~~~"))
}

/// Put lines together so that the file ends as `original` does.
fn join(mut lines: Vec<String>, original: &str) -> String {
    let end = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let last = lines.len().saturating_sub(1);
    let closed = original.is_empty() || original.ends_with('\n');
    for (i, line) in lines.iter_mut().enumerate() {
        if (i < last || closed) && !line.ends_with('\n') {
            line.push_str(end);
        } else if i == last && !closed {
            line.truncate(line.trim_end_matches(['\r', '\n']).len());
        }
    }
    // The mark at the start of a file isn't part of its first line.
    if original.starts_with(MARK) {
        for line in &mut lines {
            *line = line.trim_start_matches(MARK).into();
        }
        return format!("{MARK}{}", lines.concat());
    }
    lines.concat()
}

pub fn tick(text: &str, at: At) -> Option<String> {
    let c = columns(text).get(at.0)?.cards.get(at.1)?.clone();
    let mut lines = split(text);
    let line = &mut lines[c.lines.start];
    let open = line.find('[')?;
    line.replace_range(open + 1..open + 2, if c.done { " " } else { "x" });
    Some(lines.concat())
}

#[cfg(test)]
pub fn move_card(text: &str, from: At, to: At) -> Option<String> {
    place_card(text, from, to).map(|(new, _)| new)
}

/// The card that starts on a line.
pub fn card_at(columns: &[Column], line: usize) -> Option<At> {
    columns.iter().enumerate().find_map(|(c, column)| {
        let i = column.cards.iter().position(|k| k.lines.start == line)?;
        Some((c, i))
    })
}

/// Move a card to a column, before the card that is at `to.1` once this one is out. Also returns
/// the line it starts on then.
pub fn place_card(text: &str, from: At, to: At) -> Option<(String, usize)> {
    if from == to {
        return None;
    }
    let all = columns(text);
    let taken = all.get(from.0)?.cards.get(from.1)?.lines.clone();
    let column = all.get(to.0)?;
    let mut others = column.cards.iter().filter(|c| c.lines != taken);
    let mut place = others.nth(to.1).map_or(column.end, |c| c.lines.start);
    if place > taken.start {
        place -= taken.len();
    }
    let mut lines = split(text);
    let card: Vec<String> = lines.drain(taken).collect();
    lines.splice(place..place, card);
    let new = join(lines, text);
    (new != text).then_some((new, place))
}

/// Put a new card below the one at `at`, or at the end of the column.
pub fn add(text: &str, at: At, title: &str) -> Option<String> {
    let all = columns(text);
    let column = all.get(at.0)?;
    let place = column.cards.get(at.1).map_or(column.end, |c| c.lines.end);
    let mut lines = split(text);
    let like = column
        .cards
        .first()
        .or_else(|| all.iter().find_map(|c| c.cards.first()));
    let bullet = like
        .and_then(|c| lines[c.lines.start].trim_start().chars().next())
        .unwrap_or('-');
    lines.insert(place, format!("{bullet} [ ] {}", title.trim()));
    Some(join(lines, text))
}

pub fn rename(text: &str, at: At, title: &str) -> Option<String> {
    let c = columns(text).get(at.0)?.cards.get(at.1)?.clone();
    let mut lines = split(text);
    let line = &mut lines[c.lines.start];
    let start = line.find(']')? + 1;
    let end = line.trim_end_matches(['\r', '\n']).len();
    line.replace_range(start..end, &format!(" {}", title.trim()));
    Some(lines.concat())
}

pub fn remove(text: &str, at: At) -> Option<String> {
    let c = columns(text).get(at.0)?.cards.get(at.1)?.clone();
    let mut lines = split(text);
    lines.drain(c.lines);
    Some(join(lines, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
# Plan\r\n\r\nIntro, kept  \r\n\r\n## Next\r\n\r\n- [ ] one\r\n  more of one\r\n\r\n  - [ ] part\r\n\
* [ ] two\r\n- plain\r\n\r\n```\r\n- [ ] not a card\r\n## not a column\r\n```\r\n\r\n\
## Doing\r\n\r\n## Done\r\n\r\n- [X] three";

    fn shape(text: &str) -> Vec<(String, Vec<String>)> {
        let names = |c: &Column| c.cards.iter().map(|c| c.text.clone()).collect();
        columns(text)
            .iter()
            .map(|c| (c.name.clone(), names(c)))
            .collect()
    }

    /// The lines of `a` that `b` lacks, and the other way round, in any order.
    fn difference(a: &str, b: &str) -> (Vec<String>, Vec<String>) {
        let (mut a, mut b) = (split(a), split(b));
        a.retain(|l| b.iter().position(|o| o == l).map(|i| b.remove(i)).is_none());
        (a, b)
    }

    #[test]
    fn headings_are_columns_and_boxes_are_cards() {
        let all = shape(SAMPLE);
        let names: Vec<_> = all.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(names, ["Next", "Doing", "Done"]);
        assert_eq!(all[0].1, ["one", "two"]);
        let next = &columns(SAMPLE)[0];
        assert_eq!(next.cards[0].lines, 6..10);
        assert!(columns(SAMPLE)[2].cards[0].done);
        assert_eq!(
            shape("- [ ] a\n- [x] b\n"),
            [(String::new(), vec!["a".into(), "b".into()])]
        );
        assert!(columns("").is_empty() && columns("- [y] a\n-[ ] b\n#nope\n").is_empty());
        assert_eq!(shape(TEMPLATE).len(), 3);
    }

    #[test]
    fn moving_a_card_there_and_back_restores_every_byte() {
        let moved = move_card(SAMPLE, (0, 0), (1, 0)).unwrap();
        assert_eq!(shape(&moved)[1].1, ["one"]);
        assert_eq!(difference(SAMPLE, &moved), (vec![], vec![]));
        assert!(
            moved.contains(
                "## Doing\r\n- [ ] one\r\n  more of one\r\n\r\n  - [ ] part\r\n\r\n## Done"
            )
        );
        assert_eq!(move_card(&moved, (1, 0), (0, 0)).unwrap(), SAMPLE);

        let down = move_card(SAMPLE, (0, 0), (0, 1)).unwrap();
        assert_eq!(shape(&down)[0].1, ["two", "one"]);
        assert_eq!(move_card(&down, (0, 1), (0, 0)).unwrap(), SAMPLE);
        // After the last line, which has no end.
        let last = move_card(SAMPLE, (0, 1), (2, 1)).unwrap();
        assert!(last.ends_with("- [X] three\r\n* [ ] two"));
        assert_eq!(
            shape(&move_card(&last, (2, 1), (0, 1)).unwrap()),
            shape(SAMPLE)
        );
        assert_eq!(move_card(SAMPLE, (0, 0), (0, 0)), None);
        assert_eq!(move_card(SAMPLE, (0, 9), (1, 0)), None);
    }

    #[test]
    fn ticking_adding_naming_and_removing_touch_one_card() {
        let ticked = tick(SAMPLE, (0, 0)).unwrap();
        assert_eq!(
            difference(SAMPLE, &ticked),
            (vec!["- [ ] one\r\n".into()], vec!["- [x] one\r\n".into()])
        );
        assert_eq!(tick(&ticked, (0, 0)).unwrap(), SAMPLE);
        let named = rename(SAMPLE, (2, 0), " drei ").unwrap();
        assert!(named.ends_with("- [X] drei"));
        let more = add(SAMPLE, (0, 0), "new").unwrap();
        assert_eq!(shape(&more)[0].1, ["one", "new", "two"]);
        assert_eq!(
            difference(SAMPLE, &more),
            (vec![], vec!["- [ ] new\r\n".into()])
        );
        assert_eq!(remove(&more, (0, 1)).unwrap(), SAMPLE);
        let first = add(TEMPLATE, (1, 0), "a").unwrap();
        assert_eq!(
            first,
            "# To do\n\n## Next\n\n## Doing\n- [ ] a\n\n## Done\n"
        );
    }

    #[test]
    fn code_in_a_list_ends_only_with_as_many_signs() {
        let text = "## A\n\n````md\n```\n- [ ] no\n```\n```x\n````\n- [ ] yes\n";
        assert_eq!(shape(text), [("A".into(), vec!["yes".into()])]);
    }

    #[test]
    fn the_mark_of_a_file_stays_in_front() {
        let text = "\u{feff}- [ ] a\n- [ ] b\n";
        let moved = move_card(text, (0, 0), (0, 1)).unwrap();
        assert_eq!(moved, "\u{feff}- [ ] b\n- [ ] a\n");
        assert_eq!(remove(text, (0, 0)).unwrap(), "\u{feff}- [ ] b\n");
    }

    #[test]
    fn a_card_is_found_again_where_its_column_went_away() {
        let text = "# Now\n- [ ] a\n\n# Then\n- [ ] b\n\n# Done\n- [ ] c\n";
        let (new, line) = place_card(text, (0, 0), (1, 1)).unwrap();
        let all = columns(&new);
        assert_eq!(all.len(), 2);
        assert_eq!(card_at(&all, line), Some((0, 1)));
    }

    #[test]
    fn a_card_before_many_empty_lines_takes_no_longer_than_them() {
        let empty = "\n".repeat(400_000);
        let start = std::time::Instant::now();
        let text = format!("- [ ] a\n{empty}  more\n- [ ] b\n{empty}end");
        let all = columns(&text);
        let cards: Vec<_> = all.iter().flat_map(|c| &c.cards).collect();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].lines, 0..400_002);
        assert!(start.elapsed() < std::time::Duration::from_secs(3));
    }
}
