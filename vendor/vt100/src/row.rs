use crate::term::BufWrite as _;
use alloc::{string::String, vec::Vec};

#[derive(Clone, Debug)]
pub struct Row {
    cells: Vec<crate::Cell>,
    wrapped: bool,
    /// Halo patch: identifies this row's exact contents, or 0 when they have
    /// changed since [`Self::revision`] last stamped them.
    rev: u64,
    /// Halo patch: the rows this one stands in for while they are folded.
    pub(crate) folded: Option<alloc::boxed::Box<Vec<Row>>>,
}

/// Halo patch: source of row revisions, unique across every screen.
static NEXT_REV: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(1);

impl Row {
    pub fn new(cols: u16) -> Self {
        Self {
            cells: vec![crate::Cell::new(); usize::from(cols)],
            wrapped: false,
            rev: 0,
            folded: None,
        }
    }

    /// Halo patch: a dim line of text that stands in for `rows`.
    pub fn fold(label: &str, cols: u16, rows: Vec<Self>) -> Self {
        let mut attrs = crate::attrs::Attrs::default();
        attrs.set_dim();
        let mut row = Self::new(cols);
        for (cell, c) in row.cells.iter_mut().zip(label.chars()) {
            cell.set(c, attrs);
        }
        row.folded = Some(alloc::boxed::Box::new(rows));
        row
    }

    /// Halo patch: a number that changes whenever the row's contents do. Two
    /// rows with the same revision hold the same cells.
    pub fn revision(&mut self) -> u64 {
        if self.rev == 0 {
            self.rev = NEXT_REV
                .fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        }
        self.rev
    }

    /// Halo patch: a hash of the row's drawn contents, equal for rows that
    /// look the same even when their revisions differ.
    pub fn content_hash(&self) -> u64 {
        self.cells
            .iter()
            .fold(0x51_7CC1_B727_220A ^ u64::from(self.wrapped), |h, c| {
                c.fold_hash(h)
            })
    }

    /// Halo patch: how many cells hold text, counting blanks between them.
    pub fn used(&self) -> usize {
        self.cells
            .iter()
            .rposition(|c| c.has_contents() || c.is_wide_continuation())
            .map_or(0, |i| i + 1)
    }

    /// Halo patch: the row's cells. A row in scrollback may be shorter than
    /// the screen; the missing cells are blank.
    pub fn as_slice(&self) -> &[crate::Cell] {
        &self.cells
    }

    fn cols(&self) -> u16 {
        self.cells
            .len()
            .try_into()
            // we limit the number of cols to a u16 (see Size)
            .unwrap_or(u16::MAX)
    }

    /// Halo patch: cells that were next to each other no longer are at `at`.
    /// Half a wide character on either side of it is cleared, so that every
    /// wide cell has its second half after it, and no second half is alone.
    fn mend(&mut self, at: usize) {
        let left = at.checked_sub(1).filter(|i| {
            self.cells.get(*i).is_some_and(crate::Cell::is_wide)
        });
        let right = Some(at).filter(|i| {
            self.cells
                .get(*i)
                .is_some_and(crate::Cell::is_wide_continuation)
        });
        if left.is_some() != right.is_some() {
            if let Some(cell) =
                left.or(right).and_then(|i| self.cells.get_mut(i))
            {
                cell.clear(*cell.attrs());
            }
        }
    }

    pub fn clear(&mut self, attrs: crate::attrs::Attrs) {
        self.rev = 0;
        for cell in &mut self.cells {
            cell.clear(attrs);
        }
        self.wrapped = false;
    }

    pub fn reset(&mut self) {
        self.rev = 0;
        self.cells.fill(crate::Cell::new());
        self.wrapped = false;
    }

    pub fn cell_slice(&self) -> &[crate::Cell] {
        &self.cells
    }

    fn cells(&self) -> impl Iterator<Item = &crate::Cell> {
        self.cells.iter()
    }

