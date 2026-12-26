//! Find-in-terminal: case-insensitive literal search across the visible screen and scrollback.
//!
//! `scan` reads every line, with wrapped rows as the one line they are, and records matches by
//! *absolute* line (0 = oldest scrollback line, `scrollback_len()` = first live row).
//! `visible_paint` maps those absolute matches onto the rows currently on screen.

use vt100::Screen;

/// One match: where it starts and its last cell, which is on a later line when it wraps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindMatch {
    pub line: usize,
    pub col: u16,
    pub end: (usize, u16),
}

impl FindMatch {
    /// Inclusive column range on one of its lines, clamped to `cols`.
    fn cols(self, line: usize, cols: u16) -> (u16, u16) {
        let last = cols.saturating_sub(1);
        let start = if line == self.line { self.col } else { 0 }.min(last);
        let end = if line == self.end.0 { self.end.1 } else { last };
        (start, end.clamp(start, last))
    }
}

/// Per-visible-row find paint: every match range on the row plus the active one, if present.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FindRowPaint {
    pub ranges: Vec<(u16, u16)>,
    pub active: Option<(u16, u16)>,
}

impl FindRowPaint {
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }
}

/// Lowercase a string char-by-char so indices stay 1:1 with the original characters.
fn lower_chars(s: &str) -> impl Iterator<Item = char> + '_ {
    s.chars().flat_map(|c| c.to_lowercase())
}

/// Find every non-overlapping occurrence of `query` in `screen`'s visible rows and scrollback.
/// Matching is case-insensitive and literal (no regex). An empty query matches nothing.
pub fn scan(screen: &Screen, query: &str) -> Vec<FindMatch> {
    let needle: Vec<char> = lower_chars(query).collect();
    let mut out = Vec::new();
    if needle.is_empty() {
        return out;
    }
    let mut hay: Vec<char> = Vec::new();
    // The first and last cell of each character.
    let mut at: Vec<(usize, u16, u16)> = Vec::new();
    let mut written = 0;
    let mut line = 0;
    let main = !screen.alternate_screen();
    while let Some((cells, wrapped)) = screen.line_cells(line) {
        // What a folded line stands for counts too, and is shown as all of that line.
        if main && screen.is_fold(line) {
            let hidden: Vec<char> = lower_chars(&screen.lines(line..line + 1)).collect();
            if hidden.windows(needle.len()).any(|w| w == needle) {
                let end = (line, (cells.len() as u16).saturating_sub(1));
                out.push(FindMatch { line, col: 0, end });
            }
            line += 1;
            continue;
        }
        for (col, cell) in cells.iter().enumerate() {
            if cell.is_wide_continuation() {
                continue;
            }
            let col = col as u16;
            let place = (line, col, col + u16::from(cell.is_wide()));
            if cell.has_contents() {
                for ch in lower_chars(cell.contents()) {
                    hay.push(ch);
                    at.push(place);
                }
                written = hay.len();
            } else {
                hay.push(' ');
                at.push(place);
            }
        }
        // A program that never breaks a line shouldn't gather all of it.
        if !wrapped || hay.len() > 100_000 {
            // Nothing was written at the end of the line.
            hay.truncate(written);
            written = 0;
            find_in(&hay, &at, &needle, &mut out);
            hay.clear();
            at.clear();
        }
        line += 1;
    }
    find_in(&hay, &at, &needle, &mut out);
    out
}

fn find_in(hay: &[char], at: &[(usize, u16, u16)], needle: &[char], out: &mut Vec<FindMatch>) {
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if hay[i..].starts_with(needle) {
            let ((line, col, _), (last, _, end)) = (at[i], at[i + needle.len() - 1]);
            out.push(FindMatch {
                line,
                col,
                end: (last, end),
            });
            i += needle.len();
        } else {
            i += 1;
        }
    }
}

