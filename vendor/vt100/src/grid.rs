use crate::term::BufWrite as _;
use alloc::{string::String, vec::Vec};

#[derive(Clone, Debug)]
pub struct Grid {
    size: Size,
    pos: Pos,
    saved_pos: Pos,
    rows: Vec<crate::row::Row>,
    scroll_top: u16,
    scroll_bottom: u16,
    origin_mode: bool,
    saved_origin_mode: bool,
    scrollback: Option<ScrollbackState>,
    /// Halo patch: a taller screen gets blank rows at its bottom and leaves
    /// the scrollback alone, as ConPTY does with its own copy of the screen.
    pub(crate) keep_top: bool,
    /// Halo patch: where the last width change moved each line, counting from
    /// the top of the scrollback. `None` for lines that were dropped.
    pub(crate) moved: Option<Vec<Option<usize>>>,
}

#[derive(Clone, Debug)]
struct ScrollbackState {
    rows: alloc::collections::VecDeque<crate::row::Row>,
    capacity: usize,
    offset: usize,
    /// The number of rows of scrollback there *would* be if the scrollback
    /// capacity were unlimited.
    unbounded_len: usize,
}

#[derive(Clone, Copy, Debug)]
pub enum Scrollback {
    Disabled,
    Enabled { capacity: usize },
}

impl Grid {
    pub fn new(size: Size, scrollback: Scrollback) -> Self {
        let scrollback = match scrollback {
            Scrollback::Disabled => None,
            Scrollback::Enabled { capacity } => Some(ScrollbackState {
                rows: alloc::collections::VecDeque::new(),
                capacity,
                offset: 0,
                unbounded_len: 0,
            }),
        };
        Self {
            size,
            pos: Pos::default(),
            saved_pos: Pos::default(),
            rows: Vec::new(),
            scroll_top: 0,
            scroll_bottom: size.rows() - 1,
            origin_mode: false,
            saved_origin_mode: false,
            scrollback,
            keep_top: false,
            moved: None,
        }
    }

    /// Halo patch: whether this screen has been used.
    pub fn is_allocated(&self) -> bool {
        !self.rows.is_empty()
    }

    pub fn allocate_rows(&mut self) {
        if self.rows.is_empty() {
            self.rows.resize_with(usize::from(self.size.rows()), || {
                crate::row::Row::new(self.size.cols())
            });
        }
    }

