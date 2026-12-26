//! The question card: what is about to happen, the text it is about, and the answers.

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonSkin, ButtonVariant, Dialog};

use crate::app::State;
use crate::block::width;
use crate::plain::is_hidden;
use crate::terminal::paste;
use crate::theme::{self, space};

/// The text is shown in rows of this many cells, so that the question always fits in the window.
/// Whoever wrote it could push the buttons out of sight otherwise.
const COLS: usize = 58;
/// Rows of the whole text, and of one line of it.
const ROWS: usize = 12;
const LINE_ROWS: usize = 3;

/// The start of `text`, in rows, with the number of the line at its first row, and how many lines
/// are left out. Characters that can't be seen are made visible.
fn preview(text: &str) -> (Vec<(Option<usize>, String)>, usize) {
    let mut out = Vec::new();
    let mut lines = paste::lines(text).enumerate();
    let mut left = 0;
    for (n, line) in lines.by_ref() {
        let rows = rows(line);
        if out.len() + rows.len() > ROWS {
            left = 1;
            break;
        }
        let first = std::iter::once(Some(n + 1)).chain(std::iter::repeat(None));
        out.extend(first.zip(rows));
    }
    (out, left + lines.count())
}

/// A line in rows. Of a long one the end is shown too, where what matters can be.
fn rows(line: &str) -> Vec<String> {
    let seen = |c| if is_hidden(c) { '\u{FFFD}' } else { c };
    // Many marks on one letter take no cells, but room.
    let cells = |c| width(c).max(1);
    let mut rows = Vec::new();
    let (mut row, mut used) = (String::new(), 0);
    for c in line.chars().map(seen) {
        used += cells(c);
        if used > COLS {
            rows.push(std::mem::take(&mut row));
            used = cells(c);
            if rows.len() == LINE_ROWS {
                rows.pop();
                let mut room = COLS - 2;
                let end = line.char_indices().rev().take_while(|(_, c)| {
                    let left = room.checked_sub(cells(seen(*c)));
                    room = left.unwrap_or(0);
                    left.is_some()
                });
                let end = end.last().map_or("", |(at, _)| &line[at..]);
                rows.push(
                    end.chars()
                        .map(seen)
                        .fold("… ".into(), |mut row: String, c| {
                            row.push(c);
                            row
                        }),
                );
                return rows;
            }
        }
        row.push(c);
    }
    rows.push(row);
    rows
}

pub fn dialog(s: &State, layer: &mut Vec<El>) {
    let Some(question) = &s.confirm else {
        return;
    };
    let k = theme::kit();
    let mut card = col().w_full().gap(space::L).child(
        text(question.body())
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .wrap()
            .w_full(),
    );
    if !question.text().is_empty() {
        let (rows, left) = preview(question.text());
        let line = |at: Option<usize>, l: String, ink| {
            let at = at.map_or(String::new(), |n| n.to_string());
            row()
                .w_full()
                .h(theme::TERM_STYLE.line_height)
                .clip_rounded(0.0)
                .child(
                    el().w(24.0)
                        .child(text(at).font(theme::TERM_STYLE).color(k.c.text_faint)),
                )
                .child(text(l).font(theme::TERM_STYLE).color(ink))
        };
        let more = (left > 0).then(|| {
            let lines = if left == 1 { "line" } else { "lines" };
            line(None, format!("… {left} more {lines}"), k.c.text_muted)
        });
        let lines = (rows.into_iter()).map(|(at, l)| line(at, l, k.c.text_base));
        card = card.child(
            col()
                .w_full()
                .min_w(0.0)
                .px(space::L)
                .py(space::M)
                .fill(theme::term().bg)
                .border(1.0, k.c.border_muted)
                .children(lines.chain(more)),
        );
    }
    let mut buttons = row().w_full().gap(space::M).justify_end().child(
        Button::new("Cancel")
            .variant(ButtonVariant::Ghost)
            .shortcut("Esc")
            .on_press(|s: &mut State, tx: &mut Tx| s.confirm_no(tx))
            .build(k),
    );
    if let Some((label, key)) = question.other() {
        buttons = buttons.child(
            Button::new(label)
                .variant(ButtonVariant::Neutral)
                .shortcut(key.to_ascii_uppercase().to_string())
                .on_press(|s: &mut State, tx: &mut Tx| s.confirm_other(tx))
                .build(k),
        );
    }
    let red = question.deletes();
    buttons = buttons.child(
        Button::new(question.yes())
            .variant(ButtonVariant::Contrast)
            .skin_with(move |skin| {
                let flat = ButtonSkin {
                    sheen: None,
                    shadows: Vec::new(),
                    ..skin
                };
                if !red {
                    return flat;
                }
                ButtonSkin {
                    fill: k.c.danger.fg,
                    ink: k.c.bg_base,
                    ..flat
                }
            })
            .shortcut("Enter")
            .on_press(|s: &mut State, tx: &mut Tx| s.confirm_yes(tx))
            .build(k),
    );
    Dialog::new("confirm-card", question.title())
        .open(true)
        .width(560.0)
        .fit()
        .body_padded(true)
        .child(card.child(buttons))
        .on_close_tx(|s: &mut State, tx: &mut Tx| s.confirm_no(tx))
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows_of(text: &str) -> Vec<String> {
        preview(text).0.into_iter().map(|(_, row)| row).collect()
    }

    #[test]
    fn the_preview_is_short_and_shows_hidden_characters() {
        let text = (0..20).map(|i| format!("line {i}\n")).collect::<String>();
        let (rows, left) = preview(&text);
        assert_eq!((rows.len(), left), (ROWS, 20 - ROWS));
        assert_eq!(rows[1], (Some(2), "line 1".into()));
        assert_eq!(rows_of("a\u{1b}[31mb"), ["a\u{FFFD}[31mb"]);
        assert_eq!(rows_of("a\u{202e}b"), ["a\u{FFFD}b"]);
        // What runs a line begins a new one.
        assert_eq!(rows_of("a\rb\r\nc\n"), ["a", "b", "c"]);
        assert_eq!(rows_of("\u{301}".repeat(1000).as_str()).len(), LINE_ROWS);
    }

    #[test]
    fn long_lines_do_not_push_the_answers_away() {
        let long = format!("{}; rm -r x", "x".repeat(500));
        let rows = rows_of(&long);
        assert_eq!(rows.len(), LINE_ROWS);
        assert!(rows.iter().all(|r| r.chars().count() == COLS));
        assert!(rows[2].starts_with("… x") && rows[2].ends_with("xxx; rm -r x"));
        // What just fits is whole.
        let full = "é".repeat(COLS * LINE_ROWS);
        assert_eq!(rows_of(&full).concat(), full);
        assert_eq!(rows_of(&"日".repeat(COLS)).len(), 2);
        // A line that follows is never a row of the one before it, whatever its spaces are.
        let (rows, left) = preview(&format!("{long}\n").repeat(9));
        assert_eq!((rows.len(), left), (ROWS, 5));
        let numbers: Vec<_> = rows.iter().filter_map(|(n, _)| *n).collect();
        assert_eq!(numbers, [1, 2, 3, 4]);
    }
}