/// Map absolute matches onto the rows currently visible on `screen`.
pub fn visible_paint(
    screen: &Screen,
    matches: &[FindMatch],
    active: Option<usize>,
) -> Vec<FindRowPaint> {
    let (rows_nz, cols_nz) = screen.size();
    let rows = rows_nz.get() as usize;
    let cols = cols_nz.get();
    let mut out = vec![FindRowPaint::default(); rows];
    if matches.is_empty() || rows == 0 {
        return out;
    }
    let len = screen.scrollback_len();
    let view_start = len.saturating_sub(screen.scrollback());
    for (idx, m) in matches.iter().enumerate() {
        for line in m.line.max(view_start)..=m.end.0.min(view_start + rows - 1) {
            let range = m.cols(line, cols);
            let paint = &mut out[line - view_start];
            paint.ranges.push(range);
            if active == Some(idx) {
                paint.active = Some(range);
            }
        }
    }
    out
}

/// Scrollback offset (0 = live bottom) that brings absolute `line` into view, roughly centered.
pub fn offset_to_show(len: usize, rows: usize, line: usize) -> usize {
    let rows = rows.max(1);
    let start = line.saturating_sub(rows / 2).min(len);
    len - start
}

/// Index of the first match at or below the current viewport top (wrapping to the first match).
pub fn first_in_view(matches: &[FindMatch], len: usize, offset: usize) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    let view_start = len.saturating_sub(offset);
    matches
        .iter()
        .position(|m| m.line >= view_start)
        .or(Some(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU16;

    fn parser(rows: u16, cols: u16, scrollback: usize, bytes: &[u8]) -> vt100::Parser {
        let mut p = vt100::Parser::new(
            NonZeroU16::new(rows).unwrap(),
            NonZeroU16::new(cols).unwrap(),
            scrollback,
        );
        p.process(bytes);
        p
    }

    #[test]
    fn scan_is_case_insensitive_and_reports_columns() {
        let p = parser(3, 30, 50, b"Hello halo HALO\r\nnothing here\r\nsay Halo!");
        let matches = scan(p.screen(), "halo");
        assert_eq!(
            matches,
            vec![
                FindMatch {
                    line: 0,
                    col: 6,
                    end: (0, 9)
                },
                FindMatch {
                    line: 0,
                    col: 11,
                    end: (0, 14)
                },
                FindMatch {
                    line: 2,
                    col: 4,
                    end: (2, 7)
                },
            ]
        );
        assert!(scan(p.screen(), "").is_empty());
        assert!(scan(p.screen(), "zzz").is_empty());
    }

    #[test]
    fn scan_walks_scrollback_and_restores_offset() {
        // 6 visible rows, 100 scrollback: feed 40 numbered lines so early lines scroll off.
        let mut text = String::new();
        for i in 0..40 {
            text.push_str(&format!("line {i:03} payload\r\n"));
        }
        let mut p = parser(6, 30, 100, text.as_bytes());
        let len = p.screen().scrollback_len();
        assert!(len >= 34, "expected scrollback, got {len}");
        // Park the viewport mid-scrollback; scan must restore it.
        p.screen_mut().set_scrollback(7);
        let before = p.screen().scrollback();
        let matches = scan(p.screen(), "line 007");
        assert_eq!(p.screen().scrollback(), before, "scroll offset restored");
        assert_eq!(matches.len(), 1);
        // Absolute line 7 is the eighth line ever written.
        assert_eq!(matches[0].line, 7);
        assert_eq!(matches[0].col, 0);
        assert_eq!(matches[0].end, (7, 7));

        // A match in the live viewport (newest line) is found too, with no duplicates.
        let all = scan(p.screen(), "payload");
        assert_eq!(all.len(), 40);
        // The live viewport holds the newest 6 written lines; the last one is `line 039`.
        let live = scan(p.screen(), "line 039");
        assert_eq!(live.len(), 1);
        let live_row = {
            p.screen_mut().set_scrollback(0);
            let screen = p.screen();
            let len2 = screen.scrollback_len();
            (0..screen.size().0.get())
                .find(|&r| {
                    screen
                        .rows(0, 30)
                        .nth(r as usize)
                        .is_some_and(|t| t.contains("line 039"))
                })
                .map(|r| len2 + r as usize)
                .expect("line 039 visible")
        };
        assert_eq!(live[0].line, live_row);
    }

    #[test]
    fn scan_maps_wide_glyphs_to_cell_columns() {
        let p = parser(2, 12, 10, "A漢B halo".as_bytes());
        let m = scan(p.screen(), "漢b");
        assert_eq!(
            m,
            vec![FindMatch {
                line: 0,
                col: 1,
                end: (0, 3)
            }]
        );
    }

    #[test]
    fn visible_paint_maps_absolute_lines_to_view_rows() {
        let p = parser(3, 20, 50, b"one match\r\ntwo\r\nthree match");
        let matches = scan(p.screen(), "match");
        assert_eq!(matches.len(), 2);
        let paint = visible_paint(p.screen(), &matches, Some(1));
        assert_eq!(paint.len(), 3);
        assert_eq!(paint[0].ranges, vec![(4, 8)]);
        assert_eq!(paint[0].active, None);
        assert!(paint[1].is_empty());
        assert_eq!(paint[2].ranges, vec![(6, 10)]);
        assert_eq!(paint[2].active, Some((6, 10)));

        // Scrolling into history shifts which view row carries the match.
        let mut text = String::new();
        for i in 0..30 {
            text.push_str(&format!("row {i:02} needle\r\n"));
        }
        let mut p = parser(4, 20, 100, text.as_bytes());
        let len = p.screen().scrollback_len();
        let matches = scan(p.screen(), "needle");
        let offset = offset_to_show(len, 4, 2);
        p.screen_mut().set_scrollback(offset);
        let paint = visible_paint(p.screen(), &matches, None);
        let active_row = paint
            .iter()
            .position(|r| !r.is_empty())
            .expect("row in view");
        assert!(active_row <= 1, "line 2 centered near top of a 4-row view");
    }

    #[test]
    fn offset_to_show_clamps_and_first_in_view_picks_nearest() {
        assert_eq!(offset_to_show(100, 10, 50), 55);
        assert_eq!(offset_to_show(100, 10, 0), 100);
        assert_eq!(offset_to_show(100, 10, 200), 0);
        assert_eq!(offset_to_show(5, 10, 0), 5);

        let matches = vec![
            FindMatch {
                line: 10,
                col: 0,
                end: (10, 0),
            },
            FindMatch {
                line: 90,
                col: 0,
                end: (90, 0),
            },
        ];
        assert_eq!(first_in_view(&matches, 100, 20), Some(1)); // view starts at 80
        assert_eq!(first_in_view(&matches, 100, 0), Some(0)); // live view: wrap to first
        assert_eq!(first_in_view(&[], 100, 0), None);
    }

    #[test]
    fn finds_across_wrapped_rows_and_gaps() {
        let p = parser(4, 8, 10, b"a\x1b[2Cb\r\nabcdefNEEDLE");
        let gap = scan(p.screen(), "a  b");
        assert_eq!((gap[0].line, gap[0].col, gap[0].end), (0, 0, (0, 3)));
        assert!(scan(p.screen(), "b ").is_empty());
        let found = scan(p.screen(), "needle");
        assert_eq!((found[0].line, found[0].col, found[0].end), (1, 6, (2, 3)));
        let paint = visible_paint(p.screen(), &found, Some(0));
        assert_eq!(paint[1].active, Some((6, 7)));
        assert_eq!(paint[2].active, Some((0, 3)));
    }

    #[test]
    fn finds_what_is_folded_away() {
        let mut text = String::new();
        for i in 0..12 {
            text.push_str(&format!("line {i}\r\n"));
        }
        let mut p = parser(3, 20, 50, text.as_bytes());
        p.screen_mut().fold(2..8, |n| format!("{n} lines"));
        assert!(p.screen().is_fold(2));
        let found = scan(p.screen(), "LINE 5");
        assert_eq!((found.len(), found[0].line, found[0].end), (1, 2, (2, 19)));
        assert_eq!(scan(p.screen(), "line 1").len(), 3);
    }
}
