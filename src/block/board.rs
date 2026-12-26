//! The board pane: the project's `TODO.md` as columns.

use std::ops::Range;
use std::path::{Path, PathBuf};

use rune::{Key, Waker};

use super::edit::{Edit, wrap};
use super::text_file::{News, TextFile};
use super::todo::{self, At, Card, Column};
use super::{Ask, Block, Canvas, Fill, Paint, Press, Span, Tone, fit, span, text_width};
use crate::hints::{Hints, key};

/// The narrowest a column gets, and what is between two.
const COLUMN: usize = 26;
const GAP: usize = 2;
/// Rows a card takes at most.
const CARD_ROWS: usize = 4;
const UNDO: usize = 50;

pub struct Board {
    file: TextFile,
    text: String,
    columns: Vec<Column>,
    at: At,
    /// The first column on show, and the first card of each.
    left: usize,
    tops: Vec<usize>,
    /// The card being written, and whether it is a new one.
    editing: Option<(Edit, bool)>,
    /// The text without the columns that were only added to write the first card in.
    bare: Option<String>,
    /// Texts before and after each change.
    undo: Vec<(String, String)>,
    /// Where the card being dragged would go.
    drop: Option<At>,
    /// The cards on show: rows, columns of cells, card.
    shown: Vec<(Range<usize>, Range<usize>, At)>,
    /// The card the button went down on.
    grabbed: Option<At>,
    /// The width of the pane and of a column, in cells.
    cells: (usize, usize),
    note: String,
}

/// The board of the project around `folder`.
fn board_of(folder: &Path) -> PathBuf {
    let names = ["TODO.md", "todo.md", "Todo.md"];
    let root = super::trust::root(folder);
    for f in folder.ancestors() {
        if let Some(found) = names.iter().map(|n| f.join(n)).find(|p| p.is_file()) {
            return found;
        }
        if root.as_deref().is_none_or(|r| r == f) {
            break;
        }
    }
    root.unwrap_or_else(|| folder.to_path_buf()).join(names[0])
}