    pub fn clear(&mut self) {
        self.pos = Pos::default();
        self.saved_pos = Pos::default();
        for row in self.drawing_rows_mut() {
            row.reset();
        }
        self.scroll_top = 0;
        self.scroll_bottom = self.size.rows() - 1;
        self.origin_mode = false;
        self.saved_origin_mode = false;
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn set_size<F>(&mut self, size: Size, on_row: F)
    where
        F: FnMut(&crate::row::Row),
    {
        if size == self.size {
            return;
        }

        // xterm always resets the scroll region and scrollback offset when the
        // screen is resized.
        self.scroll_top = 0;
        self.scroll_bottom = self.size.rows() - 1;
        if let Some(scrollback) = &mut self.scrollback {
            scrollback.offset = 0;
        }

        // Programs on the alternate screen redraw it themselves, so only the
        // screen with scrollback is wrapped again.
        if size.cols() != self.size.cols()
            && self.scrollback.is_some()
            && !self.rows.is_empty()
        {
            self.reflow(size.cols());
        }

        let new_row = || crate::row::Row::new(size.cols());
        let diff = self.size.rows().abs_diff(size.rows());
        // `rows` might be empty if this is the alternate screen and the rows
        // haven't been allocated (Self::allocate_rows) yet.
        let is_empty = self.rows.is_empty();
        let pos_diff = if is_empty {
            0
        } else if size.rows() < self.size.rows() {
            let num_excess_bottom = self.size.rows() - self.pos.row - 1;
            let num_pushed = diff.saturating_sub(num_excess_bottom);
            self.scroll_up(num_pushed, on_row);
            self.rows.truncate(size.rows().into());
            num_pushed
        } else if let Some(scrollback) =
            self.scrollback.as_mut().filter(|_| !self.keep_top)
        {
            let num_pulled = u16::try_from(scrollback.unbounded_len)
                .unwrap_or(u16::MAX)
                .min(diff);
            // Number of rows actually pulled from scrollback.
            let num_pulled_scrollback =
                scrollback.rows.len().min(num_pulled.into());
            // Number of blank rows inserted at the top, because our scrollback
            // buffer isn't as large as the theoretical amount of scrollback
            // an unbounded terminal would have.
            let num_pulled_blank =
                usize::from(num_pulled) - num_pulled_scrollback;
            let pulled =
                core::iter::repeat_with(new_row)
                    .take(num_pulled_blank)
                    .chain(scrollback.rows.drain(
                        scrollback.rows.len() - num_pulled_scrollback..,
                    ));
            self.rows.splice(0..0, pulled);
            self.rows.resize_with(size.rows().into(), new_row);
            scrollback.unbounded_len -= usize::from(num_pulled);
            num_pulled
        } else {
            self.rows.resize_with(size.rows().into(), new_row);
            0
        };

        if let Some(row) = self.rows.last_mut() {
            // The last row is maintained to always be a valid row
            row.wrap(false);
        }
        for row in &mut self.rows {
            let wrapped = row.wrapped();
            let changed = row.as_slice().len() != usize::from(size.cols());
            row.resize(size.cols(), crate::Cell::new());
            // Resizing drops the flag; rows wrapped just now keep it.
            if changed && self.scrollback.is_some() {
                row.wrap(wrapped);
            }
        }

        // Maintain the cursor position relative to the bottom-left corner of
        // the screen.
        if size.rows() < self.size.rows() {
            self.pos.row = self.pos.row.saturating_sub(pos_diff);
            self.saved_pos.row = self
                .saved_pos
                .row
                .saturating_sub(pos_diff)
                .min(size.rows() - 1);
        } else {
            self.pos.row += pos_diff;
            self.saved_pos.row += pos_diff;
        }

        self.pos.col = self.pos.col.min(size.cols() - 1);
        self.saved_pos.col = self.saved_pos.col.min(size.cols() - 1);
        self.scroll_bottom = size.rows() - 1;
        self.size = size;

        if !is_empty {
            debug_assert_eq!(self.rows.len(), usize::from(self.size.rows()));
        }
        debug_assert!(self.pos.row < self.size.rows());
        debug_assert!(self.pos.col < self.size.cols());
        debug_assert!(self.saved_pos.row < self.size.rows());
        debug_assert!(self.saved_pos.col < self.size.cols());
    }

    /// Halo patch: wrap every line again for a screen `cols` wide.
    ///
    /// The scrollback and the screen are wrapped separately, so the top row
    /// of the screen stays there. That is what ConPTY does, and it goes on
    /// addressing rows from its own top.
    fn reflow(&mut self, cols: u16) {
        let height = self.rows.len();
        let old_cols = usize::from(self.size.cols());
        let old_len = self.scrollback_len();
        let mut moved = Vec::with_capacity(old_len + height);

        // The screen: blank rows under the cursor and the text don't count.
        let used = self
            .rows
            .iter()
            .rposition(|r| r.used() > 0)
            .map_or(0, |i| i + 1)
            .max(usize::from(self.pos.row) + 1);
        let mut rows = core::mem::take(&mut self.rows);
        rows.truncate(used);
        let mut marks = [self.pos, self.saved_pos].map(|p| {
            (usize::from(p.row).min(used - 1), usize::from(p.col).min(old_cols))
        });
        let mut screen_moved = Vec::with_capacity(height);
        let mut rows =
            crate::row::reflow(rows, cols, &mut marks, &mut screen_moved);
        let pushed = rows.len().saturating_sub(height).min(rows.len() - 1);
        let mut above: Vec<_> = rows.drain(..pushed).collect();
        rows.resize_with(height, || crate::row::Row::new(cols));
        self.rows = rows;
        let [pos, saved] = marks.map(|(row, col)| Pos {
            row: u16::try_from(row.saturating_sub(pushed))
                .unwrap_or(u16::MAX)
                .min(self.size.rows() - 1),
            col: u16::try_from(col).unwrap_or(u16::MAX).min(cols - 1),
        });
        (self.pos, self.saved_pos) = (pos, saved);

        let Some(scrollback) = &mut self.scrollback else {
            return;
        };
        let old = core::mem::take(&mut scrollback.rows);
        let mut new = crate::row::reflow(old, cols, &mut [], &mut moved);
        moved.truncate(old_len);
        let top = new.len();
        moved.extend(screen_moved.iter().map(|i| top + i));
        for row in &mut above {
            row.trim();
        }
        new.append(&mut above);
        let dropped = new.len().saturating_sub(scrollback.capacity);
        new.drain(..dropped);
        scrollback.rows = new.into();
        scrollback.unbounded_len = scrollback.rows.len();
        self.moved = Some(
            moved.into_iter().map(|i| i.checked_sub(dropped)).collect(),
        );
    }

    pub fn pos(&self) -> Pos {
        self.pos
    }

    pub fn set_pos(&mut self, mut pos: Pos) {
        if self.origin_mode {
            pos.row = pos.row.saturating_add(self.scroll_top);
        }
        self.pos = pos;
        self.row_clamp_top(self.origin_mode);
        self.row_clamp_bottom(self.origin_mode);
        self.col_clamp();
    }

    pub fn save_cursor(&mut self) {
        self.saved_pos = self.pos;
        self.saved_origin_mode = self.origin_mode;
    }

    pub fn restore_cursor(&mut self) {
        self.pos = self.saved_pos;
        self.origin_mode = self.saved_origin_mode;
    }

    pub fn visible_rows(&self) -> impl Iterator<Item = &crate::row::Row> {
        self.scrollback
            .as_ref()
            .map(|s| s.rows.iter().skip(s.rows.len() - s.offset))
            .into_iter()
            .flatten()
            .chain(&self.rows)
            .take(self.rows.len())
    }

    pub fn drawing_rows_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut crate::row::Row> {
        self.rows.iter_mut()
    }

    // Halo patch: index the row directly instead of walking the iterator,
    // which made reading a whole screen quadratic in its height.
    pub fn visible_row(&self, row: u16) -> Option<&crate::row::Row> {
        let row = usize::from(row);
        if row >= self.rows.len() {
            return None;
        }
        match &self.scrollback {
            Some(s) if row < s.offset => {
                s.rows.get(s.rows.len() - s.offset + row)
            }
            Some(s) => self.rows.get(row - s.offset),
            None => self.rows.get(row),
        }
    }

    /// Halo patch: see [`crate::row::Row::revision`].
    pub fn visible_row_revision(&mut self, row: u16) -> Option<u64> {
        let row = usize::from(row);
        if row >= self.rows.len() {
            return None;
        }
        match &mut self.scrollback {
            Some(s) if row < s.offset => {
                let i = s.rows.len() - s.offset + row;
                s.rows.get_mut(i)
            }
            Some(s) => self.rows.get_mut(row - s.offset),
            None => self.rows.get_mut(row),
        }
        .map(crate::row::Row::revision)
    }

    pub fn drawing_row(&self, row: u16) -> Option<&crate::row::Row> {
        self.rows.get(usize::from(row))
    }

    pub fn drawing_row_mut(
        &mut self,
        row: u16,
    ) -> Option<&mut crate::row::Row> {
        self.rows.get_mut(usize::from(row))
    }

    pub fn current_row_mut(&mut self) -> Option<&mut crate::row::Row> {
        self.drawing_row_mut(self.pos.row)
    }

    pub fn visible_cell(&self, pos: Pos) -> Option<&crate::Cell> {
        self.visible_row(pos.row).and_then(|r| r.get(pos.col))
    }

    pub fn drawing_cell(&self, pos: Pos) -> Option<&crate::Cell> {
        self.drawing_row(pos.row).and_then(|r| r.get(pos.col))
    }

    pub fn drawing_cell_mut(&mut self, pos: Pos) -> Option<&mut crate::Cell> {
        self.drawing_row_mut(pos.row)
            .and_then(|r| r.get_mut(pos.col))
    }

    pub fn scrollback_capacity(&self) -> usize {
        self.scrollback.as_ref().map_or(0, |s| s.capacity)
    }

    pub fn scrollback_len(&self) -> usize {
        self.scrollback.as_ref().map_or(0, |s| s.rows.len())
    }

    pub fn scrollback(&self) -> usize {
        self.scrollback.as_ref().map_or(0, |s| s.offset)
    }

    /// Ensures every visible row of scrollback is at least the width of the
    /// screen.
    fn grow_visible_scrollback(scrollback: &mut ScrollbackState, size: Size) {
        let scrollback_len = scrollback.rows.len();
        scrollback
            .rows
            .iter_mut()
            .skip(scrollback_len - scrollback.offset)
            .take(size.rows().into())
            .for_each(|row| {
                row.grow(size.cols(), crate::cell::Cell::new());
            });
    }

    pub fn set_scrollback(&mut self, rows: usize) {
        let Some(scrollback) = &mut self.scrollback else {
            return;
        };
        scrollback.offset = rows.min(scrollback.rows.len());
        Self::grow_visible_scrollback(scrollback, self.size);
    }

    /// Halo patch: the lines in `range`, counting from the top of the
    /// scrollback, as text. Wrapped lines are joined, folded ones are written
    /// out, and trailing blank lines are dropped.
    pub fn lines(&self, range: core::ops::Range<usize>) -> String {
        let mut out = String::new();
        let cols = self.size.cols();
        let mut wrapping = false;
        let mut write = |row: &crate::row::Row| {
            row.write_contents(&mut out, 0, cols, wrapping);
            wrapping = row.wrapped();
            if !wrapping {
                out.push('\n');
            }
        };
        let scrollback = self.scrollback.iter().flat_map(|s| &s.rows);
        let count = range.end.saturating_sub(range.start);
        for row in scrollback.chain(&self.rows).skip(range.start).take(count) {
            match &row.folded {
                Some(rows) => rows.iter().for_each(&mut write),
                None => write(row),
            }
        }
        out.truncate(out.trim_end_matches('\n').len());
        out
    }

    /// Halo patch: replace the scrollback lines in `range` with one that says
    /// `label`. The lines are kept inside it, and still count as lines of the
    /// scrollback, so the oldest go when that is full. Returns whether any were
    /// folded.
    pub fn fold(
        &mut self,
        range: core::ops::Range<usize>,
        label: impl FnOnce(usize) -> String,
    ) -> bool {
        let (cols, height) = (self.size.cols(), self.rows.len());
        let Some(scrollback) = &mut self.scrollback else {
            return false;
        };
        let rows = &mut scrollback.rows;
        let len = rows.len();
        let (mut from, mut to) = (range.start, range.end.min(len));
        // Never cut a wrapped line in two.
        while from < to && from > 0 && rows[from - 1].wrapped() {
            from += 1;
        }
        while from < to && rows[to - 1].wrapped() {
            to -= 1;
        }
        if to < from + 2 || rows.range(from..to).any(|r| r.folded.is_some()) {
            return false;
        }
        let folded: Vec<_> = rows.drain(from..to).collect();
        let gone = folded.len() - 1;
        let label = label(folded.len());
        rows.insert(from, crate::row::Row::fold(&label, cols, folded));
        let lines = |r: &crate::row::Row| r.folded.as_ref().map_or(1, |f| f.len());
        let mut held: usize = rows.iter().map(lines).sum();
        let mut dropped = 0;
        while held > scrollback.capacity && dropped < from {
            held -= rows.pop_front().as_ref().map_or(0, lines);
            dropped += 1;
        }
        let moved = (0..len + height).map(|i| {
            (if i < from {
                i
            } else if i < to {
                from
            } else {
                i - gone
            })
            .checked_sub(dropped)
        });
        self.edited(len, moved.collect());
        true
    }

    /// Halo patch: put back the lines folded into scrollback line `line`.
    pub fn unfold(&mut self, line: usize) -> bool {
        let (cols, height) = (self.size.cols(), self.rows.len());
        let Some(scrollback) = &mut self.scrollback else {
            return false;
        };
        let rows = &mut scrollback.rows;
        let len = rows.len();
        let Some(folded) = rows.get_mut(line).and_then(|r| r.folded.take())
        else {
            return false;
        };
        let back =
            crate::row::reflow(*folded, cols, &mut [], &mut Vec::new());
        let more = back.len() - 1;
        let below = rows.split_off(line + 1);
        rows.pop_back();
        rows.extend(back);
        rows.extend(below);
        let dropped = rows.len().saturating_sub(scrollback.capacity);
        rows.drain(..dropped);
        let moved = (0..len + height).map(|i| {
            (if i <= line { i } else { i + more }).checked_sub(dropped)
        });
        self.edited(len, moved.collect());
        true
    }

    /// Halo patch: see `Screen::line_cells`.
    pub fn line_cells(&self, line: usize) -> Option<(&[crate::Cell], bool)> {
        let len = self.scrollback_len();
        let row = match line.checked_sub(len) {
            Some(row) => self.rows.get(row)?,
            None => self.scrollback.as_ref()?.rows.get(line)?,
        };
        Some((row.cell_slice(), row.wrapped()))
    }

    /// Halo patch: whether scrollback line `line` stands in for folded ones.
    pub fn is_fold(&self, line: usize) -> bool {
        self.scrollback
            .as_ref()
            .and_then(|s| s.rows.get(line))
            .is_some_and(|r| r.folded.is_some())
    }

    /// The scrollback was `old_len` lines long and its lines `moved`: keep the
    /// same line at the top of a scrolled-up view.
    fn edited(&mut self, old_len: usize, moved: Vec<Option<usize>>) {
        let Some(scrollback) = &mut self.scrollback else {
            return;
        };
        let len = scrollback.rows.len();
        if scrollback.offset > 0 {
            let top = moved[old_len - scrollback.offset].unwrap_or(0);
            scrollback.offset = len.saturating_sub(top);
        }
        scrollback.unbounded_len = len;
        Self::grow_visible_scrollback(scrollback, self.size);
        self.moved = Some(moved);
    }

    pub fn write_contents(&self, contents: &mut String) {
        let mut wrapping = false;
        for row in self.visible_rows() {
            row.write_contents(contents, 0, self.size.cols(), wrapping);
            if !row.wrapped() {
                contents.push('\n');
            }
            wrapping = row.wrapped();
        }

        while contents.ends_with('\n') {
            contents.truncate(contents.len() - 1);
        }
    }

    pub fn write_contents_formatted(
        &self,
        contents: &mut String,
    ) -> crate::attrs::Attrs {
        crate::term::ClearAttrs.write_buf(contents);
        crate::term::ClearScreen.write_buf(contents);

        let mut prev_attrs = crate::attrs::Attrs::default();
        let mut prev_pos = Pos::default();
        let mut wrapping = false;

        for (i, row) in self.visible_rows().enumerate() {
            // we limit the number of cols to a u16 (see Size), so
            // visible_rows() can never return more rows than will fit
            let i = i.try_into().unwrap_or(u16::MAX);
            let (new_pos, new_attrs) = row.write_contents_formatted(
                contents,
                0,
                self.size.cols(),
                i,
                wrapping,
                Some(prev_pos),
                Some(prev_attrs),
            );
            prev_pos = new_pos;
            prev_attrs = new_attrs;
            wrapping = row.wrapped();
        }

        self.write_cursor_position_formatted(
            contents,
            Some(prev_pos),
            Some(prev_attrs),
        );

        prev_attrs
    }

    /// Halo patch: write the last `max` lines of the scrollback and every row
    /// of the screen, so that a blank screen of the same width ends up with
    /// the same lines.
    pub fn write_replay(&self, out: &mut String, max: usize) {
        let kept = self.scrollback.as_ref().map(|s| &s.rows);
        let len = kept.map_or(0, alloc::collections::VecDeque::len);
        let rows = kept
            .into_iter()
            .flat_map(|rows| rows.iter().skip(len - len.min(max)));
        let mut rows = rows.chain(&self.rows).peekable();
        let mut attrs = crate::attrs::Attrs::default();
        while let Some(row) = rows.next() {
            let next = rows.peek();
            let runs_on = next.is_some_and(|next| row.runs_into(next));
            row.write_replay(out, &mut attrs, runs_on);
            if next.is_some() && !runs_on {
                out.push_str("\r\n");
            }
        }
        crate::attrs::Attrs::default().write_escape_code_diff(out, &attrs);
    }

    /// Halo patch: write the scroll region and both cursors, the saved one
    /// with `saved_attrs`. Drawing attributes end up as `attrs`.
    pub fn write_replay_cursors(
        &self,
        out: &mut String,
        saved_attrs: crate::attrs::Attrs,
        attrs: crate::attrs::Attrs,
    ) {
        use core::fmt::Write as _;
        let (top, bottom) = (self.scroll_top, self.scroll_bottom);
        // Only going back to a saved cursor leads outside of the region.
        let outside =
            self.origin_mode && !(top..=bottom).contains(&self.pos.row);
        let (saved_pos, saved_origin) = if outside {
            (self.pos, true)
        } else {
            (self.saved_pos, self.saved_origin_mode)
        };
        // Before there is a region, which can have been set after the cursor
        // was saved outside of it.
        self.write_replay_cursor(out, saved_pos, saved_origin, 0, saved_attrs);
        crate::term::SaveCursor.write_buf(out);
        if (top, bottom) != (0, self.size.rows() - 1) {
            let _ = write!(out, "\x1b[{};{}r", top + 1, bottom + 1);
        }
        if outside {
            crate::term::RestoreCursor.write_buf(out);
            attrs.write_escape_code_diff(out, &saved_attrs);
        } else {
            let top = if self.origin_mode { top } else { 0 };
            self.write_replay_cursor(
                out,
                self.pos,
                self.origin_mode,
                top,
                attrs,
            );
        }
    }

    /// `top` is the row that the cursor's rows count from.
    fn write_replay_cursor(
        &self,
        out: &mut String,
        pos: Pos,
        origin: bool,
        top: u16,
        attrs: crate::attrs::Attrs,
    ) {
        use core::fmt::Write as _;
        out.push_str(if origin { "\x1b[?6h" } else { "\x1b[?6l" });
        // The rows can have been cut off since the cursor was saved.
        let row = pos.row.min(self.size.rows() - 1);
        let line = row.saturating_sub(top) + 1;
        let last = self.size.cols() - 1;
        let mut col = pos.col.min(last);
        // Past the last column, the cursor waits there to wrap. Only drawing
        // the last cell again puts it there.
        let waits = pos.col > last;
        let cell = |col| {
            self.rows
                .get(usize::from(row))
                .and_then(|r| r.get(col))
        };
        if waits
            && col > 0
            && cell(col).is_some_and(crate::Cell::is_wide_continuation)
        {
            col -= 1;
        }
        let _ = write!(out, "\x1b[{line};{}H\x1b[m", col + 1);
        let mut drawn = crate::attrs::Attrs::default();
        if waits && let Some(cell) = cell(col) {
            cell.attrs().write_escape_code_diff(out, &drawn);
            drawn = *cell.attrs();
            out.push_str(if cell.has_contents() {
                cell.contents()
            } else {
                " "
            });
        }
        attrs.write_escape_code_diff(out, &drawn);
    }

    pub fn write_contents_formatted_basic(
        &self,
        writer: &mut impl alloc::fmt::Write,
        range: crate::capture::BasicFormattedCaptureRange<'_>,
    ) -> alloc::fmt::Result {
        fn write<'a>(
            rows: impl Iterator<Item = &'a crate::row::Row>,
            writer: &mut impl alloc::fmt::Write,
            state: &mut crate::capture::BasicFormattedCaptureState,
        ) -> alloc::fmt::Result {
            rows.map(crate::capture::RowContents)
                .try_for_each(|row| row.write_formatted_basic(writer, state))
        }
        match range {
            crate::capture::BasicFormattedCaptureRange::Full(state) => {
                if let Some(scrollback) = &self.scrollback {
                    write(scrollback.rows.iter(), writer, state)?;
                }
                write(self.rows.iter(), writer, state)
            }
            crate::capture::BasicFormattedCaptureRange::Visible => write(
                self.visible_rows(),
                writer,
                &mut crate::capture::BasicFormattedCaptureState::new(),
            ),
        }
    }

