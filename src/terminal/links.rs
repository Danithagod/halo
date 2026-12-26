//! Hyperlink detection in visible terminal rows.
//!
//! vt100 does not model OSC 8 hyperlinks, so Halo scans the visible screen for literal
//! `http://`, `https://` and `mailto:` URLs (the same schemes Rune's `Tx::open_url` accepts).
//! Each link records its visible row and inclusive column span so hover underlines and
//! Ctrl+Click hit-testing line up with the rendered cells, including wide glyphs.

use vt100::{Cell, Screen};

use crate::plain::shown;
use crate::terminal::osc::{Osc8Span, URL_MAX};

/// `url` for the user to judge. What stands before an `@` is a name to sign in with, and is often
/// made to look like the place itself, so then the real one comes first.
pub fn told(url: &str) -> String {
    let after = url.split_once("://").map_or("", |(_, rest)| rest);
    let place = after
        .split(['/', '?', '#', '\\'])
        .next()
        .unwrap_or_default();
    let all = shown(url);
    match place.rsplit_once('@') {
        Some((_, host)) => format!("{} · {all}", shown(host)),
        None => all.into_owned(),
    }
}

/// One detected link on the visible screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkSpan {
    /// Visible row index (0 = top row of the current viewport).
    pub row: u16,
    /// Inclusive start column.
    pub col: u16,
    /// Number of columns the link covers.
    pub len: u16,
    /// The URL text as displayed (original case preserved).
    pub url: String,
}

impl LinkSpan {
    pub fn contains(&self, row: u16, col: u16) -> bool {
        self.row == row
            && col >= self.col
            && u32::from(col) < u32::from(self.col) + u32::from(self.len)
    }
}

const SCHEMES: [&str; 3] = ["http://", "https://", "mailto:"];

/// Characters that may appear inside a URL (RFC 3986 unreserved + reserved + `%`).
fn is_url_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '-' | '.'
                | '_'
                | '~'
                | ':'
                | '/'
                | '?'
                | '#'
                | '['
                | ']'
                | '@'
                | '!'
                | '$'
                | '&'
                | '\''
                | '('
                | ')'
                | '*'
                | '+'
                | ','
                | ';'
                | '='
                | '%'
        )
}

/// Trim trailing sentence punctuation and unbalanced closing brackets from a candidate URL.
fn trim_url_end(chars: &[char]) -> usize {
    let count = |c| chars.iter().filter(|x| **x == c).count();
    let (round, square) = (count('('), count('['));
    let (mut round_ends, mut square_ends) = (count(')'), count(']'));
    let mut end = chars.len();
    while end > 0 {
        match chars[end - 1] {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' => {}
            ')' if round_ends > round => round_ends -= 1,
            ']' if square_ends > square => square_ends -= 1,
            _ => break,
        }
        end -= 1;
    }
    end
}

/// Scan one row's character stream (original chars + the columns each char occupies) for URLs.
fn scan_chars(
    chars: &[char],
    start_col: &[u16],
    end_col: &[u16],
    row: u16,
    out: &mut Vec<LinkSpan>,
) {
    for (start, end) in urls(chars) {
        let (col, last) = (start_col[start], end_col[end - 1]);
        let len = last.saturating_sub(col).saturating_add(1).max(1);
        let url = chars[start..end].iter().collect();
        out.push(LinkSpan { row, col, len, url });
    }
}

/// The first scheme at `from` or later, and how long it is.
fn next_scheme(chars: &[char], from: usize) -> Option<(usize, usize)> {
    (from..chars.len()).find_map(|at| {
        let is = |scheme: &&&str| {
            let mut have = chars[at..].iter();
            (scheme.chars()).all(|c| have.next().is_some_and(|h| h.eq_ignore_ascii_case(&c)))
        };
        SCHEMES.iter().find(is).map(|scheme| (at, scheme.len()))
    })
}