impl Board {
    /// `saved` is the file, or a folder of the project.
    pub fn new(saved: &str, waker: Option<Waker>) -> Self {
        let path = PathBuf::from(saved);
        let is_file = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("md"));
        let path = if is_file { path } else { board_of(&path) };
        Self {
            file: TextFile::new(path, waker),
            text: String::new(),
            columns: Vec::new(),
            at: (0, 0),
            left: 0,
            tops: Vec::new(),
            editing: None,
            bare: None,
            undo: Vec::new(),
            drop: None,
            shown: Vec::new(),
            grabbed: None,
            cells: (COLUMN, COLUMN),
            note: String::new(),
        }
    }

    fn cards(&self, column: usize) -> usize {
        self.columns.get(column).map_or(0, |c| c.cards.len())
    }

    fn set(&mut self, text: String) {
        self.text = text;
        self.columns = todo::columns(&self.text);
        self.go(self.at);
    }

    /// Select what is there, or what is nearest.
    fn go(&mut self, at: At) {
        let column = at.0.min(self.columns.len().saturating_sub(1));
        self.at = (column, at.1.min(self.cards(column).saturating_sub(1)));
    }

    /// Take the text somebody else wrote, staying on the same card.
    fn reload(&mut self, text: String) {
        let was = self.at;
        let old = self
            .columns
            .get(self.at.0)
            .and_then(|c| c.cards.get(self.at.1))
            .cloned();
        self.bare = None;
        self.set(text);
        (self.grabbed, self.drop) = (None, None);
        if matches!(self.editing, Some((_, true))) {
            self.make_room();
        }
        let Some(old) = old else { return };
        let all = self.columns.iter().enumerate();
        let all = all.flat_map(|(c, k)| k.cards.iter().enumerate().map(move |(i, k)| ((c, i), k)));
        // Of several that say the same, the one nearest to where it was.
        let near = |at: &At| (at.0 != was.0, at.0.abs_diff(was.0), at.1.abs_diff(was.1));
        match (all.filter(|(_, k)| k.text == old.text)).min_by_key(|(at, _)| near(at)) {
            Some((at, _)) => self.at = at,
            None if matches!(self.editing, Some((_, false))) => {
                self.editing = None;
                self.note = "somebody else changed that card".into();
            }
            None => {}
        }
    }

    /// Take a change, and select the card at `at`.
    fn change(&mut self, new: Option<String>, at: At) {
        let Some(new) = new else { return };
        let before = self.bare.take().unwrap_or_else(|| self.text.clone());
        self.undo.push((before, new.clone()));
        if self.undo.len() > UNDO {
            self.undo.remove(0);
        }
        self.set(new);
        self.go(at);
        self.file.save(self.text.clone());
    }

    fn undo(&mut self) {
        match self.undo.pop() {
            Some((before, after)) if after == self.text => {
                self.set(before);
                self.file.save(self.text.clone());
            }
            Some(_) => {
                self.undo.clear();
                self.note = "the file has changed since, so that can't be undone".into();
            }
            None => self.note = "Nothing to undo".into(),
        }
    }

    fn move_to(&mut self, column: isize, card: isize) {
        let Some(c) = self
            .at
            .0
            .checked_add_signed(column)
            .filter(|c| *c < self.columns.len())
        else {
            return;
        };
        let to = if column == 0 {
            let last = self.cards(c).saturating_sub(1);
            (c, self.at.1.saturating_add_signed(card).min(last))
        } else {
            (c, self.at.1.min(self.cards(c)))
        };
        self.place_card(self.at, to);
    }

    /// Move a card, and stay on it. A column that isn't a `##` heading is gone with its last card.
    fn place_card(&mut self, from: At, to: At) {
        let Some((text, line)) = todo::place_card(&self.text, from, to) else {
            return;
        };
        self.change(Some(text), to);
        self.at = todo::card_at(&self.columns, line).unwrap_or(self.at);
    }

    /// A column for the first card. The file gets it together with that.
    fn make_room(&mut self) {
        if !self.columns.is_empty() {
            return;
        }
        let bare = self.text.clone();
        self.set(if bare.trim().is_empty() {
            todo::TEMPLATE.into()
        } else {
            format!("{}\n\n## Next\n", bare.trim_end())
        });
        self.bare = Some(bare);
    }

    fn cancel(&mut self) {
        self.editing = None;
        if let Some(bare) = self.bare.take() {
            self.set(bare);
        }
    }

    fn start(&mut self, new: bool) {
        if !self.file.is_read() {
            return;
        }
        if new {
            self.make_room();
        }
        let old = self
            .columns
            .get(self.at.0)
            .and_then(|c| c.cards.get(self.at.1));
        if new || old.is_some() {
            let text = if new {
                ""
            } else {
                old.map_or("", |c| c.text.as_str())
            };
            self.editing = Some((Edit::new(text), new));
        }
    }

    fn finish_card(&mut self) {
        let Some((edit, new)) = self.editing.take() else {
            return;
        };
        let title = edit.text().trim();
        if title.is_empty() {
            return self.cancel();
        }
        let at = self.at;
        if new {
            let to = if self.cards(at.0) == 0 {
                (at.0, 0)
            } else {
                (at.0, at.1 + 1)
            };
            self.change(todo::add(&self.text, at, title), to);
        } else if self.columns[at.0].cards[at.1].text != title {
            self.change(todo::rename(&self.text, at, title), at);
        }
    }

    /// The rows a card takes: its text, wrapped, and how many lines hide below it.
    fn card_rows(text: &str, more: usize, width: usize) -> Vec<String> {
        let room = width.saturating_sub(2);
        let parts = wrap(text, room);
        let cut = parts.len() > CARD_ROWS;
        let mut out: Vec<String> = parts
            .iter()
            .take(CARD_ROWS)
            .map(|(a, b)| text[*a..*b].trim_end().to_string())
            .collect();
        if let Some(last) = out.last_mut().filter(|_| cut) {
            *last = fit(&format!("{last}……"), room);
        }
        if more > 0 {
            out.push(format!(
                "+{more} {}",
                if more == 1 { "line" } else { "lines" }
            ));
        }
        out
    }

    /// One column as rows of cells, each `width` wide.
    fn column(
        &mut self,
        all: &[Column],
        at: At,
        c: usize,
        width: usize,
        height: usize,
    ) -> Vec<Vec<Span>> {
        let column = &all[c];
        let here = at.0 == c;
        let count = column.cards.len();
        let name = if column.name.is_empty() {
            "Cards"
        } else {
            &column.name
        };
        let name = fit(name, width.saturating_sub(5));
        let tone = if self.drop.is_some() && here {
            Tone::Accent
        } else {
            Tone::Strong
        };
        let mut rows = vec![
            vec![
                span(name, Paint::from(tone).bold()),
                span(format!("  {count}"), Tone::Faint),
            ],
            Vec::new(),
        ];
        let card_rows = |k: &Card| Self::card_rows(&k.text, k.lines.len() - 1, width);
        if self.tops.len() <= c {
            self.tops.resize(c + 1, 0);
        }
        let mut top = self.tops[c].min(count.saturating_sub(1));
        if here {
            top = top.min(at.1);
            // From the chosen card up, as many as there is room for. There can be very many.
            let mut room = height.saturating_sub(2);
            let above = column.cards.get(top..=at.1).unwrap_or_default();
            let shown = above.iter().rev().take_while(|k| {
                let left = room.checked_sub(card_rows(k).len());
                room = left.unwrap_or(0);
                left.is_some()
            });
            top = at.1 + 1 - shown.count().max(1);
        }
        self.tops[c] = top;
        for (i, card) in column.cards.iter().enumerate().skip(top) {
            let text = card_rows(card);
            let start = rows.len();
            let selected = here && i == at.1 && self.editing.is_none();
            let back = if selected { Fill::Selected } else { Fill::None };
            for (n, line) in text.iter().enumerate() {
                let hidden = n + 1 == text.len() && card.lines.len() > 1;
                let tone = match () {
                    () if hidden || card.done => Tone::Faint,
                    () if selected => Tone::Strong,
                    () => Tone::Text,
                };
                let mark = match (n, card.done) {
                    (0, true) => "■ ",
                    (0, false) => "□ ",
                    _ => "  ",
                };
                let mark = span(
                    mark,
                    Paint {
                        back,
                        ..Tone::Faint.into()
                    },
                );
                rows.push(vec![
                    mark,
                    span(
                        line.as_str(),
                        Paint {
                            back,
                            ..tone.into()
                        },
                    ),
                ]);
            }
            self.shown.push((start..rows.len(), 0..width, (c, i)));
            if rows.len() >= height {
                break;
            }
        }
        for row in &mut rows {
            let used: usize = row.iter().map(|s| text_width(&s.text)).sum();
            let back = row.first().map_or(Fill::None, |s| s.paint.back);
            row.push(span(
                " ".repeat(width.saturating_sub(used)),
                Paint {
                    back,
                    ..Tone::Text.into()
                },
            ));
        }
        rows
    }

    /// The card a point is on, or the place in a column it is nearest to.
    fn place(&self, row: usize, col: usize) -> Option<At> {
        let on = self
            .shown
            .iter()
            .find(|(r, c, _)| r.contains(&row) && c.contains(&col));
        if let Some((_, _, at)) = on {
            return Some(*at);
        }
        let column = self.left + col / (self.cells.1 + GAP);
        (column < self.columns.len())
            .then(|| (column, if row < 2 { 0 } else { self.cards(column) }))
    }
}