    pub fn get(&self, col: u16) -> Option<&crate::Cell> {
        self.cells.get(usize::from(col))
    }

    pub fn get_mut(&mut self, col: u16) -> Option<&mut crate::Cell> {
        self.rev = 0;
        self.cells.get_mut(usize::from(col))
    }

    /// Inserts empty cells without changing the size of the row.
    ///
    /// Cells at the end are dropped.
    pub fn insert(&mut self, i: u16, count: u16) {
        self.rev = 0;
        let count = usize::from(count).min(self.cells.len() - usize::from(i));
        if count == 0 {
            // Always "truncate", even when `count` is 0. However, because we
            // didn't actually insert any cells, we don't need to follow the
            // whole truncation procedure in `Self::set_truncated`; we can just
            // clear the `wrapped` flag.
            self.wrapped = false;
            return;
        }

        let is_wide_continuation = self.get_mut(i).is_some_and(|cell| {
            let is_wc = cell.is_wide_continuation();
            if is_wc {
                cell.set_wide_continuation(false);
            }
            is_wc
        });

        let slice = &mut self.cells[usize::from(i)..];
        slice.rotate_right(count);
        slice[..count].fill(crate::Cell::new());
        if is_wide_continuation {
            if let Some(cell) = self.get_mut(i) {
                cell.set_wide_continuation(true);
            }
        }
        self.mend(usize::from(i));
        self.mend(usize::from(i) + count);
        self.set_truncated();
    }

    /// Removes cells without changing the size of the row.
    ///
    /// Empty cells are added to the end.
    pub fn remove(&mut self, range: core::ops::Range<u16>) {
        self.rev = 0;
        self.wrapped = false;
        if range.start >= range.end {
            return;
        }

        self.clear_wide(range.start);
        let last = range.end - 1;
        if last != range.start {
            self.clear_wide(last);
        }

        let count = usize::from(range.end - range.start);
        let slice = &mut self.cells[usize::from(range.start)..];
        slice[..count].fill(crate::Cell::new());
        slice.rotate_left(count);
        self.mend(range.start.into());
    }

    pub fn erase(&mut self, i: u16, attrs: crate::attrs::Attrs) {
        self.rev = 0;
        let wide = self.cells[usize::from(i)].is_wide();
        self.clear_wide(i);
        self.cells[usize::from(i)].clear(attrs);
        // `wide` is captured pre-erase on purpose: a 2-wide char occupies the
        // logical last column at cols() - 2. saturating_sub guards the
        // degenerate case of an orphaned wide cell in a one-column row, where
        // cols() - 2 would underflow.
        if i == self.cols().saturating_sub(if wide { 2 } else { 1 }) {
            self.wrapped = false;
        }
    }

    pub fn truncate(&mut self, len: u16) {
        self.rev = 0;
        self.cells.truncate(usize::from(len));
        self.set_truncated();
    }

    fn set_truncated(&mut self) {
        self.wrapped = false;
        self.mend(self.cells.len());
    }

    fn grow_unchecked(&mut self, len: u16, cell: crate::Cell) {
        self.rev = 0;
        debug_assert!(self.cells.len() < usize::from(len));
        self.cells.resize(len.into(), cell);
        self.wrapped = false;
    }

    /// Like [`Self::resize`], but never decreases the size of the row.
    pub fn grow(&mut self, len: u16, cell: crate::Cell) {
        if self.cells.len() < usize::from(len) {
            self.grow_unchecked(len, cell);
        }
    }

    pub fn resize(&mut self, len: u16, cell: crate::Cell) {
        match usize::from(len).cmp(&self.cells.len()) {
            core::cmp::Ordering::Equal => {}
            core::cmp::Ordering::Less => {
                self.truncate(len);
            }
            core::cmp::Ordering::Greater => {
                self.grow_unchecked(len, cell);
            }
        }
    }