/// Where URLs are in some text. This runs with every frame of output, on text that can be one
/// line as long as the window has room, so nothing is looked at again for each link.
fn urls(chars: &[char]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    // The end of the last run of URL characters, and the last `@` looked for.
    let (mut run, mut sign) = (0, 0);
    while let Some((start, scheme_len)) = next_scheme(chars, i) {
        i = start + 1;
        // The char before a scheme must not continue a word or path (avoid matching inside
        // `xhttps://…`); an opening bracket or whitespace is fine.
        let before = start.checked_sub(1).map(|at| chars[at]);
        if before
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '/' | ':' | '.' | '-' | '@'))
        {
            continue;
        }
        let body = start + scheme_len;
        let find = |from: usize, what: fn(char) -> bool| {
            let at = chars[from..].iter().position(|c| what(*c));
            at.map_or(chars.len(), |n| from + n)
        };
        if run < body {
            run = find(body, |c| !is_url_char(c));
        }
        // http(s) needs a host character after `://`; mailto needs `@`.
        let is_mailto = chars[start].eq_ignore_ascii_case(&'m');
        if is_mailto {
            if sign < body {
                sign = find(body, |c| c == '@');
            }
            if sign >= run {
                continue;
            }
        } else if chars.get(body).is_none_or(|c| *c == '/') {
            continue;
        }
        let end = start + trim_url_end(&chars[start..run]);
        let fits = end > body && end - start <= URL_MAX;
        if fits && (!is_mailto || (sign < end && end - body > 1)) {
            out.push((start, end));
        }
        i = end.max(i);
    }
    out
}

/// Links that go on in the next row: every row they are on opens all of the address.
pub fn join_wrapped(screen: &Screen, links: &mut Vec<LinkSpan>) {
    let rows = screen.size().0.get();
    let mut row = 0;
    while row < rows {
        let first = row;
        while row + 1 < rows && screen.row_wrapped(row) {
            row += 1;
        }
        row += 1;
        if row - first < 2 {
            continue;
        }
        let mut chars = Vec::new();
        let mut at = Vec::new();
        for r in first..row {
            let (text, starts, ends) = row_chars(screen, r);
            chars.extend(text);
            at.extend(starts.into_iter().zip(ends).map(|(s, e)| (r, s, e)));
        }
        if !may_contain_link(&chars.iter().collect::<String>()) {
            continue;
        }
        links.retain(|l| !(first..row).contains(&l.row));
        for (start, end) in urls(&chars) {
            let url: String = chars[start..end].iter().collect();
            for part in at[start..end].chunk_by(|a, b| a.0 == b.0) {
                let (row, col, _) = part[0];
                links.push(LinkSpan {
                    row,
                    col,
                    len: part[part.len() - 1].2 - col + 1,
                    url: url.clone(),
                });
            }
        }
    }
    links.sort_by_key(|l| (l.row, l.col));
}

/// The text of `len` cells from `col` on.
pub fn text_of(cells: &[Cell], col: u16, len: u16) -> String {
    let cells = cells.iter().skip(usize::from(col)).take(usize::from(len));
    chars_of(cells).0.into_iter().collect()
}

/// Cheap test for whether a row's text could hold a link at all: every scheme has a `:` with
/// `//` after it or `mailto` before it.
pub fn may_contain_link(text: &str) -> bool {
    let b = text.as_bytes();
    b.iter().enumerate().any(|(i, &c)| {
        c == b':'
            && (b[i + 1..].starts_with(b"//")
                || (i >= 6 && b[i - 6..i].eq_ignore_ascii_case(b"mailto")))
    })
}

/// Find every `http://`, `https://` and `mailto:` link in one row's cells.
pub fn scan_cells(cells: &[Cell], row: u16) -> Vec<LinkSpan> {
    let (chars, start_col, end_col) = chars_of(cells.iter());
    let mut out = Vec::new();
    scan_chars(&chars, &start_col, &end_col, row, &mut out);
    out
}

/// The characters of a visible row, with the first and last column each takes.
pub fn row_chars(screen: &Screen, row: u16) -> (Vec<char>, Vec<u16>, Vec<u16>) {
    chars_of((0..screen.size().1.get()).map_while(|col| screen.cell(row, col)))
}

fn chars_of<'a>(cells: impl Iterator<Item = &'a Cell>) -> (Vec<char>, Vec<u16>, Vec<u16>) {
    let (mut chars, mut start_col, mut end_col) = (Vec::new(), Vec::new(), Vec::new());
    for (col, cell) in cells.enumerate() {
        if cell.is_wide_continuation() {
            continue;
        }
        let col = col as u16;
        let last = col + u16::from(cell.is_wide());
        let mut push = |ch| {
            chars.push(ch);
            start_col.push(col);
            end_col.push(last);
        };
        if cell.has_contents() {
            cell.contents().chars().for_each(&mut push);
        } else {
            // A blank cell separates the text on either side of it.
            push(' ');
        }
    }
    (chars, start_col, end_col)
}

/// Every detected link on the screen's visible rows.
#[cfg(test)]
pub fn scan_rows(screen: &Screen) -> Vec<LinkSpan> {
    (0..screen.size().0.get())
        .flat_map(|row| scan_cells(screen.row_cells(row), row))
        .collect()
}

