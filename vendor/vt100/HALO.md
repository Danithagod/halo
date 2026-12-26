# vt100 0.18.1, patched for Halo

The source is [vt100 0.18.1](https://crates.io/crates/vt100/0.18.1) (MIT, see `LICENSE`). Every
change is marked `Halo patch` in the code:

- `Row` carries a revision that every mutation clears. `Screen::row_revision` stamps a visible row
  with a number that is unique to its contents and scrolls with it, so Halo knows which rows to
  rebuild without reading a cell.
- `Screen::row_content_hash` tells whether a rewritten row looks the same as before.
- `Screen::row_cells` returns a visible row's cells as a slice.
- Visible and drawing rows are looked up by index. Upstream walks an iterator to each row, which
  makes reading a whole screen quadratic in its height.
- `Cell::single_char` and `Cell::same_style` are cheap tests for the renderer.
- A width change wraps every line again (`Grid::reflow`, `row::reflow`) instead of cutting it off.
  `Screen::take_moved` says where each line went.
- `Screen::set_keep_top` makes a taller screen add blank rows at the bottom, as ConPTY does.
- `Screen::history` and `Screen::lines` return text from the scrollback and the screen, with wrapped
  rows joined.
- `Screen::fold` replaces scrollback lines with one marker row that holds them (`Row.folded`), and
  `Screen::unfold` puts them back. `Screen::lines` and re-wrapping see through a fold. Folded lines
  count for the scrollback's limit.
- `Screen::replay` writes out what turns a new terminal into this one, scrollback included, and
  `Screen::replay_lines` only the text of its main screen.
- `Screen::line_cells` returns the cells of a line of the screen in use, counted from the oldest one.
- `Callbacks::reset` tells that the terminal was reset (`ESC c`); the reset keeps `set_keep_top`.
- Titles and icon names may contain semicolons.
- `Parser::process` drops an OSC string that is longer than 2 MiB. Upstream keeps all of one that
  never ends.
- `CSI b` repeats a character for one screen at most.
- Both halves of a wide character stay together or are cleared together (`Row::mend`), also when
  cells are inserted, deleted or wrapped again, on a screen of one column, and when the last
  character of the screen becomes wide. Upstream leaves halves behind and later panics on them.
- A cell or row that should be there and isn't is left out. Upstream panics.
- `Screen::forget_modes` switches off the modes a program can leave behind.