impl Block for Board {
    fn kind(&self) -> &'static str {
        "board"
    }

    fn title(&self) -> String {
        crate::terminal::short_cwd(&self.file.path.to_string_lossy())
    }

    fn saved(&self) -> String {
        self.file.path.to_string_lossy().into_owned()
    }

    fn hints(&self) -> Hints {
        if self.editing.is_some() {
            return [key("Enter", "keep"), key("Esc", "cancel")].into();
        }
        [
            key("Space", "tick"),
            key("a", "add"),
            key("Enter", "change"),
            key("↑↓←→", "select"),
            key("Shift+↑↓←→", "move"),
            key("x", "remove"),
            key("u", "undo"),
            key("e", "open in the editor"),
            key("q", "close"),
        ]
        .into()
    }

    fn draw(&mut self, c: &mut Canvas) {
        self.shown.clear();
        let preview = self.drop.zip(self.grabbed).and_then(|(to, from)| {
            let (text, line) = todo::place_card(&self.text, from, to)?;
            let columns = todo::columns(&text);
            let to = todo::card_at(&columns, line).unwrap_or(to);
            Some((columns, to))
        });
        let (columns, at) = preview.unwrap_or_else(|| (self.columns.clone(), self.at));
        let mut height = c.rows;
        if !self.note.is_empty() {
            height -= 1;
            c.line(
                height,
                Fill::None,
                &[span(crate::hints::sentence(&self.note), Tone::Yellow)],
            );
        }
        if let Some((edit, new)) = &mut self.editing {
            let rows = 3.min(height.saturating_sub(2)).max(1);
            height = height.saturating_sub(rows + 1);
            let title = if *new { "New card" } else { "Change the card" };
            c.line(height, Fill::Band, &[span(title, Tone::Muted)]);
            edit.draw(c, height + 1, rows, Fill::Band);
        }
        if columns.is_empty() {
            let text = match (self.file.is_read(), self.file.exists()) {
                (false, _) if self.note.is_empty() => "Reading…",
                (false, _) => "",
                (true, false) => "No TODO.md here yet. Press a to write the first card.",
                (true, true) => "No cards in this file yet. Press a to write one.",
            };
            return c.line(0, Fill::None, &[span(text, Tone::Faint)]);
        }
        let fits = ((c.cols + GAP) / (COLUMN + GAP)).clamp(1, columns.len());
        let width = ((c.cols + GAP) / fits).saturating_sub(GAP).max(1);
        self.cells = (c.cols, width);
        self.left = super::keep_in_view(self.left, at.0, fits).min(columns.len() - fits);
        let mut rows: Vec<Vec<Span>> = vec![Vec::new(); height];
        for n in 0..fits {
            let start = self.shown.len();
            let column = self.column(&columns, at, self.left + n, width, height);
            let offset = n * (width + GAP);
            for (_, cells, _) in &mut self.shown[start..] {
                *cells = offset..offset + width;
            }
            for (i, row) in rows.iter_mut().enumerate() {
                if n > 0 {
                    row.push(span(" ".repeat(GAP), Tone::Text));
                }
                match column.get(i) {
                    Some(spans) => row.extend(spans.iter().cloned()),
                    None => row.push(span(" ".repeat(width), Tone::Text)),
                }
            }
        }
        for (i, row) in rows.iter().enumerate() {
            c.line(i, Fill::None, row);
        }
    }

    fn key(&mut self, press: &Press, asks: &mut Vec<Ask>) -> bool {
        self.note.clear();
        if let Some((edit, _)) = &mut self.editing {
            match press.key {
                Key::Enter => self.finish_card(),
                Key::Escape => self.cancel(),
                _ => edit.key(press, false),
            }
            return true;
        }
        let edit = Ask::Edit {
            path: self.file.path.clone(),
            line: self.line(),
        };
        if press.ctrl && *press.key == Key::Enter {
            asks.push(edit);
            return true;
        }
        if !press.plain() {
            return false;
        }
        let (column, card) = self.at;
        match (press.key, press.shift) {
            (Key::Left, true) => self.move_to(-1, 0),
            (Key::Right, true) => self.move_to(1, 0),
            (Key::Up, true) => self.move_to(0, -1),
            (Key::Down, true) => self.move_to(0, 1),
            (Key::Left, _) => self.go((column.saturating_sub(1), card)),
            (Key::Right, _) => self.go((column + 1, card)),
            (Key::Up, _) => self.go((column, card.saturating_sub(1))),
            (Key::Down, _) => self.go((column, card + 1)),
            (Key::Home, _) => self.go((column, 0)),
            (Key::End, _) => self.go((column, usize::MAX)),
            (Key::Enter, _) => self.start(false),
            (Key::Delete, _) => self.change(todo::remove(&self.text, self.at), self.at),
            (Key::Escape, _) => asks.push(Ask::Leave),
            _ => match press.typed() {
                Some("h") => self.go((column.saturating_sub(1), card)),
                Some("l") => self.go((column + 1, card)),
                Some("k") => self.go((column, card.saturating_sub(1))),
                Some("j") => self.go((column, card + 1)),
                Some("H") => self.move_to(-1, 0),
                Some("L") => self.move_to(1, 0),
                Some("K") => self.move_to(0, -1),
                Some("J") => self.move_to(0, 1),
                Some(" ") => self.change(todo::tick(&self.text, self.at), self.at),
                Some("a") => self.start(true),
                Some("x") => self.change(todo::remove(&self.text, self.at), self.at),
                Some("u") => self.undo(),
                Some("e") => asks.push(edit),
                Some("q") => asks.push(Ask::Close),
                _ => return false,
            },
        }
        true
    }

    fn text(&mut self, text: &str) {
        if let Some((edit, _)) = &mut self.editing {
            edit.insert(text, false);
        }
    }

    fn click(&mut self, row: usize, col: usize, clicks: u32, _asks: &mut Vec<Ask>) {
        if self.editing.is_some() {
            return;
        }
        self.note.clear();
        self.grabbed = self.place(row, col).filter(|at| at.1 < self.cards(at.0));
        if let Some(at) = self.place(row, col) {
            self.go(at);
        }
        if clicks == 2 && self.grabbed.take().is_some() {
            self.start(false);
        }
    }

    fn drag(&mut self, row: usize, col: usize, done: bool) {
        let Some(from) = self.grabbed else { return };
        let to = self.place(row, col).unwrap_or(from);
        // Below the last card of its own column is the last place there.
        let last = self.cards(to.0).saturating_sub(usize::from(to.0 == from.0));
        let to = (to.0, to.1.min(last));
        self.drop = Some(to).filter(|to| *to != from);
        if done {
            if let Some(to) = self.drop.take() {
                self.place_card(from, to);
            }
            self.grabbed = None;
        }
    }

    fn scroll(&mut self, lines: isize) {
        // What is typed is for the card that is selected.
        if self.editing.is_some() {
            return;
        }
        self.go((self.at.0, self.at.1.saturating_add_signed(lines.signum())));
    }

    fn poll(&mut self, _shown: bool) -> bool {
        let mut any = false;
        while let Some(news) = self.file.poll() {
            any = true;
            match news {
                News::Loaded(text) => self.reload(text),
                News::Conflict(text) => {
                    self.reload(text);
                    self.undo.clear();
                    self.note =
                        "somebody else changed the file, so your last change wasn't made".into();
                }
                News::Gone => {
                    self.note = "somebody deleted the file; a change here brings it back".into();
                }
                News::Unsaved(why) | News::Trouble(why) => self.note = format!("the file {why}"),
            }
        }
        any
    }

    fn close(&mut self) {
        if !self.file.is_gone() {
            let text = self.bare.as_ref().unwrap_or(&self.text);
            self.file.finish(text);
        }
    }
}