/// Map absolute OSC 8 spans onto the rows currently visible on `screen`.
pub fn visible_osc8(screen: &Screen, spans: impl Iterator<Item = Osc8Span>) -> Vec<LinkSpan> {
    let len = screen.scrollback_len();
    let view_start = len.saturating_sub(screen.scrollback());
    let rows = screen.size().0.get() as usize;
    spans
        .filter(|span| span.line >= view_start && span.line < view_start + rows)
        .map(|span| ((span.line - view_start) as u16, span))
        .filter(|(row, s)| text_of(screen.row_cells(*row), s.col, s.len) == s.text)
        .map(|(row, span)| LinkSpan {
            row,
            col: span.col,
            len: span.len,
            url: span.url,
        })
        .collect()
}

fn overlaps(a: &LinkSpan, b: &LinkSpan) -> bool {
    let a_end = a.col.saturating_add(a.len).saturating_sub(1);
    let b_end = b.col.saturating_add(b.len).saturating_sub(1);
    a.col <= b_end && b.col <= a_end
}

/// Combine detected text links with explicit OSC 8 links: an explicit link wins over any
/// detected link overlapping it on the same row. The result is sorted by (row, col).
pub fn merge(detected: Vec<LinkSpan>, explicit: Vec<LinkSpan>) -> Vec<LinkSpan> {
    if explicit.is_empty() {
        return detected;
    }
    let mut out = explicit;
    let kept: Vec<LinkSpan> = detected
        .into_iter()
        .filter(|d| !out.iter().any(|e| e.row == d.row && overlaps(e, d)))
        .collect();
    out.extend(kept);
    out.sort_by_key(|l| (l.row, l.col));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_as_long_as_the_window_does_not_take_long() {
        let found = |text: &str| {
            let chars: Vec<char> = text.chars().collect();
            let begun = std::time::Instant::now();
            let found = urls(&chars);
            assert!(begun.elapsed().as_millis() < 2000, "{}", &text[..20]);
            found
        };
        // With what comes before a link, after it, or stands for one.
        let n = 150_000;
        assert_eq!(found(&("\\".repeat(n) + "xhttps://a.b")), []);
        assert_eq!(found(&(" ".repeat(n) + "https://a.b")), [(n, n + 11)]);
        assert_eq!(
            found(&("https://a.b".to_string() + &")".repeat(n))),
            [(0, 11)]
        );
        for part in [
            "http:///",
            "mailto:",
            "-https://a",
            "(http://",
            "m",
            "https://)",
        ] {
            assert_eq!(found(&part.repeat(n / part.len())), [], "{part}");
        }
        assert_eq!(found(&"https://a.b ".repeat(n / 12)).len(), n / 12);
        // Longer than an address may be.
        assert_eq!(found(&format!("https://{}", "a".repeat(n))), []);
        assert_eq!(found("mailto:x mailto:a@b, mailto:@"), [(9, 19)]);
    }

    #[test]
    fn a_link_that_poses_as_another_place_is_told() {
        let same = "https://example.com/@user?a=b@c";
        assert_eq!(told(same), same);
        assert_eq!(told("mailto:a@b.c"), "mailto:a@b.c");
        let posing = "https://example.com@evil.test/login";
        assert_eq!(told(posing), format!("evil.test · {posing}"));
        assert_eq!(told("http://a@b\\@c/"), "b · http://a@b\\@c/");
        assert!(!told("https://a\u{202E}b/").contains('\u{202E}'));
    }
    use std::num::NonZeroU16;

    fn parser(rows: u16, cols: u16, bytes: &[u8]) -> vt100::Parser {
        let mut p = vt100::Parser::new(
            NonZeroU16::new(rows).unwrap(),
            NonZeroU16::new(cols).unwrap(),
            50,
        );
        p.process(bytes);
        p
    }

    #[test]
    fn detects_http_https_and_mailto_with_columns() {
        let p = parser(
            3,
            60,
            b"see https://example.com/a?b=1 now\r\nmail: mailto:dev@halo.sh\r\nnone",
        );
        let links = scan_rows(p.screen());
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].row, 0);
        assert_eq!(links[0].col, 4);
        assert_eq!(links[0].url, "https://example.com/a?b=1");
        assert_eq!(links[0].len, 25);
        assert!(links[0].contains(0, 4));
        assert!(links[0].contains(0, 28));
        assert!(!links[0].contains(0, 3));
        assert!(!links[0].contains(1, 10));
        assert_eq!(links[1].row, 1);
        assert_eq!(links[1].col, 6);
        assert_eq!(links[1].url, "mailto:dev@halo.sh");
    }

    #[test]
    fn trims_sentence_punctuation_and_unbalanced_brackets() {
        let p = parser(
            3,
            80,
            b"(https://example.com/x).\r\nhttps://en.wikipedia.org/wiki/Foo_(bar)\r\nhttp://a.test/y, then",
        );
        let links = scan_rows(p.screen());
        assert_eq!(links.len(), 3);
        assert_eq!(links[0].url, "https://example.com/x");
        // Balanced parentheses inside the URL are kept.
        assert_eq!(links[1].url, "https://en.wikipedia.org/wiki/Foo_(bar)");
        // Trailing comma ends the link.
        assert_eq!(links[2].url, "http://a.test/y");
    }

    #[test]
    fn ignores_words_bare_schemes_and_keeps_original_case() {
        let p = parser(
            3,
            60,
            b"xhttps://no.test http:// HTTPS://Example.COM/Path ok\r\nmailto:nobody",
        );
        let links = scan_rows(p.screen());
        // `xhttps://` is part of a word, bare `http://` has no host, `mailto:nobody` has no @.
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].url, "HTTPS://Example.COM/Path");
        assert_eq!(links[0].col, 25);
    }

    #[test]
    fn wide_glyphs_keep_cell_columns() {
        let p = parser(2, 40, "漢 https://a.test 漢".as_bytes());
        let links = scan_rows(p.screen());
        assert_eq!(links.len(), 1);
        // 漢 occupies cols 0-1, space at 2, URL starts at col 3.
        assert_eq!(links[0].col, 3);
        assert_eq!(links[0].url, "https://a.test");
        assert_eq!(links[0].len, 14);
    }

    #[test]
    fn explicit_osc8_links_override_overlapping_detected_ones() {
        let explicit = vec![
            LinkSpan {
                row: 0,
                col: 6,
                len: 9,
                url: "https://docs.example/intro".into(),
            },
            LinkSpan {
                row: 2,
                col: 0,
                len: 4,
                url: "https://rune.test".into(),
            },
        ];
        let detected = vec![
            LinkSpan {
                row: 0,
                col: 6,
                len: 19,
                url: "https://docs.example/intro?extra".into(),
            },
            LinkSpan {
                row: 0,
                col: 30,
                len: 8,
                url: "https://keep.test".into(),
            },
            LinkSpan {
                row: 1,
                col: 0,
                len: 8,
                url: "https://other-row.test".into(),
            },
        ];
        let merged = merge(detected, explicit);
        // Overlapping detected link on row 0 replaced; non-overlapping ones kept; sorted.
        assert_eq!(
            merged,
            vec![
                LinkSpan {
                    row: 0,
                    col: 6,
                    len: 9,
                    url: "https://docs.example/intro".into(),
                },
                LinkSpan {
                    row: 0,
                    col: 30,
                    len: 8,
                    url: "https://keep.test".into(),
                },
                LinkSpan {
                    row: 1,
                    col: 0,
                    len: 8,
                    url: "https://other-row.test".into(),
                },
                LinkSpan {
                    row: 2,
                    col: 0,
                    len: 4,
                    url: "https://rune.test".into(),
                },
            ]
        );
        // No explicit links: detected pass through unchanged.
        let lone = vec![LinkSpan {
            row: 0,
            col: 1,
            len: 2,
            url: "mailto:a@b.test".into(),
        }];
        assert_eq!(merge(lone.clone(), Vec::new()), lone);
    }

    #[test]
    fn visible_osc8_maps_absolute_lines_to_view_rows() {
        use crate::terminal::osc::Osc8Span;
        // 6 rows of history scrolled: abs lines 0..5 are scrollback, 6..8 the live viewport.
        let mut text = String::new();
        for i in 0..9 {
            text.push_str(&format!("row {i}\r\n"));
        }
        let p = parser(3, 20, text.as_bytes());
        let screen = p.screen();
        let len = screen.scrollback_len();
        let spans = [
            Osc8Span {
                line: 1,
                col: 2,
                len: 4,
                url: "https://old.test".into(),
                text: "w 1 ".into(),
            },
            Osc8Span {
                line: len,
                col: 0,
                len: 6,
                url: "https://live.test".into(),
                text: format!("row {len} "),
            },
        ];
        // Live view (scrollback 0): only the span on the first live row is visible.
        let visible = visible_osc8(screen, spans.iter().cloned());
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].row, 0);
        assert_eq!(visible[0].url, "https://live.test");
        // Scrolled to the top of history: the old span lands on the first view row.
        let mut p2 = parser(3, 20, text.as_bytes());
        p2.screen_mut().set_scrollback(len);
        let visible = visible_osc8(p2.screen(), spans.iter().cloned());
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].row, 1);
        assert_eq!(visible[0].url, "https://old.test");
    }
}