    /// Trims trailing blank cells from the row.
    pub fn trim(&mut self) {
        let excess = self
            .cells
            .iter()
            .rev()
            .take_while(|c| **c == crate::cell::Cell::DEFAULT)
            .count();
        self.cells.truncate(self.cells.len() - excess);
        self.cells.shrink_to_fit();
    }

    pub fn wrap(&mut self, wrap: bool) {
        if self.wrapped != wrap {
            self.rev = 0;
        }
        self.wrapped = wrap;
    }

    pub fn wrapped(&self) -> bool {
        self.wrapped
    }

    /// Clear the other half of the wide character at `col`.
    pub fn clear_wide(&mut self, col: u16) {
        self.rev = 0;
        let col = usize::from(col);
        let other = match self.cells.get(col) {
            Some(cell) if cell.is_wide() => Some(col + 1),
            Some(cell) if cell.is_wide_continuation() => col.checked_sub(1),
            _ => None,
        };
        if let Some(cell) = other.and_then(|i| self.cells.get_mut(i)) {
            cell.clear(*cell.attrs());
        }
    }

    pub fn write_contents(
        &self,
        contents: &mut String,
        start: u16,
        width: u16,
        wrapping: bool,
    ) {
        let mut prev_was_wide = false;

        let mut prev_col = start;
        for (col, cell) in self
            .cells()
            .enumerate()
            .skip(usize::from(start))
            .take(usize::from(width))
        {
            if prev_was_wide {
                prev_was_wide = false;
                continue;
            }
            prev_was_wide = cell.is_wide();

            // we limit the number of cols to a u16 (see Size)
            let col: u16 = col.try_into().unwrap_or(u16::MAX);
            if cell.has_contents() {
                for _ in 0..(col - prev_col) {
                    contents.push(' ');
                }
                prev_col += col - prev_col;

                contents.push_str(cell.contents());
                prev_col += if cell.is_wide() { 2 } else { 1 };
            }
        }
        if prev_col == start && wrapping {
            contents.push('\n');
        }
    }