    pub fn write_contents_diff(
        &self,
        contents: &mut String,
        prev: &Self,
        mut prev_attrs: crate::attrs::Attrs,
    ) -> crate::attrs::Attrs {
        let mut prev_pos = prev.pos;
        let mut wrapping = false;
        let mut prev_wrapping = false;
        for (i, (row, prev_row)) in
            self.visible_rows().zip(prev.visible_rows()).enumerate()
        {
            // we limit the number of cols to a u16 (see Size), so
            // visible_rows() can never return more rows than will fit
            let i = i.try_into().unwrap_or(u16::MAX);
            let (new_pos, new_attrs) = row.write_contents_diff(
                contents,
                prev_row,
                0,
                self.size.cols(),
                i,
                wrapping,
                prev_wrapping,
                prev_pos,
                prev_attrs,
            );
            prev_pos = new_pos;
            prev_attrs = new_attrs;
            wrapping = row.wrapped();
            prev_wrapping = prev_row.wrapped();
        }

        self.write_cursor_position_formatted(
            contents,
            Some(prev_pos),
            Some(prev_attrs),
        );

        prev_attrs
    }

    pub fn write_cursor_position_formatted(
        &self,
        contents: &mut String,
        prev_pos: Option<Pos>,
        prev_attrs: Option<crate::attrs::Attrs>,
    ) {
        let prev_attrs = prev_attrs.unwrap_or_default();
        // writing a character to the last column of a row doesn't wrap the
        // cursor immediately - it waits until the next character is actually
        // drawn. it is only possible for the cursor to have this kind of
        // position after drawing a character though, so if we end in this
        // position, we need to redraw the character at the end of the row.
        if prev_pos != Some(self.pos) && self.pos.col >= self.size.cols() {
            let mut pos = Pos {
                row: self.pos.row,
                col: self.size.cols() - 1,
            };
            // Halo patch: a cell that should be there and isn't counts as
            // blank, here and below. Upstream panics.
            let blank = crate::Cell::new();
            let cell_at = |pos| self.drawing_cell(pos).unwrap_or(&blank);
            if cell_at(pos).is_wide_continuation() {
                // the first half of the wide character is before it
                pos.col = self.size.cols().saturating_sub(2);
            }
            let cell = cell_at(pos);
            if cell.has_contents() {
                if let Some(prev_pos) = prev_pos {
                    crate::term::MoveFromTo::new(prev_pos, pos)
                        .write_buf(contents);
                } else {
                    crate::term::MoveTo::new(pos).write_buf(contents);
                }
                cell.attrs().write_escape_code_diff(contents, &prev_attrs);
                contents.push_str(cell.contents());
                prev_attrs.write_escape_code_diff(contents, cell.attrs());
            } else {
                // if the cell doesn't have contents, we can't have gotten
                // here by drawing a character in the last column. this means
                // that as far as i'm aware, we have to have reached here from
                // a newline when we were already after the end of an earlier
                // row. in the case where we are already after the end of an
                // earlier row, we can just write a few newlines, otherwise we
                // also need to do the same as above to get ourselves to after
                // the end of a row.
                let mut found = false;
                for i in (0..self.pos.row).rev() {
                    pos.row = i;
                    pos.col = self.size.cols() - 1;
                    if cell_at(pos).is_wide_continuation() {
                        pos.col = self.size.cols().saturating_sub(2);
                    }
                    let cell = cell_at(pos);
                    if cell.has_contents() {
                        if let Some(prev_pos) = prev_pos {
                            if prev_pos.row != i
                                || prev_pos.col < self.size.cols()
                            {
                                crate::term::MoveFromTo::new(prev_pos, pos)
                                    .write_buf(contents);
                                cell.attrs().write_escape_code_diff(
                                    contents,
                                    &prev_attrs,
                                );
                                contents.push_str(cell.contents());
                                prev_attrs.write_escape_code_diff(
                                    contents,
                                    cell.attrs(),
                                );
                            }
                        } else {
                            crate::term::MoveTo::new(pos).write_buf(contents);
                            cell.attrs().write_escape_code_diff(
                                contents,
                                &prev_attrs,
                            );
                            contents.push_str(cell.contents());
                            prev_attrs.write_escape_code_diff(
                                contents,
                                cell.attrs(),
                            );
                        }
                        contents.push_str(
                            &"\n".repeat(usize::from(self.pos.row - i)),
                        );
                        found = true;
                        break;
                    }
                }

                // this can happen if you get the cursor off the end of a row,
                // and then do something to clear the end of the current row
                // without moving the cursor (IL, DL, ED, EL, etc). we know
                // there can't be something in the last column because we
                // would have caught that above, so it should be safe to
                // overwrite it.
                if !found {
                    pos = Pos {
                        row: self.pos.row,
                        col: self.size.cols() - 1,
                    };
                    if let Some(prev_pos) = prev_pos {
                        crate::term::MoveFromTo::new(prev_pos, pos)
                            .write_buf(contents);
                    } else {
                        crate::term::MoveTo::new(pos).write_buf(contents);
                    }
                    contents.push(' ');
                    // we know that the cell has no contents, but it still may
                    // have drawing attributes (background color, etc)
                    let end_cell = cell_at(pos);
                    end_cell
                        .attrs()
                        .write_escape_code_diff(contents, &prev_attrs);
                    crate::term::SaveCursor.write_buf(contents);
                    crate::term::Backspace.write_buf(contents);
                    crate::term::EraseChar::new(1).write_buf(contents);
                    crate::term::RestoreCursor.write_buf(contents);
                    prev_attrs
                        .write_escape_code_diff(contents, end_cell.attrs());
                }
            }
        } else if let Some(prev_pos) = prev_pos {
            crate::term::MoveFromTo::new(prev_pos, self.pos)
                .write_buf(contents);
        } else {
            crate::term::MoveTo::new(self.pos).write_buf(contents);
        }
    }

