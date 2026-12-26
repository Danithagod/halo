//! vt100 screen → Rune `GridRow`s.
//!
//! The vendored vt100 stamps every row with a revision that changes with its contents and moves
//! with it as it scrolls. [`RowStore`] keys its cache on that, so a sync reads no cells at all for
//! rows that didn't change, and scrolling moves the `Rc<GridRow>`s it already has. Rune then
//! reuses their shaped lines and painted instances, and only new rows cost anything.

use std::rc::Rc;

use rune::{Color, GridRow, Span, TextStyle};
use vt100::{Cell, Color as VtColor, Screen};

use crate::terminal::art;
use crate::terminal::find::FindRowPaint;
use crate::terminal::links::{self, LinkSpan};
use crate::theme::{self, TermColors};

/// A cell selection, anchored and focused as `(line, col)`. Lines count from the first one ever
/// written, so it stays with its text while that scrolls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub anchor: (usize, u16),
    pub focus: (usize, u16),
    /// Made by a double click, so that a single cell is something.
    pub word: bool,
}

impl Selection {
    /// `(start, end)` in reading order, both inclusive.
    pub fn ordered(self) -> ((usize, u16), (usize, u16)) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    pub fn is_empty(self) -> bool {
        self.anchor == self.focus && !self.word
    }