impl Board {
    /// The line of the selected card, from 1.
    fn line(&self) -> usize {
        let card = self
            .columns
            .get(self.at.0)
            .and_then(|c| c.cards.get(self.at.1));
        card.map_or(1, |c| c.lines.start + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::super::drawn;
    use super::super::project::tests::Sample;
    use super::*;

    const TODO: &str = "# Plan\n\n## Next\n\n- [ ] first\n- [ ] second thing that is long enough to wrap\n\n## Done\n\n- [x] old\n";

    fn board(p: &Sample) -> Board {
        std::fs::write(p.0.join("TODO.md"), TODO).unwrap();
        let mut b = Board::new(&p.0.join("src").to_string_lossy(), None);
        b.poll(true);
        b
    }

    fn press(b: &mut Board, key: Key, shift: bool) {
        b.key(
            &Press {
                key: &key,
                ctrl: false,
                alt: false,
                shift,
            },
            &mut Vec::new(),
        );
        while b.poll(true) {}
    }

    fn typed(b: &mut Board, text: &str) {
        text.chars()
            .for_each(|c| press(b, Key::Text(c.to_string()), false));
    }

    fn on_disk(p: &Sample) -> String {
        std::fs::read_to_string(p.0.join("TODO.md")).unwrap()
    }

    #[test]
    fn cards_are_moved_added_ticked_and_changed_in_the_file() {
        let p = Sample::new("board").with_git();
        let mut b = board(&p);
        let shown = drawn(&mut b, 8, 60);
        assert_eq!(shown[0], "Next  2                        Done  1");
        assert_eq!(shown[2], "□ first                        ■ old");
        assert_eq!(shown[3], "□ second thing that is long");
        press(&mut b, Key::Right, true);
        assert!(on_disk(&p).ends_with("## Done\n\n- [ ] first\n- [x] old\n"));
        assert_eq!(b.at, (1, 0));
        typed(&mut b, "u");
        assert_eq!(on_disk(&p), TODO);
        typed(&mut b, "l atwo words");
        press(&mut b, Key::Enter, false);
        assert!(on_disk(&p).ends_with("- [ ] old\n- [ ] two words\n"));
        press(&mut b, Key::Enter, false);
        typed(&mut b, "!");
        press(&mut b, Key::Enter, false);
        assert!(on_disk(&p).ends_with("- [ ] two words!\n"));
        typed(&mut b, "xuuuu");
        assert_eq!(on_disk(&p), TODO);
        typed(&mut b, "u");
        assert_eq!(b.note, "Nothing to undo");
    }

    #[test]
    fn a_file_of_very_many_cards_is_drawn_at_once() {
        let p = Sample::new("boardmany").with_git();
        let cards = 170_000;
        let text = format!("## Next\n\n{}- [ ] last\n", "- [ ]\n".repeat(cards));
        std::fs::write(p.0.join("TODO.md"), text).unwrap();
        let mut b = Board::new(&p.0.to_string_lossy(), None);
        b.poll(true);
        assert_eq!(b.columns[0].cards.len(), cards + 1);
        let began = std::time::Instant::now();
        press(&mut b, Key::End, false);
        for _ in 0..10 {
            assert!(drawn(&mut b, 40, 60).join("\n").contains("□ last"));
        }
        press(&mut b, Key::Home, false);
        drawn(&mut b, 40, 60);
        let took = began.elapsed();
        println!("{took:?}");
        assert!(took.as_secs() < 5, "{took:?}");
    }

    #[test]
    fn a_card_is_dragged_to_another_column() {
        let p = Sample::new("boarddrag").with_git();
        let mut b = board(&p);
        drawn(&mut b, 8, 60);
        b.click(2, 4, 1, &mut Vec::new());
        b.drag(2, 5, false);
        assert_eq!(b.drop, None);
        b.drag(6, 40, false);
        assert_eq!(
            drawn(&mut b, 8, 60)[3],
            "  enough to wrap               □ first"
        );
        assert_eq!(on_disk(&p), TODO);
        b.drag(6, 40, true);
        b.poll(true);
        assert!(on_disk(&p).ends_with("- [x] old\n- [ ] first\n"));
        // Below everything in its own column.
        drawn(&mut b, 8, 60);
        b.click(2, 40, 1, &mut Vec::new());
        b.drag(7, 40, true);
        b.poll(true);
        assert!(on_disk(&p).ends_with("- [ ] first\n- [x] old\n"));
    }

    #[test]
    fn what_somebody_else_wrote_is_kept() {
        let p = Sample::new("boardother").with_git();
        let mut b = board(&p);
        press(&mut b, Key::Down, false);
        let theirs = TODO.replace("- [ ] first\n", "- [ ] zero\n- [ ] first\n");
        std::fs::write(p.0.join("TODO.md"), &theirs).unwrap();
        press(&mut b, Key::Right, true);
        assert_eq!(on_disk(&p), theirs);
        assert!(b.note.contains("wasn't made") && b.cards(0) == 3);
        // Still on the same card, though it is further down now.
        std::fs::write(
            p.0.join("TODO.md"),
            theirs.replace("zero\n", "zero\n- [ ] half\n"),
        )
        .unwrap();
        b.go((0, 2));
        b.file.reload();
        b.poll(true);
        assert_eq!(b.at, (0, 3));
    }

    #[test]
    fn a_project_without_a_file_gets_one_with_its_first_card() {
        let p = Sample::new("boardnew").with_git();
        let mut b = Board::new(&p.0.join("src").to_string_lossy(), None);
        b.poll(true);
        assert!(drawn(&mut b, 3, 60)[0].contains("Press a"));
        typed(&mut b, "a");
        press(&mut b, Key::Escape, false);
        b.close();
        assert!(!p.0.join("TODO.md").exists());
        typed(&mut b, "aone");
        press(&mut b, Key::Enter, false);
        assert_eq!(
            on_disk(&p),
            "# To do\n\n## Next\n- [ ] one\n\n## Doing\n\n## Done\n"
        );
    }

    #[test]
    fn a_new_card_that_was_given_up_leaves_the_file_alone() {
        let p = Sample::new("boardcancel").with_git();
        let path = p.0.join("TODO.md");
        std::fs::write(&path, "# Only words\n").unwrap();
        let mut b = Board::new(&path.to_string_lossy(), None);
        b.poll(true);
        for end in [Key::Escape, Key::Enter] {
            typed(&mut b, "a");
            press(&mut b, end, false);
            assert!(b.columns.is_empty() && b.text == "# Only words\n");
        }
        typed(&mut b, "aone");
        b.close();
        assert_eq!(on_disk(&p), "# Only words\n");
        press(&mut b, Key::Enter, false);
        assert_eq!(on_disk(&p), "# Only words\n\n## Next\n- [ ] one\n");
        typed(&mut b, "u");
        assert_eq!(on_disk(&p), "# Only words\n");
    }

    #[test]
    fn what_is_typed_goes_to_the_card_it_was_started_on() {
        let p = Sample::new("boardwheel").with_git();
        let mut b = board(&p);
        press(&mut b, Key::Enter, false);
        b.scroll(1);
        typed(&mut b, "!");
        press(&mut b, Key::Enter, false);
        assert_eq!(on_disk(&p), TODO.replace("first", "first!"));
    }

    #[test]
    fn of_two_cards_that_say_the_same_the_near_one_stays_selected() {
        let p = Sample::new("boardsame").with_git();
        let mut b = board(&p);
        let same = "## A\n- [ ] x\n- [ ] y\n- [ ] x\n\n## B\n- [ ] x\n";
        std::fs::write(p.0.join("TODO.md"), same).unwrap();
        b.file.reload();
        b.poll(true);
        for at in [(0, 2), (1, 0)] {
            b.go(at);
            std::fs::write(p.0.join("TODO.md"), format!("{same}\nmore {at:?}\n")).unwrap();
            b.file.reload();
            b.poll(true);
            assert_eq!(b.at, at);
        }
    }

    #[test]
    fn a_deleted_file_stays_on_show_and_closing_does_not_bring_it_back() {
        let p = Sample::new("boardgone").with_git();
        let mut b = board(&p);
        std::fs::remove_file(p.0.join("TODO.md")).unwrap();
        b.file.reload();
        b.poll(true);
        assert!(b.cards(0) == 2 && b.note.contains("deleted"));
        b.close();
        assert!(!p.0.join("TODO.md").exists());
        typed(&mut b, " ");
        assert!(on_disk(&p).contains("- [x] first"));
    }
}