    pub fn erase_all(&mut self, attrs: crate::attrs::Attrs) {
        for row in self.drawing_rows_mut() {
            row.clear(attrs);
        }
    }

    pub fn erase_all_forward(&mut self, attrs: crate::attrs::Attrs) {
        let pos = self.pos;
        for row in self.drawing_rows_mut().skip(usize::from(pos.row) + 1) {
            row.clear(attrs);
        }

        self.erase_row_forward(attrs);
    }

    pub fn erase_all_backward(&mut self, attrs: crate::attrs::Attrs) {
        let pos = self.pos;
        for row in self.drawing_rows_mut().take(usize::from(pos.row)) {
            row.clear(attrs);
        }

        self.erase_row_backward(attrs);
    }

    pub fn erase_all_scrollback<F>(&mut self, mut on_row: F)
    where
        F: FnMut(&crate::row::Row),
    {
        if let Some(scrollback) = &mut self.scrollback {
            for row in scrollback.rows.drain(..) {
                on_row(&row);
            }
            scrollback.unbounded_len = 0;
            scrollback.offset = 0;
        }
    }

    pub fn erase_row(&mut self, attrs: crate::attrs::Attrs) {
        if let Some(row) = self.current_row_mut() {
            row.clear(attrs);
        }
    }

    pub fn erase_row_forward(&mut self, attrs: crate::attrs::Attrs) {
        let size = self.size;
        let pos = self.pos;
        let Some(row) = self.current_row_mut() else {
            return;
        };
        for col in pos.col..size.cols() {
            row.erase(col, attrs);
        }
    }