    pub fn write_contents_formatted(
        &self,
        contents: &mut String,
        start: u16,
        width: u16,
        row: u16,
        wrapping: bool,
        prev_pos: Option<crate::grid::Pos>,
        prev_attrs: Option<crate::attrs::Attrs>,
    ) -> (crate::grid::Pos, crate::attrs::Attrs) {
        let mut prev_was_wide = false;

        let mut prev_pos = prev_pos.unwrap_or_else(|| {
            if wrapping {
                crate::grid::Pos {
                    row: row - 1,
                    col: self.cols(),
                }
            } else {
                crate::grid::Pos { row, col: start }
            }
        });
        let mut prev_attrs = prev_attrs.unwrap_or_default();

        let first_cell = &self.cells[usize::from(start)];
        if wrapping && first_cell == &crate::cell::Cell::DEFAULT {
            let default_attrs = crate::cell::Cell::DEFAULT.attrs();
            if prev_attrs != *default_attrs {
                default_attrs.write_escape_code_diff(contents, &prev_attrs);
                prev_attrs = *default_attrs;
            }
            contents.push(' ');
            crate::term::Backspace.write_buf(contents);
            crate::term::EraseChar::new(1).write_buf(contents);
            prev_pos = crate::grid::Pos { row, col: 0 };
        }

        let mut erase: Option<(u16, &crate::attrs::Attrs)> = None;
        for (col, cell) in self
            .cells()
            .enumerate()
            .skip(usize::from(start))
            .take(usize::from(width))
        {
            if prev_was_wide {
                prev_was_wide = false;
                continue;
            }
            prev_was_wide = cell.is_wide();

            // we limit the number of cols to a u16 (see Size)
            let col: u16 = col.try_into().unwrap_or(u16::MAX);
            let pos = crate::grid::Pos { row, col };

            if let Some((prev_col, attrs)) = erase {
                if cell.has_contents() || cell.attrs() != attrs {
                    let new_pos = crate::grid::Pos { row, col: prev_col };
                    if wrapping
                        && prev_pos.row + 1 == new_pos.row
                        && prev_pos.col >= self.cols()
                    {
                        if new_pos.col > 0 {
                            contents.push_str(
                                &" ".repeat(usize::from(new_pos.col)),
                            );
                        } else {
                            contents.push(' ');
                            crate::term::Backspace.write_buf(contents);
                        }
                    } else {
                        crate::term::MoveFromTo::new(prev_pos, new_pos)
                            .write_buf(contents);
                    }
                    prev_pos = new_pos;
                    if &prev_attrs != attrs {
                        attrs.write_escape_code_diff(contents, &prev_attrs);
                        prev_attrs = *attrs;
                    }
                    crate::term::EraseChar::new(pos.col - prev_col)
                        .write_buf(contents);
                    erase = None;
                }
            }

            if *cell != crate::cell::Cell::DEFAULT {
                let attrs = cell.attrs();
                if cell.has_contents() {
                    if pos != prev_pos {
                        if !wrapping
                            || prev_pos.row + 1 != pos.row
                            || prev_pos.col
                                < self.cols() - u16::from(cell.is_wide())
                            || pos.col != 0
                        {
                            crate::term::MoveFromTo::new(prev_pos, pos)
                                .write_buf(contents);
                        }
                        prev_pos = pos;
                    }

                    if &prev_attrs != attrs {
                        attrs.write_escape_code_diff(contents, &prev_attrs);
                        prev_attrs = *attrs;
                    }

                    prev_pos.col += if cell.is_wide() { 2 } else { 1 };
                    let cell_contents = cell.contents();
                    contents.push_str(cell_contents);
                } else if erase.is_none() {
                    erase = Some((pos.col, attrs));
                }
            }
        }
        if let Some((prev_col, attrs)) = erase {
            let new_pos = crate::grid::Pos { row, col: prev_col };
            if wrapping
                && prev_pos.row + 1 == new_pos.row
                && prev_pos.col >= self.cols()
            {
                if new_pos.col > 0 {
                    contents.push_str(&" ".repeat(usize::from(new_pos.col)));
                } else {
                    contents.push(' ');
                    crate::term::Backspace.write_buf(contents);
                }
            } else {
                crate::term::MoveFromTo::new(prev_pos, new_pos)
                    .write_buf(contents);
            }
            prev_pos = new_pos;
            if &prev_attrs != attrs {
                attrs.write_escape_code_diff(contents, &prev_attrs);
                prev_attrs = *attrs;
            }
            crate::term::ClearRowForward.write_buf(contents);
        }

        (prev_pos, prev_attrs)
    }

    /// Halo patch: whether printing `next` right after this row wraps at the
    /// same place.
    pub fn runs_into(&self, next: &Self) -> bool {
        let blank = &crate::cell::Cell::DEFAULT;
        let Some(first) = next.cells.first().filter(|c| c.has_contents())
        else {
            return false;
        };
        let cols = self.cells.len();
        let used = self.cells.iter().rposition(|c| c != blank);
        let used = used.map_or(0, |i| i + 1);
        self.wrapped && (used == cols || (used + 1 == cols && first.is_wide()))
    }

    /// Halo patch: write the row for a blank one with the cursor at its
    /// start. `runs_on` leaves the cursor waiting to wrap after the last
    /// cell. `current` is what the drawing attributes are, before and after.
    pub fn write_replay(
        &self,
        out: &mut String,
        current: &mut crate::attrs::Attrs,
        runs_on: bool,
    ) {
        use core::fmt::Write as _;
        let mut cells = self.cells.iter().enumerate().peekable();
        while let Some((_, cell)) = cells.next() {
            if cell.is_wide_continuation() {
                continue;
            }
            let attrs = *cell.attrs();
            if cell.has_contents() {
                attrs.write_escape_code_diff(out, current);
                *current = attrs;
                out.push_str(cell.contents());
                continue;
            }
            let mut n = 1;
            while cells
                .next_if(|(_, c)| {
                    !c.has_contents()
                        && !c.is_wide_continuation()
                        && *c.attrs() == attrs
                })
                .is_some()
            {
                n += 1;
            }
            let at_end = cells.peek().is_none();
            let blank = attrs == crate::attrs::Attrs::default();
            if blank && at_end {
                return;
            }
            // Writing to a `String` cannot fail.
            if !blank {
                attrs.write_escape_code_diff(out, current);
                *current = attrs;
                if at_end && runs_on {
                    out.extend(core::iter::repeat_n(' ', n));
                    return;
                }
                let _ = write!(out, "\x1b[{n}X");
            }
            if !at_end {
                let _ = write!(out, "\x1b[{n}C");
            }
        }
    }