    /// Inclusive column range selected on `row`, or `None` when the row is outside the selection.
    pub fn row_cols(self, row: usize, cols: u16) -> Option<(u16, u16)> {
        if cols == 0 || self.is_empty() {
            return None;
        }
        let (start, end) = self.ordered();
        if row < start.0 || row > end.0 {
            return None;
        }
        let c0 = if row == start.0 { start.1 } else { 0 };
        let c1 = if row == end.0 { end.1 } else { cols - 1 };
        let c1 = c1.min(cols - 1);
        (c0 <= c1).then_some((c0, c1))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedColors {
    pub fg: Color,
    /// `None` means the default terminal background (the pane's own fill shows through).
    pub bg: Option<Color>,
}

/// Map a cell's VT attributes to colors: ANSI bright on bold, inverse swap, dim fade.
pub fn resolve_colors(cell: &Cell, colors: &TermColors) -> ResolvedColors {
    let mut fg = match cell.fgcolor() {
        VtColor::Default => colors.fg,
        VtColor::Idx(i) if cell.bold() && i < 8 => colors.indexed[usize::from(i) + 8],
        VtColor::Idx(i) => colors.indexed[usize::from(i)],
        VtColor::Rgb(r, g, b) => theme::srgb(r, g, b),
    };
    let mut bg = match cell.bgcolor() {
        VtColor::Default => None,
        VtColor::Idx(i) => Some(colors.indexed[usize::from(i)]),
        VtColor::Rgb(r, g, b) => Some(theme::srgb(r, g, b)),
    };
    if cell.inverse() {
        let old_fg = fg;
        fg = bg.unwrap_or(colors.bg);
        bg = Some(old_fg);
    }
    if cell.dim() {
        fg = Color {
            a: fg.a * 0.55,
            ..fg
        };
    }
    ResolvedColors { fg, bg }
}

/// Characters shaped inline with the row's text. Anything else is pinned to its column, so a
/// fallback font's advance can't push the rest of the row off the grid.
fn inline_safe(ch: char) -> bool {
    ch.is_ascii_graphic() || ch == ' ' || ('\u{00A0}'..='\u{024F}').contains(&ch)
}

struct Pinned {
    col: u16,
    width: u16,
    text: String,
    style: TextStyle,
    fg: Color,
    underline: bool,
}

/// How a row is drawn beyond its cells.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowPaint {
    /// Inclusive column range under the selection.
    pub selected: Option<(u16, u16)>,
    /// Find matches, painted over the selection.
    pub find: Option<FindRowPaint>,
}

/// Build one `GridRow` from a row's cells. `cell_w` is the width of a cell in points, which
/// vector art is drawn to; the height is the style's line height.
pub fn build_row(
    cells: &[Cell],
    wrapped: bool,
    cols: u16,
    base: TextStyle,
    cell_w: f32,
    paint: &RowPaint,
) -> GridRow {
    let palette = theme::term();
    let cell_h = base.line_px();
    let mut text = String::with_capacity(usize::from(cols) + 4);
    let mut spans: Vec<Span> = Vec::new();
    let mut pinned: Vec<Pinned> = Vec::new();
    let mut fills: Vec<(u16, u16, Color)> = Vec::new();
    let mut open_fill: Option<(u16, Color)> = None;
    let mut painter: Option<art::Painter> = None;
    // Neighbouring cells nearly always share a style, so colors are resolved once per run.
    let mut last: Option<(&Cell, ResolvedColors)> = None;

    for (col, cell) in cells.iter().take(usize::from(cols)).enumerate() {
        let col = col as u16;
        // The second half of a wide character looks like the first.
        if cell.is_wide_continuation() {
            text.push(' ');
            continue;
        }
        let colors = match last {
            Some((prev, colors)) if prev.same_style(cell) => colors,
            _ => {
                let colors = resolve_colors(cell, palette);
                if open_fill.map(|(_, c)| c) != colors.bg {
                    if let Some((start, color)) = open_fill.take() {
                        fills.push((start, col, color));
                    }
                    open_fill = colors.bg.map(|bg| (col, bg));
                }
                colors
            }
        };
        last = Some((cell, colors));

        let single = if cell.has_contents() {
            cell.single_char()
        } else {
            Some(' ')
        };
        if let Some(ch) = single
            && !ch.is_ascii()
            && art::supported(ch)
        {
            text.push(' ');
            painter.get_or_insert_default().cell(
                ch,
                f32::from(col) * cell_w,
                cell_w,
                cell_h,
                colors.fg,
            );
            continue;
        }
        let Some(ch) = single.filter(|&ch| !cell.is_wide() && inline_safe(ch)) else {
            // Wide glyphs, combining marks and fallback characters: a placeholder keeps the
            // columns lined up and the glyph is pinned over it.
            text.push(' ');
            pinned.push(Pinned {
                col,
                width: 1 + u16::from(cell.is_wide()),
                text: cell.contents().to_string(),
                style: TextStyle {
                    weight: if cell.bold() { 700.0 } else { 400.0 },
                    italic: cell.italic(),
                    ..base
                },
                fg: colors.fg,
                underline: cell.underline(),
            });
            continue;
        };

        let start = text.len() as u32;
        text.push(ch);
        let end = text.len() as u32;
        let weight = cell.bold().then_some(700.0);
        let italic = cell.italic();
        let underline = cell.underline().then_some(colors.fg);
        if let Some(prev) = spans.last_mut()
            && prev.end == start
            // A space has no ink, so it joins whatever run it follows.
            && ((ch == ' ' && underline.is_none() && prev.underline.is_none())
                || (prev.color == Some(colors.fg)
                    && prev.weight == weight
                    && prev.italic == italic
                    && prev.underline == underline))
        {
            prev.end = end;
        } else {
            spans.push(Span {
                start,
                end,
                color: Some(colors.fg),
                weight,
                italic,
                underline,
                ..Default::default()
            });
        }
    }
    if let Some((start, color)) = open_fill {
        fills.push((start, cells.len().min(usize::from(cols)) as u16, color));
    }

    // Trailing spaces are invisible, so dropping them keeps the shaped line short. Underlined
    // ones are drawn, and stay.
    let inked = spans
        .iter()
        .rev()
        .find(|s| s.underline.is_some())
        .map_or(0, |s| s.end as usize);
    let len = text.trim_end_matches(' ').len().max(inked);
    text.truncate(len);
    spans.retain_mut(|s| {
        s.end = s.end.min(len as u32);
        s.end > s.start
    });

    let mut out = GridRow::new(text, spans, base).wraps(wrapped);
    let wash = |out: GridRow, (start, end): (u16, u16), color| {
        out.fill(start, end.saturating_add(1).min(cols), color)
    };
    for (start, end, color) in fills {
        out = out.fill(start, end, color);
    }
    // Selection paints over background runs, under the text; find matches over the selection.
    if let Some(range) = paint.selected {
        out = wash(out, range, palette.selection);
    }
    if let Some(find) = &paint.find {
        for &range in &find.ranges {
            out = wash(out, range, palette.find);
        }
        if let Some(range) = find.active {
            out = wash(out, range, palette.find_active);
        }
    }
    for p in pinned {
        if p.underline {
            let underline = Span {
                start: 0,
                end: p.text.len() as u32,
                underline: Some(p.fg),
                ..Default::default()
            };
            out = out.cell_rich(p.col, p.width, p.text, vec![underline], p.style, p.fg);
        } else {
            out = out.cell(p.col, p.width, p.text, p.style, p.fg);
        }
    }
    match painter {
        Some(painter) => out.shape(painter.finish()),
        None => out,
    }
}

struct RowEntry {
    /// The vt100 row revision this was built from.
    rev: u64,
    /// Hash of the drawn cells, which outlives a revision when an app repaints the same thing.
    hash: u64,
    paint: RowPaint,
    row: Rc<GridRow>,
    /// Links found in the row's text, with `row` left at 0.
    links: Vec<LinkSpan>,
}

/// Per-pane row cache.
pub struct RowStore {
    entries: Vec<RowEntry>,
    /// The previous sync's rows while a new one picks from them; kept to reuse its allocation.
    old: Vec<Option<RowEntry>>,
    cols: u16,
    rows: u16,
    style: TextStyle,
    cell_w: f32,
    /// Rows built since the store was made, for tests and benchmarks.
    #[cfg(test)]
    pub built: usize,
}

impl Default for RowStore {
    fn default() -> Self {
        Self::new()
    }
}

impl RowStore {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            old: Vec::new(),
            cols: 0,
            rows: 0,
            style: theme::TERM_STYLE,
            cell_w: 0.0,
            #[cfg(test)]
            built: 0,
        }
    }

    /// Drop every row (the font changed under them).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Bring the cache up to date with the screen, the selection with the line at the top of the
    /// view, and find paint (`find` is indexed by visible row). Returns `true` when any visible row changed.
    pub fn sync(
        &mut self,
        screen: &mut Screen,
        style: TextStyle,
        cell_w: f32,
        selection: Option<(Selection, usize)>,
        find: Option<&[FindRowPaint]>,
    ) -> bool {
        let (rows, cols) = screen.size();
        let (rows, cols) = (rows.get(), cols.get());
        if cols != self.cols || style != self.style || cell_w != self.cell_w {
            self.entries.clear();
        }
        let mut changed = self.entries.len() != usize::from(rows);
        (self.rows, self.cols, self.style, self.cell_w) = (rows, cols, style, cell_w);

        self.old.clear();
        self.old.extend(self.entries.drain(..).map(Some));
        // Where the last reused row came from, relative to its new place. While a screen scrolls
        // every row has the same offset, so it's the first place to look.
        let mut shift = 0isize;
        for r in 0..rows {
            let at = usize::from(r);
            let rev = screen.row_revision(r).unwrap_or(0);
            let paint = RowPaint {
                selected: selection.and_then(|(s, top)| s.row_cols(top + at, cols)),
                find: find
                    .and_then(|f| f.get(at))
                    .filter(|f| !f.is_empty())
                    .cloned(),
            };
            let has_rev = |e: &Option<RowEntry>| e.as_ref().is_some_and(|e| e.rev == rev);
            let from = [Some(at), at.checked_add_signed(shift)]
                .into_iter()
                .flatten()
                .find(|&i| self.old.get(i).is_some_and(has_rev))
                .or_else(|| self.old.iter().position(has_rev));
            if let Some(i) = from {
                shift = i as isize - at as isize;
                if let Some(entry) = self.old[i].take_if(|e| e.paint == paint) {
                    changed |= i != at;
                    self.entries.push(entry);
                    continue;
                }
            }
            // The row was written to, but often with what it already held.
            let hash = screen.row_content_hash(r);
            if let Some(mut entry) = self
                .old
                .get_mut(at)
                .and_then(|e| e.take_if(|e| e.hash == hash && e.paint == paint))
            {
                entry.rev = rev;
                self.entries.push(entry);
                continue;
            }
            changed = true;
            #[cfg(test)]
            {
                self.built += 1;
            }
            let cells = screen.row_cells(r);
            let row = build_row(cells, screen.row_wrapped(r), cols, style, cell_w, &paint);
            let links = if links::may_contain_link(row.text()) {
                links::scan_cells(cells, 0)
            } else {
                Vec::new()
            };
            self.entries.push(RowEntry {
                rev,
                hash,
                paint,
                row: Rc::new(row),
                links,
            });
        }
        self.old.clear();
        changed
    }

    /// `Rc` handles for the current rows, top to bottom. Cloning the handles is cheap.
    pub fn handles(&self) -> Vec<Rc<GridRow>> {
        self.entries.iter().map(|e| e.row.clone()).collect()
    }

    /// Links detected in the text of the current rows, in reading order.
    pub fn links(&self) -> Vec<LinkSpan> {
        self.entries
            .iter()
            .enumerate()
            .flat_map(|(row, e)| {
                e.links.iter().map(move |l| LinkSpan {
                    row: row as u16,
                    ..l.clone()
                })
            })
            .collect()
    }

    pub fn cols(&self) -> u16 {
        self.cols
    }

    pub fn rows(&self) -> u16 {
        self.rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU16;

    fn parser(rows: u16, cols: u16, bytes: &[u8]) -> vt100::Parser {
        let mut p = vt100::Parser::new(
            NonZeroU16::new(rows).unwrap(),
            NonZeroU16::new(cols).unwrap(),
            200,
        );
        p.process(bytes);
        p
    }

    const CELL_W: f32 = 8.0;

    fn row_of(screen: &Screen, row: u16) -> GridRow {
        build_row(
            screen.row_cells(row),
            screen.row_wrapped(row),
            screen.size().1.get(),
            theme::TERM_STYLE,
            CELL_W,
            &RowPaint::default(),
        )
    }

    fn sync(
        store: &mut RowStore,
        p: &mut vt100::Parser,
        sel: Option<Selection>,
        find: Option<&[FindRowPaint]>,
    ) -> bool {
        store.sync(
            p.screen_mut(),
            theme::TERM_STYLE,
            CELL_W,
            sel.map(|s| (s, 0)),
            find,
        )
    }

    #[test]
    fn palette_256_mapping() {
        let p = &theme::term().indexed;
        assert_eq!(p[16], theme::srgb(0, 0, 0));
        assert_eq!(p[231], theme::srgb(255, 255, 255));
        assert_eq!(p[232], theme::srgb(8, 8, 8));
        assert_eq!(p[255], theme::srgb(238, 238, 238));
    }

    #[test]
    fn plain_text_spans_and_colors() {
        let p = parser(2, 20, b"AB\x1b[31mCD\x1b[0m EF");
        let row = row_of(p.screen(), 0);
        assert_eq!(row.text().trim_end(), "ABCD EF");
        let spans = row.spans();
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].color, Some(theme::term().fg));
        assert_eq!(spans[1].color, Some(theme::term().indexed[1]));
        assert_eq!(spans[2].color, Some(theme::term().fg));
        assert_eq!((spans[0].start, spans[0].end), (0, 2));
        // The space after CD has no ink, so it doesn't start a run of its own.
        assert_eq!((spans[1].start, spans[1].end), (2, 5));
    }

    #[test]
    fn bold_brightens_and_sets_weight() {
        let p = parser(1, 10, b"\x1b[1;31mX");
        let row = row_of(p.screen(), 0);
        let sp = &row.spans()[0];
        assert_eq!(sp.color, Some(theme::term().indexed[9]));
        assert_eq!(sp.weight, Some(700.0));
    }

    #[test]
    fn dim_italic_underline() {
        let p = parser(1, 20, b"\x1b[2;3;4mZ");
        let row = row_of(p.screen(), 0);
        let sp = &row.spans()[0];
        assert!(sp.italic);
        assert!(sp.underline.is_some());
        let c = sp.color.unwrap();
        assert!((c.a - 0.55).abs() < 1e-5);
    }

    #[test]
    fn background_runs_merge() {
        let p = parser(1, 20, b"\x1b[41mAA\x1b[42mBB\x1b[0mCC");
        let row = row_of(p.screen(), 0);
        assert_eq!(row.fill_count(), 2);
    }

    #[test]
    fn inverse_swaps_fg_and_bg() {
        let p = parser(1, 10, b"\x1b[7mX");
        let row = row_of(p.screen(), 0);
        let sp = &row.spans()[0];
        // Inverse default cell: foreground becomes the default background, background the default fg.
        assert_eq!(sp.color, Some(theme::term().bg));
        assert_eq!(row.fill_count(), 1);
    }

    #[test]
    fn wide_glyphs_are_pinned_on_their_columns() {
        let p = parser(1, 12, "A漢B".as_bytes());
        let row = row_of(p.screen(), 0);
        assert_eq!(row.cell_count(), 1);
        let cell = &row.cells[0];
        assert_eq!((cell.col, cell.width), (1, 2));
        assert_eq!(cell.content.as_str(), "漢");
        assert_eq!(row.text().trim_end(), "A  B");
    }

    #[test]
    fn row_store_reuses_unchanged_rows() {
        let mut p = parser(4, 20, b"one\r\ntwo\r\nthree\r\nfour");
        let mut store = RowStore::new();
        assert!(sync(&mut store, &mut p, None, None));
        let first = store.handles();
        assert_eq!(first.len(), 4);
        // Nothing changed: no rebuilds, identical Rc pointers.
        assert!(!sync(&mut store, &mut p, None, None));
        let again = store.handles();
        for (a, b) in first.iter().zip(&again) {
            assert!(Rc::ptr_eq(a, b));
        }
        // Change only row 2 ("two" → "TWO").
        p.process(b"\x1b[2;1H\x1b[2KTWO");
        assert!(sync(&mut store, &mut p, None, None));
        let after = store.handles();
        assert!(Rc::ptr_eq(&first[0], &after[0]));
        assert!(!Rc::ptr_eq(&first[1], &after[1]));
        assert!(Rc::ptr_eq(&first[2], &after[2]));
        assert!(Rc::ptr_eq(&first[3], &after[3]));
        assert_eq!(after[1].text().trim_end(), "TWO");
    }

    #[test]
    fn selection_row_ranges_cover_first_middle_last() {
        let sel = Selection {
            anchor: (2, 3),
            focus: (0, 5),
            word: false,
        };
        assert_eq!(sel.ordered(), ((0, 5), (2, 3)));
        assert_eq!(sel.row_cols(0, 10), Some((5, 9)));
        assert_eq!(sel.row_cols(1, 10), Some((0, 9)));
        assert_eq!(sel.row_cols(2, 10), Some((0, 3)));
        assert_eq!(sel.row_cols(3, 10), None);
        let same = Selection {
            anchor: (1, 2),
            focus: (1, 4),
            word: false,
        };
        assert_eq!(same.row_cols(1, 10), Some((2, 4)));
        assert_eq!(same.row_cols(0, 10), None);
        assert!(
            Selection {
                anchor: (1, 1),
                focus: (1, 1),
                word: false,
            }
            .is_empty()
        );
    }

    #[test]
    fn selection_rebuilds_only_selected_rows() {
        let mut p = parser(4, 20, b"one\r\ntwo\r\nthree\r\nfour");
        let mut store = RowStore::new();
        assert!(sync(&mut store, &mut p, None, None));
        let base = store.handles();
        let sel = Selection {
            anchor: (1, 0),
            focus: (2, 2),
            word: false,
        };
        assert!(sync(&mut store, &mut p, Some(sel), None));
        let after = store.handles();
        assert!(Rc::ptr_eq(&base[0], &after[0]));
        assert!(!Rc::ptr_eq(&base[1], &after[1]));
        assert!(!Rc::ptr_eq(&base[2], &after[2]));
        assert!(Rc::ptr_eq(&base[3], &after[3]));
        assert!(after[1].fill_count() >= 1);
        assert!(after[2].fill_count() >= 1);
        // The same selection is a cache hit.
        assert!(!sync(&mut store, &mut p, Some(sel), None));
    }

    #[test]
    fn vector_art_is_drawn_by_its_row_and_blanked_in_the_text() {
        let p = parser(2, 12, "┌─┐ ╬ ⠋\r\nabc 123".as_bytes());
        // The vt100 screen keeps the real characters (copy/find/selection read them from here).
        assert!(
            p.screen()
                .rows(0, 12)
                .next()
                .unwrap()
                .starts_with("┌─┐ ╬ ⠋")
        );
        // The font never draws underneath the row's own shape.
        let row = row_of(p.screen(), 0);
        assert_eq!(row.text(), "");
        assert_eq!(row.cell_count(), 0);
        assert!(row.overlay_shape().is_some());
        // Text without art carries no shape.
        assert!(row_of(p.screen(), 1).overlay_shape().is_none());
    }

    #[test]
    fn scrolling_builds_only_the_new_rows() {
        let mut p = parser(10, 20, b"");
        for n in 0..10 {
            p.process(format!("\r\nline {n}").as_bytes());
        }
        let mut store = RowStore::new();
        sync(&mut store, &mut p, None, None);
        let before = store.handles();
        let built = store.built;
        p.process(b"\r\nnext\r\nlast");
        assert!(sync(&mut store, &mut p, None, None));
        let after = store.handles();
        assert_eq!(store.built, built + 2);
        for r in 0..8 {
            assert!(Rc::ptr_eq(&before[r + 2], &after[r]));
        }
        // Scrolling back brings the old rows in at the top and moves the rest down.
        p.screen_mut().set_scrollback(1);
        assert!(sync(&mut store, &mut p, None, None));
        assert_eq!(store.built, built + 3);
        assert!(Rc::ptr_eq(&after[0], &store.handles()[1]));
    }

    #[test]
    fn repainting_the_same_text_keeps_the_rows() {
        let mut p = parser(3, 20, b"\x1b[32mone\x1b[0m\r\ntwo\r\nthree");
        let mut store = RowStore::new();
        sync(&mut store, &mut p, None, None);
        let built = store.built;
        p.process(b"\x1b[H\x1b[2J\x1b[32mone\x1b[0m\r\ntwo\r\nthree");
        assert!(!sync(&mut store, &mut p, None, None));
        assert_eq!(store.built, built);
        // The same text in another color is a different row.
        p.process(b"\x1b[H\x1b[33mone");
        assert!(sync(&mut store, &mut p, None, None));
        assert_eq!(store.built, built + 1);
    }

    /// Whatever is written, an incremental sync must match rows built from scratch.
    #[test]
    fn incremental_sync_matches_a_fresh_build() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut rng = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let mut p = parser(12, 24, b"");
        let mut store = RowStore::new();
        for step in 0..4000 {
            let (a, b) = (1 + rng(12), 1 + rng(24));
            let bytes = match rng(18) {
                0 => format!("\x1b[{a};{b}H"),
                1 => "\r\n".into(),
                2 => format!("\x1b[{}L", 1 + rng(3)),
                3 => format!("\x1b[{}M", 1 + rng(3)),
                4 => format!("\x1b[{}@", 1 + rng(4)),
                5 => format!("\x1b[{}P", 1 + rng(4)),
                6 => format!("\x1b[{}X", 1 + rng(9)),
                7 => format!("\x1b[{}K", rng(3)),
                8 => format!("\x1b[{}J", rng(3)),
                9 => format!("\x1b[{};{}r", 1 + rng(5), 7 + rng(6)),
                10 => format!("\x1b[{}S", 1 + rng(3)),
                11 => format!("\x1b[{}T", 1 + rng(3)),
                12 => format!("\x1b[3{}m", rng(8)),
                13 => "漢字".into(),
                14 => "e\u{301}─┐".into(),
                15 => if rng(2) == 0 {
                    "\x1b[?1049h"
                } else {
                    "\x1b[?1049l"
                }
                .into(),
                16 => "a long line of text that wraps past the edge".into(),
                _ => format!("w{}", rng(1000)),
            };
            p.process(bytes.as_bytes());
            if rng(25) == 0 {
                let back = rng(30) as usize;
                p.screen_mut().set_scrollback(back);
            }
            if rng(200) == 0 {
                let size = |n: u64| NonZeroU16::new(n as u16).unwrap();
                p.screen_mut()
                    .set_size(size(4 + rng(12)), size(10 + rng(30)));
            }
            sync(&mut store, &mut p, None, None);
            for (r, got) in store.handles().iter().enumerate() {
                let want = row_of(p.screen(), r as u16);
                assert_eq!(got.text(), want.text(), "step {step} row {r}");
                assert_eq!(got.spans(), want.spans(), "step {step} row {r}");
                assert_eq!(got.cell_count(), want.cell_count(), "step {step} row {r}");
                assert_eq!(got.is_wrapped(), want.is_wrapped(), "step {step} row {r}");
            }
        }
    }

    #[test]
    fn find_paint_highlights_and_rebuilds_only_affected_rows() {
        let mut p = parser(4, 20, b"one halo\r\ntwo\r\nhalo halo\r\nfour");
        let mut store = RowStore::new();
        assert!(sync(&mut store, &mut p, None, None));
        let base = store.handles();
        let mut paint = vec![FindRowPaint::default(); 4];
        paint[0] = FindRowPaint {
            ranges: vec![(4, 7)],
            active: Some((4, 7)),
        };
        paint[2] = FindRowPaint {
            ranges: vec![(0, 3), (5, 8)],
            active: None,
        };
        assert!(sync(&mut store, &mut p, None, Some(&paint)));
        let after = store.handles();
        // Rows without matches keep their Rc; matched rows are rebuilt with washes.
        assert!(Rc::ptr_eq(&base[1], &after[1]));
        assert!(Rc::ptr_eq(&base[3], &after[3]));
        assert!(!Rc::ptr_eq(&base[0], &after[0]));
        assert!(!Rc::ptr_eq(&base[2], &after[2]));
        assert_eq!(after[0].fill_count(), 2); // match wash + active wash
        assert_eq!(after[2].fill_count(), 2); // two match washes
        // Same paint is a cache hit.
        assert!(!sync(&mut store, &mut p, None, Some(&paint)));
        // Moving the active match rebuilds only the two rows involved.
        paint[0].active = None;
        paint[2].active = Some((0, 3));
        assert!(sync(&mut store, &mut p, None, Some(&paint)));
        let moved = store.handles();
        assert!(!Rc::ptr_eq(&after[0], &moved[0]));
        assert!(!Rc::ptr_eq(&after[2], &moved[2]));
        assert!(Rc::ptr_eq(&after[1], &moved[1]));
        assert!(Rc::ptr_eq(&after[3], &moved[3]));
    }

    #[test]
    fn a_wide_character_is_colored_whole() {
        let p = parser(1, 10, "\x1b[41m漢字\x1b[0m".as_bytes());
        assert_eq!(row_of(p.screen(), 0).fill_count(), 1);
    }
}