    pub fn erase_row_backward(&mut self, attrs: crate::attrs::Attrs) {
        let size = self.size;
        let pos = self.pos;
        let Some(row) = self.current_row_mut() else {
            return;
        };
        for col in 0..=pos.col.min(size.cols() - 1) {
            row.erase(col, attrs);
        }
    }

    pub fn insert_cells(&mut self, count: u16) {
        let pos = self.pos;
        let Some(row) = self.current_row_mut() else {
            return;
        };
        row.insert(pos.col, count);
    }

    pub fn delete_cells(&mut self, count: u16) {
        let size = self.size;
        let pos = self.pos;
        let Some(row) = self.current_row_mut() else {
            return;
        };
        row.remove(pos.col..pos.col.saturating_add(count).min(size.cols()));
    }

    pub fn erase_cells(&mut self, count: u16, attrs: crate::attrs::Attrs) {
        let size = self.size;
        let pos = self.pos;
        let Some(row) = self.current_row_mut() else {
            return;
        };
        for col in pos.col..((pos.col.saturating_add(count)).min(size.cols()))
        {
            row.erase(col, attrs);
        }
    }

    pub fn insert_lines(&mut self, count: u16) {
        if count == 0 {
            return;
        }
        if !(self.scroll_top..=self.scroll_bottom).contains(&self.pos.row) {
            return;
        }
        let between = &mut self.rows
            [usize::from(self.pos.row)..=usize::from(self.scroll_bottom)];
        let num_between = between.len();
        let num_removed = usize::from(count).min(num_between);
        between.rotate_right(num_removed);
        for row in &mut between[..num_removed] {
            row.reset();
        }
        // self.scroll_bottom is maintained to always be a valid row
        self.rows[usize::from(self.scroll_bottom)].wrap(false);
    }