    pub fn write_contents_formatted_basic(
        &self,
        writer: &mut impl alloc::fmt::Write,
        current_attrs: &mut crate::attrs::Attrs,
    ) -> alloc::fmt::Result {
        let mut prev_was_wide = false;
        let mut num_empty = 0;

        for cell in self.cells() {
            if core::mem::take(&mut prev_was_wide) {
                continue;
            }
            prev_was_wide = cell.is_wide();

            if *cell == crate::cell::Cell::DEFAULT {
                num_empty += 1;
                continue;
            }

            for _ in 0..core::mem::take(&mut num_empty) {
                writer.write_char(' ')?;
            }

            let new_attrs = *cell.attrs();
            new_attrs.write_escape_code_diff_fmt(writer, current_attrs)?;
            *current_attrs = new_attrs;
            if cell.has_contents() {
                writer.write_str(cell.contents())?;
            } else {
                writer.write_char(' ')?;
            }
        }
        Ok(())
    }

    // while it's true that most of the logic in this is identical to
    // write_contents_formatted, i can't figure out how to break out the
    // common parts without making things noticeably slower.
    pub fn write_contents_diff(
        &self,
        contents: &mut String,
        prev: &Self,
        start: u16,
        width: u16,
        row: u16,
        wrapping: bool,
        prev_wrapping: bool,
        mut prev_pos: crate::grid::Pos,
        mut prev_attrs: crate::attrs::Attrs,
    ) -> (crate::grid::Pos, crate::attrs::Attrs) {
        let mut prev_was_wide = false;

        let first_cell = &self.cells[usize::from(start)];
        let prev_first_cell = &prev.cells[usize::from(start)];
        if wrapping
            && !prev_wrapping
            && first_cell == prev_first_cell
            && prev_pos.row + 1 == row
            && prev_pos.col
                >= self.cols() - u16::from(prev_first_cell.is_wide())
        {
            let first_cell_attrs = first_cell.attrs();
            if &prev_attrs != first_cell_attrs {
                first_cell_attrs
                    .write_escape_code_diff(contents, &prev_attrs);
                prev_attrs = *first_cell_attrs;
            }
            let mut cell_contents = prev_first_cell.contents();
            let need_erase = if cell_contents.is_empty() {
                cell_contents = " ";
                true
            } else {
                false
            };
            contents.push_str(cell_contents);
            crate::term::Backspace.write_buf(contents);
            if prev_first_cell.is_wide() {
                crate::term::Backspace.write_buf(contents);
            }
            if need_erase {
                crate::term::EraseChar::new(1).write_buf(contents);
            }
            prev_pos = crate::grid::Pos { row, col: 0 };
        }

        let mut erase: Option<(u16, &crate::attrs::Attrs)> = None;
        for (col, (cell, prev_cell)) in self
            .cells()
            .zip(prev.cells())
            .enumerate()
            .skip(usize::from(start))
            .take(usize::from(width))
        {
            if prev_was_wide {
                prev_was_wide = false;
                continue;
            }
            prev_was_wide = cell.is_wide();

            // we limit the number of cols to a u16 (see Size)
            let col: u16 = col.try_into().unwrap_or(u16::MAX);
            let pos = crate::grid::Pos { row, col };

            if let Some((prev_col, attrs)) = erase {
                if cell.has_contents() || cell.attrs() != attrs {
                    let new_pos = crate::grid::Pos { row, col: prev_col };
                    if wrapping
                        && prev_pos.row + 1 == new_pos.row
                        && prev_pos.col >= self.cols()
                    {
                        if new_pos.col > 0 {
                            contents.push_str(
                                &" ".repeat(usize::from(new_pos.col)),
                            );
                        } else {
                            contents.push(' ');
                            crate::term::Backspace.write_buf(contents);
                        }
                    } else {
                        crate::term::MoveFromTo::new(prev_pos, new_pos)
                            .write_buf(contents);
                    }
                    prev_pos = new_pos;
                    if &prev_attrs != attrs {
                        attrs.write_escape_code_diff(contents, &prev_attrs);
                        prev_attrs = *attrs;
                    }
                    crate::term::EraseChar::new(pos.col - prev_col)
                        .write_buf(contents);
                    erase = None;
                }
            }

            if cell != prev_cell {
                let attrs = cell.attrs();
                if cell.has_contents() {
                    if pos != prev_pos {
                        if !wrapping
                            || prev_pos.row + 1 != pos.row
                            || prev_pos.col
                                < self.cols() - u16::from(cell.is_wide())
                            || pos.col != 0
                        {
                            crate::term::MoveFromTo::new(prev_pos, pos)
                                .write_buf(contents);
                        }
                        prev_pos = pos;
                    }

                    if &prev_attrs != attrs {
                        attrs.write_escape_code_diff(contents, &prev_attrs);
                        prev_attrs = *attrs;
                    }

                    prev_pos.col += if cell.is_wide() { 2 } else { 1 };
                    contents.push_str(cell.contents());
                } else if erase.is_none() {
                    erase = Some((pos.col, attrs));
                }
            }
        }
        if let Some((prev_col, attrs)) = erase {
            let new_pos = crate::grid::Pos { row, col: prev_col };
            if wrapping
                && prev_pos.row + 1 == new_pos.row
                && prev_pos.col >= self.cols()
            {
                if new_pos.col > 0 {
                    contents.push_str(&" ".repeat(usize::from(new_pos.col)));
                } else {
                    contents.push(' ');
                    crate::term::Backspace.write_buf(contents);
                }
            } else {
                crate::term::MoveFromTo::new(prev_pos, new_pos)
                    .write_buf(contents);
            }
            prev_pos = new_pos;
            if &prev_attrs != attrs {
                attrs.write_escape_code_diff(contents, &prev_attrs);
                prev_attrs = *attrs;
            }
            crate::term::ClearRowForward.write_buf(contents);
        }

        // if this row is going from wrapped to not wrapped, we need to erase
        // and redraw the last character to break wrapping. if this row is
        // wrapped, we need to redraw the last character without erasing it to
        // position the cursor after the end of the line correctly so that
        // drawing the next line can just start writing and be wrapped.
        if (!self.wrapped && prev.wrapped) || (!prev.wrapped && self.wrapped)
        {
            let end_pos = if self.cells[usize::from(self.cols() - 1)]
                .is_wide_continuation()
            {
                crate::grid::Pos {
                    row,
                    col: self.cols() - 2,
                }
            } else {
                crate::grid::Pos {
                    row,
                    col: self.cols() - 1,
                }
            };
            crate::term::MoveFromTo::new(prev_pos, end_pos)
                .write_buf(contents);
            prev_pos = end_pos;
            if !self.wrapped {
                crate::term::EraseChar::new(1).write_buf(contents);
            }
            let end_cell = &self.cells[usize::from(end_pos.col)];
            if end_cell.has_contents() {
                let attrs = end_cell.attrs();
                if &prev_attrs != attrs {
                    attrs.write_escape_code_diff(contents, &prev_attrs);
                    prev_attrs = *attrs;
                }
                contents.push_str(end_cell.contents());
                prev_pos.col += if end_cell.is_wide() { 2 } else { 1 };
            }
        }

        (prev_pos, prev_attrs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // An orphaned wide cell (wide flag set, no continuation) in a
    // one-column row must not make Row::erase underflow when it derives the
    // logical last column as cols() - 2. Covers the Copilot review note on
    // the clear_wide OOB fix: clear_wide itself was hardened, but its caller
    // erase computed cols() - 2 == 1 - 2 from the captured `wide` value.
    #[test]
    fn erase_wide_cell_in_one_column_row_does_not_underflow() {
        let attrs = crate::attrs::Attrs::default();
        let mut row = Row::new(1);
        // A 2-wide char in the only column: a wide cell with no room for a
        // continuation cell.
        row.get_mut(0).unwrap().set('中', attrs);
        assert!(row.get(0).unwrap().is_wide());

        row.erase(0, attrs);

        let cell = row.get(0).unwrap();
        assert!(!cell.is_wide(), "erased cell must no longer be wide");
        assert!(!cell.has_contents(), "erased cell must be empty");
    }
}

/// Halo patch: wrap `rows` again for a screen `cols` wide, joining rows that
/// were wrapped before. `marks` are positions `(row, col)` that move with the
/// text. `moved` gets the new index of every old row. Rows that keep their
/// text keep their cells, so an unwrapped line costs nothing.
pub fn reflow(
    rows: impl IntoIterator<Item = Row>,
    cols: u16,
    marks: &mut [(usize, usize)],
    moved: &mut Vec<usize>,
) -> Vec<Row> {
    let width = usize::from(cols);
    let rows = rows.into_iter();
    let mut out: Vec<Row> = Vec::with_capacity(rows.size_hint().0);
    let old_marks = marks.to_vec();
    // The line being joined: its cells, and where each old row starts in it.
    let mut line: Vec<crate::Cell> = Vec::new();
    let mut starts: Vec<usize> = Vec::new();
    let mut first = 0;

    let mut rows = rows.enumerate().peekable();
    while let Some((i, row)) = rows.next() {
        let used = row.used();
        let last = rows.peek().is_none();
        if starts.is_empty() {
            first = i;
            if (used <= width && !row.wrapped) || row.folded.is_some() {
                for (new, old) in marks.iter_mut().zip(&old_marks) {
                    if old.0 == i {
                        *new = (out.len(), old.1.min(width - 1));
                    }
                }
                moved.push(out.len());
                out.push(row);
                continue;
            }
        }
        starts.push(line.len());
        let ends = !row.wrapped;
        line.extend_from_slice(&row.cells[..used]);
        if !ends && !last {
            continue;
        }

        // Break the joined line, never through a wide character.
        let base = out.len();
        let mut breaks = vec![0];
        let mut at = 0;
        while line.len() - at > width {
            let mut next = at + width;
            if width > 1 && line[next].is_wide_continuation() {
                next -= 1;
            }
            breaks.push(next);
            at = next;
        }
        let place = |offset: usize| {
            let row = breaks.partition_point(|&b| b <= offset) - 1;
            (base + row, (offset - breaks[row]).min(width - 1))
        };
        for (n, &start) in breaks.iter().enumerate() {
            let end = breaks.get(n + 1).copied().unwrap_or(line.len());
            let mut cells = line[start..end].to_vec();
            cells.resize(width, crate::Cell::new());
            let wrapped = n + 1 < breaks.len() || !ends;
            let mut row = Row { cells, wrapped, rev: 0, folded: None };
            // One column has no room for a wide character.
            row.mend(0);
            row.mend(width);
            out.push(row);
        }
        moved.extend(starts.iter().map(|&s| place(s).0));
        for (new, old) in marks.iter_mut().zip(&old_marks) {
            if let Some(&start) =
                old.0.checked_sub(first).and_then(|n| starts.get(n))
            {
                *new = place(start + old.1);
            }
        }
        line.clear();
        starts.clear();
    }
    out
}