    pub fn delete_lines(&mut self, count: u16) {
        if !(self.scroll_top..=self.scroll_bottom).contains(&self.pos.row) {
            return;
        }
        let between = &mut self.rows
            [usize::from(self.pos.row)..=usize::from(self.scroll_bottom)];
        let num_between = between.len();
        let num_removed = usize::from(count).min(num_between);
        for row in &mut between[..num_removed] {
            row.reset();
        }
        between.rotate_left(num_removed);
    }

    pub fn scroll_up<F>(&mut self, count: u16, mut on_row: F)
    where
        F: FnMut(&crate::row::Row),
    {
        // This can be true even when `self.scrollback` is `None`; it controls
        // whether we call the `on_row` callback.
        let scrollback_enabled = self.scroll_top == 0;
        let between = &mut self.rows
            [usize::from(self.scroll_top)..=usize::from(self.scroll_bottom)];
        let num_between = between.len();
        let count = usize::from(count).min(num_between);

        // Number of to-be-removed rows.
        let num_removed = count.min(num_between);
        let new_row = || crate::row::Row::new(self.size.cols());

        if let Some(scrollback) =
            self.scrollback.as_mut().filter(|_| scrollback_enabled)
        {
            scrollback.unbounded_len =
                scrollback.unbounded_len.saturating_add(num_removed);

            // Number of rows that will be pushed to the scrollback.
            let num_pushed = count.min(scrollback.capacity);

            // Scrollback length is capped at `scrollback.capacity`. These rows
            // will be lost, so just remove them now to avoid allocating.
            let scrollback_overflow = (scrollback.rows.len() + num_pushed)
                .saturating_sub(scrollback.capacity);
            for row in scrollback.rows.drain(0..scrollback_overflow) {
                on_row(&row);
            }

            // Number of rows that will simply be reset rather than pushed to
            // the scrollback.
            let num_reset = num_removed - num_pushed;

            for row in &mut between[..num_reset] {
                on_row(row);
                row.reset();
            }

            scrollback.rows.extend(
                between[num_reset..num_removed].iter_mut().map(|row| {
                    row.trim();
                    core::mem::replace(row, new_row())
                }),
            );

            if scrollback.offset > 0 {
                scrollback.offset = scrollback
                    .offset
                    .saturating_add(count)
                    .min(scrollback.rows.len());
            }
            Self::grow_visible_scrollback(scrollback, self.size);
        } else {
            for row in &mut between[..num_removed] {
                if scrollback_enabled {
                    on_row(row);
                }
                row.reset();
            }
        }

        // Finally, rotate the rows so the "removed" ones (which have now been
        // reset to empty) are at the bottom.
        between.rotate_left(num_removed);
    }

    pub fn scroll_down(&mut self, count: u16) {
        if count == 0 {
            return;
        }
        let between = &mut self.rows
            [usize::from(self.scroll_top)..=usize::from(self.scroll_bottom)];
        let num_between = between.len();
        let num_removed = usize::from(count).min(num_between);
        between.rotate_right(num_removed);
        for row in &mut between[..num_removed] {
            row.reset();
        }
        // self.scroll_bottom is maintained to always be a valid row
        self.rows[usize::from(self.scroll_bottom)].wrap(false);
    }

    pub fn set_scroll_region(&mut self, top: u16, bottom: u16) {
        let bottom = bottom.min(self.size().rows() - 1);
        if top < bottom {
            self.scroll_top = top;
            self.scroll_bottom = bottom;
        } else {
            self.scroll_top = 0;
            self.scroll_bottom = self.size().rows() - 1;
        }
        self.pos.row = self.scroll_top;
        self.pos.col = 0;
    }

    fn in_scroll_region(&self) -> bool {
        self.pos.row >= self.scroll_top && self.pos.row <= self.scroll_bottom
    }

    pub fn set_origin_mode(&mut self, mode: bool) {
        self.origin_mode = mode;
        self.set_pos(Pos { row: 0, col: 0 });
    }

    pub fn row_inc_clamp(&mut self, count: u16) {
        let in_scroll_region = self.in_scroll_region();
        self.pos.row = self.pos.row.saturating_add(count);
        self.row_clamp_bottom(in_scroll_region);
    }

    pub fn row_inc_scroll<F>(&mut self, count: u16, on_row: F) -> u16
    where
        F: FnMut(&crate::row::Row),
    {
        let in_scroll_region = self.in_scroll_region();
        self.pos.row = self.pos.row.saturating_add(count);
        let lines = self.row_clamp_bottom(in_scroll_region);
        if in_scroll_region {
            self.scroll_up(lines, on_row);
            lines
        } else {
            0
        }
    }

    pub fn row_dec_clamp(&mut self, count: u16) {
        let in_scroll_region = self.in_scroll_region();
        self.pos.row = self.pos.row.saturating_sub(count);
        self.row_clamp_top(in_scroll_region);
    }

    pub fn row_dec_scroll(&mut self, count: u16) {
        let in_scroll_region = self.in_scroll_region();
        // need to account for clamping by both row_clamp_top and by
        // saturating_sub
        let extra_lines = count.saturating_sub(self.pos.row);
        self.pos.row = self.pos.row.saturating_sub(count);
        let lines = self.row_clamp_top(in_scroll_region);
        self.scroll_down(lines + extra_lines);
    }

    pub fn row_set(&mut self, i: u16) {
        self.pos.row = i;
        self.row_clamp();
    }

    pub fn col_inc(&mut self, count: u16) {
        self.pos.col = self.pos.col.saturating_add(count);
    }

    pub fn col_inc_clamp(&mut self, count: u16) {
        self.pos.col = self.pos.col.saturating_add(count);
        self.col_clamp();
    }

    pub fn col_dec(&mut self, count: u16) {
        self.pos.col = self.pos.col.saturating_sub(count);
    }

    pub fn col_tab(&mut self) {
        self.pos.col -= self.pos.col % 8;
        self.pos.col = self.pos.col.saturating_add(8);
        self.col_clamp();
    }

    pub fn col_set(&mut self, i: u16) {
        self.pos.col = i;
        self.col_clamp();
    }

    pub fn col_wrap<F>(&mut self, width: u16, wrap: bool, on_row: F)
    where
        F: FnMut(&crate::row::Row),
    {
        if self.pos.col <= self.size.cols() - width {
            // we haven't reached the end of the row yet
            return;
        }

        let mut prev_pos = self.pos;
        self.pos.col = 0;
        let scrolled = self.row_inc_scroll(1, on_row);
        if prev_pos.row == 0 && scrolled > 0 {
            // we're trying to scroll but we're already at the top of the
            // grid - this can happen when the grid height is set to 1. in
            // this case, we want to do the scrolling (via row_inc_scroll)
            // but don't want to set the wrap state (since it never makes
            // sense on a 1-height grid).
            return;
        }

        prev_pos.row -= scrolled;
        let new_pos = self.pos;
        if let Some(row) = self.drawing_row_mut(prev_pos.row) {
            row.wrap(wrap && prev_pos.row + 1 == new_pos.row);
        }
    }

    fn row_clamp_top(&mut self, limit_to_scroll_region: bool) -> u16 {
        if limit_to_scroll_region && self.pos.row < self.scroll_top {
            let rows = self.scroll_top - self.pos.row;
            self.pos.row = self.scroll_top;
            rows
        } else {
            0
        }
    }

    fn row_clamp_bottom(&mut self, limit_to_scroll_region: bool) -> u16 {
        let bottom = if limit_to_scroll_region {
            self.scroll_bottom
        } else {
            self.size.rows() - 1
        };
        if self.pos.row > bottom {
            let rows = self.pos.row - bottom;
            self.pos.row = bottom;
            rows
        } else {
            0
        }
    }

    fn row_clamp(&mut self) {
        if self.pos.row > self.size.rows() - 1 {
            self.pos.row = self.size.rows() - 1;
        }
    }

    fn col_clamp(&mut self) {
        if self.pos.col > self.size.cols() - 1 {
            self.pos.col = self.size.cols() - 1;
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Size {
    pub rows: core::num::NonZeroU16,
    pub cols: core::num::NonZeroU16,
}

impl Size {
    pub fn rows(self) -> u16 {
        self.rows.get()
    }

    pub fn cols(self) -> u16 {
        self.cols.get()
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Pos {
    pub row: u16,
    pub col: u16,
}
