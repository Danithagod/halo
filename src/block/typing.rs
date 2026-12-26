//! Writing Markdown: what Enter, Tab and the like do in lists, quotes, tables and code, and the
//! keys that make text bold and so on. Each is one step to undo.

use std::ops::Range;

use rune::TextEdit;
use rune_markdown::{Alignment, Event, Parser, Tag};

use super::doc::flipped;
use super::dress::{OPTIONS, bullet_len, line_end, line_start, opens_code, quote_len};
use super::tidy;

/// Put `to` in place of `range`, and the cursor at `at`.
pub fn replace(e: &mut TextEdit, range: Range<usize>, to: &str, at: usize) {
    e.undo_group(|e| {
        e.set_selection(range.start, range.end);
        e.insert(to);
        e.set_caret(at);
    });
    e.break_history_group();
}

/// Replace the whole text in one step, moving no more of it than has changed.
pub fn replace_all(e: &mut TextEdit, new: &str, at: usize) {
    let old = e.text.as_str();
    if old == new {
        return;
    }
    let same = |a: &str, b: &str| {
        let n = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
        (0..=n)
            .rev()
            .find(|i| a.is_char_boundary(*i) && b.is_char_boundary(*i))
            .unwrap_or(0)
    };
    let start = same(old, new);
    let (a, b) = (&old[start..], &new[start..]);
    let n = a
        .bytes()
        .rev()
        .zip(b.bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let end = (0..=n)
        .rev()
        .find(|i| a.is_char_boundary(a.len() - i) && b.is_char_boundary(b.len() - i))
        .unwrap_or(0);
    let (from, to) = (start..old.len() - end, start..new.len() - end);
    replace(e, from, &new[to], at.min(new.len()));
}

/// What a line starts with, before its text.
struct Start<'a> {
    /// The signs of quotes, and the space after them.
    quote: &'a str,
    indent: &'a str,
    /// `-` or `3.`
    bullet: &'a str,
    /// The box of a task, if it has one.
    task: bool,
    /// Where the text starts.
    text: usize,
}

fn start(line: &str) -> Start<'_> {
    let quote = quote_len(line);
    let rest = &line[quote..];
    let indent = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    let at = quote + indent;
    let n = bullet_len(&line[at..]).unwrap_or(0);
    let mut text = at + n;
    let mut task = false;
    if n > 0 {
        text += usize::from(line[text..].starts_with([' ', '\t']));
        let after = &line[text..];
        task = ["[ ]", "[x]", "[X]"].iter().any(|b| after.starts_with(b))
            && after[3..].chars().next().is_none_or(|c| c == ' ');
        if task {
            text += 3 + usize::from(after[3..].starts_with(' '));
        }
    }
    Start {
        quote: &line[..quote],
        indent: &line[quote..at],
        bullet: &line[at..at + n],
        task,
        text,
    }
}

/// The fence `at` is behind: where its line starts, its signs, and whether it is closed.
fn fence(text: &str, at: usize) -> Option<(usize, &str, bool)> {
    let mut open: Option<(usize, &str)> = None;
    let mut deep = 0;
    let mut from = 0;
    for line in text.split_inclusive('\n') {
        let end = from + line.len();
        let inner = &line[quote_len(line)..];
        let trimmed = inner.trim();
        let indent = inner.len() - inner.trim_start().len();
        let sign = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = sign.map_or(0, |s| trimmed.len() - trimmed.trim_start_matches(s).len());
        match open {
            None if from + line.trim_end_matches('\n').len() >= at => return None,
            None if opens_code(trimmed, run) => {
                (open, deep) = (Some((from, &trimmed[..run])), indent)
            }
            // The next one starts here, so this one was never closed.
            Some((line, signs)) if from >= at && run >= 3 && run < trimmed.len() => {
                return Some((line, signs, false));
            }
            Some((line, signs))
                if run >= signs.len()
                    && indent < deep + 4
                    && trimmed[run..].is_empty()
                    && trimmed.starts_with(signs) =>
            {
                if from >= at || end > at {
                    return (from >= at).then_some((line, signs, true));
                }
                open = None;
            }
            _ => {}
        }
        from = end;
    }
    open.map(|(line, signs)| (line, signs, false))
}

/// The lines of the table that `at` is in.
fn table(text: &str, at: usize) -> Option<(Range<usize>, Vec<Alignment>)> {
    let bar = |i: usize| text[i..line_end(text, i)].contains('|');
    let mut from = line_start(text, at);
    if !bar(from) {
        return None;
    }
    while from > 0 && bar(line_start(text, from - 1)) {
        from = line_start(text, from - 1);
    }
    let mut to = line_end(text, at);
    while to < text.len() && bar(to + 1) {
        to = line_end(text, to + 1);
    }
    Parser::new_ext(&text[from..to], OPTIONS)
        .into_offset_iter()
        .find_map(|(event, r)| match event {
            Event::Start(Tag::Table(a)) => {
                let start = line_start(text, from + r.start);
                let end = start + text[start..from + r.end].trim_end().len();
                (start..=end).contains(&at).then_some((start..end, a))
            }
            _ => None,
        })
}

/// Where the text of each cell of a row is, in bytes of `row`.
fn cell_ranges(row: &str) -> Vec<Range<usize>> {
    tidy::cells(&row[tidy::before_cells(row)..])
        .into_iter()
        .map(|c| {
            let at = c.as_ptr() as usize - row.as_ptr() as usize;
            at..at + c.len()
        })
        .collect()
}

/// Line the table up and go to the next cell, or the one before. Past the last one is a new row.
fn table_step(e: &mut TextEdit, forward: bool, down: bool) -> bool {
    let at = e.range().1;
    let Some((all, alignments)) = table(&e.text, at) else {
        return false;
    };
    let text = &e.text[all.clone()];
    let mut rows: Vec<String> = text.split('\n').map(str::to_string).collect();
    let row = text[..at - all.start].matches('\n').count();
    let within = at - line_start(&e.text, at);
    let cell = cell_ranges(&rows[row])
        .iter()
        .take_while(|c| c.end < within)
        .count();
    let columns = alignments.len().max(1);
    let cell = cell.min(columns - 1);
    // The line under the head is no row to write in.
    let next = |row: usize| if row == 1 { 2 } else { row };
    let (row, cell) = if down {
        (next(row + 1), 0)
    } else if forward {
        if cell + 1 < columns && row != 1 {
            (row, cell + 1)
        } else {
            (next(row + 1), 0)
        }
    } else if cell > 0 {
        (row, cell - 1)
    } else if row == 0 {
        (0, 0)
    } else {
        (if row <= 2 { 0 } else { row - 1 }, columns - 1)
    };
    if row >= rows.len() {
        let first = &rows[0];
        let before = &first[..quote_len(first)];
        let indent = tidy::before_cells(first) - before.len();
        rows.push(format!(
            "{before}{}|{}",
            " ".repeat(indent),
            "  |".repeat(columns)
        ));
    }
    let lines: Vec<&str> = rows.iter().map(String::as_str).collect();
    let Some(new) = tidy::lined_up(&lines, &alignments) else {
        return false;
    };
    let line: usize = new.split('\n').take(row).map(|l| l.len() + 1).sum();
    let end = line_end(&new, line);
    let range = nth_cell(&new[line..end], cell);
    let (from, to) = (all.start + line + range.start, all.start + line + range.end);
    e.undo_group(|e| {
        e.set_selection(all.start, all.end);
        e.insert(&new);
        // The text of the cell is selected, so that typing replaces it, as in a spreadsheet.
        e.set_selection(from, to);
    });
    e.break_history_group();
    true
}

/// Where to write in the `n`th cell of a row that is lined up.
fn nth_cell(row: &str, n: usize) -> Range<usize> {
    let first = row.find('|').unwrap_or(0);
    let mut bars = Vec::new();
    let mut escaped = false;
    for (i, b) in row.bytes().enumerate().skip(first) {
        if b == b'|' && !escaped {
            bars.push(i);
        }
        escaped = b == b'\\' && !escaped;
    }
    let from = bars.get(n).map_or(row.len(), |i| i + 1);
    let to = bars.get(n + 1).copied().unwrap_or(row.len()).max(from);
    let words = row[from..to].trim();
    if words.is_empty() {
        let at = (from + 1).min(to);
        return at..at;
    }
    let at = words.as_ptr() as usize - row.as_ptr() as usize;
    at..at + words.len()
}

/// Start a new line below the start of this one.
fn enter_below(e: &mut TextEdit) -> bool {
    let from = e.focus;
    let first = line_start(&e.text, from);
    let line = &e.text[first..line_end(&e.text, first)];
    let quote = quote_len(line);
    let indent = line[quote..].len() - line[quote..].trim_start_matches([' ', '\t']).len();
    let before = line[..(quote + indent).min(from - first)].to_string();
    if before.is_empty() {
        return false;
    }
    let new = format!("\n{before}");
    replace(e, from..from, &new, from + new.len());
    true
}

/// A new line that goes on with what this one is. `false` when it is a plain one.
pub fn enter(e: &mut TextEdit, markdown: bool) -> bool {
    let (from, to) = e.range();
    if from != to || e.has_extra_carets() {
        return false;
    }
    if !markdown || fence(&e.text, from).is_some() {
        return enter_below(e);
    }
    let text = &e.text;
    let (first, last) = (line_start(text, from), line_end(text, from));
    let line = &text[first..last];
    // A fence that was just written gets its other end.
    let s = start(line);
    let body = &line[quote_len(line)..];
    let trimmed = body.trim_start_matches([' ', '\t']);
    let signs: String = trimmed.chars().take_while(|c| *c == '`').collect();
    if from == last && signs.len() >= 3 && !trimmed[signs.len()..].contains('`') {
        if fence(text, last + 1).is_some_and(|f| f.0 == first && !f.2) {
            let before = format!("{}{}", s.quote, &body[..body.len() - trimmed.len()]);
            let new = format!("\n{before}\n{before}{signs}");
            let at = from + 1 + before.len();
            replace(e, from..from, &new, at);
            return true;
        }
        return false;
    }
    if from == last && table_enter(e, first..last) {
        return true;
    }
    let text = &e.text;
    let line = &text[first..last];
    let s = start(line);
    let empty = line[s.text..].trim().is_empty();
    if s.bullet.is_empty() {
        if s.quote.is_empty() || from < first + s.quote.len() {
            return false;
        }
        if empty {
            // An empty line ends the quote.
            replace(e, first..last, "", first);
            return true;
        }
        let new = format!("\n{}{}", s.quote, s.indent);
        replace(e, from..from, &new, from + new.len());
        return true;
    }
    if from < first + s.text {
        return false;
    }
    if empty {
        // An empty item ends the list, or goes back to the one it is in.
        if !outdent_line(e, first) {
            let quote = s_quote(&e.text[first..]);
            replace(
                e,
                first..line_end(&e.text, first),
                &quote,
                first + quote.len(),
            );
        }
        return true;
    }
    let number: Option<u64> = s.bullet[..s.bullet.len() - 1].parse().ok();
    let bullet = match number {
        Some(n) => format!("{}{}", n + 1, &s.bullet[s.bullet.len() - 1..]),
        None => s.bullet.to_string(),
    };
    let task = if s.task { "[ ] " } else { "" };
    let new = format!("\n{}{}{bullet} {task}", s.quote, s.indent);
    let spaces = line[from - first..].len() - line[from - first..].trim_start_matches(' ').len();
    let at = from + new.len();
    e.undo_group(|e| {
        replace(e, from..from + spaces, &new, at);
        if number.is_some() {
            count_on(e, at);
        }
    });
    e.break_history_group();
    true
}

fn s_quote(line: &str) -> String {
    line[..quote_len(line)].to_string()
}

/// Enter at the end of a row: the next row, or the line under the head of a new table.
fn table_enter(e: &mut TextEdit, line: Range<usize>) -> bool {
    if table(&e.text, line.end).is_some() {
        let row = &e.text[line.clone()];
        let empty = tidy::cells(&row[quote_len(row)..])
            .iter()
            .all(|c| c.is_empty());
        if empty {
            // An empty row ends the table.
            replace(e, line.clone(), "", line.start);
            return true;
        }
        return table_step(e, true, true);
    }
    let row = &e.text[line.clone()];
    let before = &row[..quote_len(row)];
    let body = row[before.len()..].trim();
    if !(body.len() > 2 && body.starts_with('|') && body.ends_with('|')) {
        return false;
    }
    let columns = tidy::cells(body).len();
    let new = format!(
        "\n{before}|{}\n{before}|{}",
        " --- |".repeat(columns),
        "  |".repeat(columns)
    );
    let at = line.end + new.len() - 3 * columns + 1;
    let all = e.text.len();
    e.undo_group(|e| {
        replace(e, line.end..line.end, &new, at);
        // It belongs to a table now, whose columns line up.
        if let Some((range, alignments)) = table(&e.text, at) {
            let rows: Vec<&str> = e.text[range.clone()].split('\n').collect();
            if let Some(new) = tidy::lined_up(&rows, &alignments) {
                let last = range.start + new.rfind('\n').map_or(0, |i| i + 1);
                let first = nth_cell(&new[last - range.start..], 0).start;
                replace(e, range, &new, last + first);
            }
        }
    });
    e.break_history_group();
    e.text.len() > all
}

/// Number the items after the one at `at`, up to the end of their list.
fn count_on(e: &mut TextEdit, at: usize) {
    let caret = e.focus;
    let first = line_start(&e.text, at);
    let line = &e.text[first..line_end(&e.text, first)];
    let s = start(line);
    let (indent, quote) = (s.indent.len(), s.quote.to_string());
    let Some((mut number, sign)) = s
        .bullet
        .split_at_checked(s.bullet.len().saturating_sub(1))
        .and_then(|(n, sign)| Some((n.parse::<u64>().ok()?, sign.to_string())))
    else {
        return;
    };
    let mut from = line_end(&e.text, first) + 1;
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    while from < e.text.len() {
        let end = line_end(&e.text, from);
        let line = &e.text[from..end];
        let s = start(line);
        let deeper = s.indent.len() > indent;
        if line.trim().is_empty() || s.quote != quote || (!deeper && s.indent.len() < indent) {
            break;
        }
        if !deeper {
            let Some(old) = s
                .bullet
                .strip_suffix(sign.as_str())
                .filter(|n| n.parse::<u64>().is_ok())
            else {
                break;
            };
            number += 1;
            let at = from + s.quote.len() + s.indent.len();
            // A wider number would move what is below it: that is for tidying up.
            if old.len() == number.to_string().len() {
                edits.push((at..at + old.len(), number.to_string()));
            }
        }
        from = end + 1;
    }
    for (range, to) in edits {
        if e.text[range.clone()] != to {
            e.set_selection(range.start, range.end);
            e.insert(&to);
        }
    }
    e.set_caret(caret);
}

/// Bytes the text of the item above is in from the edge, for the one at `first` to go under it.
fn under(text: &str, first: usize) -> Option<usize> {
    let here = start(&text[first..line_end(text, first)]);
    let mut at = first;
    let mut gap = false;
    while at > 0 {
        at = line_start(text, at - 1);
        let line = &text[at..line_end(text, at)];
        let s = start(line);
        if s.quote.trim_end() != here.quote.trim_end() {
            return None;
        }
        // There may be space between the items, but no other text.
        if line[s.quote.len()..].trim().is_empty() {
            gap = true;
            continue;
        }
        if gap && s.bullet.is_empty() && s.indent.is_empty() {
            return None;
        }
        if !s.bullet.is_empty() && s.indent.len() <= here.indent.len() {
            return Some(s.indent.len() + s.bullet.len() + 1);
        }
    }
    None
}

fn set_indent(e: &mut TextEdit, first: usize, to: usize) {
    let end = line_end(&e.text, first);
    let s = start(&e.text[first..end]);
    let from = first + s.quote.len();
    let old = s.indent.len();
    let quote = s.quote.trim_end().to_string();
    let caret = e.focus.max(from + old) - old + to;
    // What belongs to the item moves along.
    let mut lines = vec![from];
    let mut at = end + 1;
    while at < e.text.len() {
        let end = line_end(&e.text, at);
        let s = start(&e.text[at..end]);
        // A paragraph below an empty line is part of it as well.
        if !e.text[at + s.quote.len()..end].trim().is_empty() {
            if s.indent.len() <= old || s.quote.trim_end() != quote {
                break;
            }
            lines.push(at + s.quote.len());
        }
        at = end + 1;
    }
    for at in lines.into_iter().rev() {
        if to > old {
            e.set_caret(at);
            e.insert(&" ".repeat(to - old));
        } else {
            e.set_selection(at, at + (old - to));
            e.insert("");
        }
    }
    e.set_caret(caret);
}

/// Take the item on the line at `first` out of the one it is in.
fn outdent_line(e: &mut TextEdit, first: usize) -> bool {
    let text = &e.text;
    let here = start(&text[first..line_end(text, first)]);
    let indent = here.indent.len();
    if here.bullet.is_empty() || indent == 0 {
        return false;
    }
    let mut to = 0;
    let mut at = first;
    while at > 0 {
        at = line_start(text, at - 1);
        let line = &text[at..line_end(text, at)];
        let s = start(line);
        if !s.bullet.is_empty() && s.indent.len() < indent {
            to = s.indent.len();
            break;
        }
    }
    e.undo_group(|e| set_indent(e, first, to));
    e.break_history_group();
    true
}

/// Tab and Shift+Tab: deeper into a list and out of it, or to another cell.
pub fn tab(e: &mut TextEdit, back: bool, markdown: bool) {
    if e.has_extra_carets() {
        return;
    }
    let (from, to) = e.range();
    let first = line_start(&e.text, from);
    if e.text[from..to].contains('\n') {
        return shift_lines(e, back);
    }
    if markdown && fence(&e.text, from).is_none() {
        if table_step(e, !back, false) {
            return;
        }
        if !start(&e.text[first..line_end(&e.text, first)])
            .bullet
            .is_empty()
        {
            if back {
                outdent_line(e, first);
            } else if let Some(to) = under(&e.text, first)
                && to > start(&e.text[first..line_end(&e.text, first)]).indent.len()
            {
                e.undo_group(|e| set_indent(e, first, to));
                e.break_history_group();
            }
            return;
        }
    }
    if back {
        shift_lines(e, true);
    } else {
        e.insert("    ");
    }
}

/// Move the selected lines in or out.
fn shift_lines(e: &mut TextEdit, back: bool) {
    let (from, to) = e.range();
    let first = line_start(&e.text, from);
    // A selection up to the start of a line doesn't take that line.
    let last = if to > from && e.text[..to].ends_with('\n') {
        to - 1
    } else {
        to
    };
    let end = line_end(&e.text, last);
    let step = if start(&e.text[first..line_end(&e.text, first)])
        .bullet
        .is_empty()
    {
        4
    } else {
        2
    };
    let mut new = Vec::new();
    for line in e.text[first..end].split('\n') {
        let spaces = line.len() - line.trim_start_matches(' ').len();
        new.push(if back {
            line[spaces.min(step)..].to_string()
        } else if line.is_empty() {
            String::new()
        } else {
            format!("{}{line}", " ".repeat(step))
        });
    }
    let new = new.join("\n");
    if new == e.text[first..end] {
        return;
    }
    let one = from == to;
    let at = (from + new.len()).saturating_sub(end - first).max(first);
    e.undo_group(|e| {
        e.set_selection(first, end);
        e.insert(&new);
        if one {
            e.set_caret(at);
        } else {
            e.set_selection(first, first + new.len());
        }
    });
    e.break_history_group();
}

/// Backspace right after a bullet takes the bullet away. `false` when it is a plain one.
pub fn backspace(e: &mut TextEdit) -> bool {
    let (from, to) = e.range();
    if from != to || e.has_extra_carets() || fence(&e.text, from).is_some() {
        return false;
    }
    let first = line_start(&e.text, from);
    let line = &e.text[first..line_end(&e.text, first)];
    let s = start(line);
    if s.bullet.is_empty() || from != first + s.text {
        return false;
    }
    let at = first + s.quote.len() + s.indent.len();
    replace(e, at..from, "", at);
    true
}

/// Put signs around the selection or the word at the cursor, or take them away.
pub fn wrap(e: &mut TextEdit, sign: &str) {
    if e.has_extra_carets() {
        return;
    }
    let n = sign.len();
    let (mut from, mut to) = e.range();
    if from == to {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let left = e.text[..from].trim_end_matches(word).len();
        let right = e.text.len() - e.text[to..].trim_start_matches(word).len();
        (from, to) = (left, right);
    }
    let picked = &e.text[from..to];
    // Signs around spaces wouldn't be signs.
    let lead = picked.len() - picked.trim_start().len();
    from += lead;
    to = from + picked.trim().len();
    let (before, after) = (&e.text[..from], &e.text[to..]);
    let c = sign.chars().next().unwrap_or(' ');
    let run = |left: usize, right: usize| match n {
        // `**` around something isn't `*` around it, but `***` is both.
        1 => left == right && left % 2 == 1,
        _ => left >= n && right >= n,
    };
    let left = before.len() - before.trim_end_matches(c).len();
    let right = after.len() - after.trim_start_matches(c).len();
    if run(left, right) && !(from == to && left == n && n == 1 && sign == "*") {
        let inner = e.text[from..to].to_string();
        let start = from - n;
        e.undo_group(|e| {
            e.set_selection(start, to + n);
            e.insert(&inner);
            e.set_selection(start, start + inner.len());
        });
    } else {
        let new = format!("{sign}{}{sign}", &e.text[from..to]);
        e.undo_group(|e| {
            e.set_selection(from, to);
            e.insert(&new);
            e.set_selection(from + n, to + n);
        });
    }
    e.break_history_group();
}

/// A sign typed over a selection goes around it. `false` when it is only typed.
pub fn around(e: &mut TextEdit, sign: &str) -> bool {
    let (from, to) = e.range();
    let close = match sign {
        "*" | "_" | "`" | "~" => sign,
        "[" => "]",
        "(" => ")",
        _ => return false,
    };
    if from == to || e.has_extra_carets() || e.text[from..to].contains('\n') {
        return false;
    }
    let new = format!("{sign}{}{close}", &e.text[from..to]);
    e.undo_group(|e| {
        e.insert(&new);
        e.set_selection(from + 1, to + 1);
    });
    e.break_history_group();
    true
}

/// Put in a text from elsewhere. An address over a selection makes that a link.
pub fn paste(e: &mut TextEdit, text: &str, markdown: bool) {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let keep = |c: &char| matches!(c, '\n' | '\t') || !c.is_control();
    let text: String = text.chars().filter(keep).collect();
    let (from, to) = e.range();
    if markdown && from != to && !e.has_extra_carets() && is_url(text.trim()) {
        return link(e, text.trim());
    }
    e.undo_group(|e| e.insert(&text));
    e.break_history_group();
}

/// Whether `text` is one address.
pub fn is_url(text: &str) -> bool {
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|p| text.len() > p.len() && text.starts_with(p))
        && !text.contains(char::is_whitespace)
}

/// Make the selection a link to `url`, with the cursor where what is missing goes.
pub fn link(e: &mut TextEdit, url: &str) {
    let (from, to) = e.range();
    let picked = e.text[from..to].replace('\n', " ");
    let (words, url) = if url.is_empty() && is_url(&picked) {
        (String::new(), picked)
    } else {
        (picked, url.to_string())
    };
    let new = format!("[{words}]({url})");
    let at = if words.is_empty() {
        from + 1
    } else if url.is_empty() {
        from + words.len() + 3
    } else {
        from + new.len()
    };
    replace(e, from..to, &new, at);
}

/// Make the line a heading of this level, or plain text.
pub fn heading(e: &mut TextEdit, level: usize) {
    let caret = e.range().1;
    let first = line_start(&e.text, caret);
    let line = &e.text[first..line_end(&e.text, first)];
    let signs = line.len() - line.trim_start_matches('#').len();
    let is = signs <= 6 && line[signs..].starts_with(' ');
    let old = if is && signs > 0 {
        line.len() - line[signs..].trim_start().len()
    } else {
        0
    };
    let new = if level == 0 || (is && signs == level) {
        String::new()
    } else {
        format!("{} ", "#".repeat(level))
    };
    let at = (caret.max(first + old) - old) + new.len();
    replace(e, first..first + old, &new, at);
}

/// Tick the box on this line, or give it one.
pub fn task(e: &mut TextEdit) {
    let caret = e.range().1;
    let first = line_start(&e.text, caret);
    let line = &e.text[first..line_end(&e.text, first)];
    let s = start(line);
    let at = first + s.quote.len() + s.indent.len();
    if s.task {
        let mark = at + s.bullet.len() + 1;
        flip(e, mark);
    } else if s.bullet.is_empty() {
        replace(e, at..at, "- [ ] ", caret.max(at) + 6);
    } else {
        let after = first + s.text;
        replace(e, after..after, "[ ] ", caret.max(after) + 4);
    }
}

/// Tick the box at `mark`, or take the tick away. The cursor stays.
pub fn flip(e: &mut TextEdit, mark: usize) -> bool {
    let Some(to) = flipped(&e.text, mark) else {
        return false;
    };
    let caret = e.focus;
    replace(e, mark..mark + 3, to, caret);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A field with `|` where the cursor is, or two around what is selected (`¦` in tables).
    fn at(text: &str) -> TextEdit {
        let sign = if text.contains('¦') { '¦' } else { '|' };
        let first = text.find(sign).expect("a cursor");
        let plain = text.replacen(sign, "", 1);
        let second = plain.find(sign).unwrap_or(first);
        let mut e = TextEdit::new(plain.replacen(sign, "", 1));
        e.set_selection(first, second);
        e
    }

    fn shown(e: &TextEdit, sign: char) -> String {
        let (from, to) = e.range();
        let mut out = e.text.clone();
        if from != to {
            out.insert(to, sign);
        }
        out.insert(from, sign);
        out
    }

    #[track_caller]
    fn check(from: &str, f: impl Fn(&mut TextEdit), to: &str) {
        let mut e = at(from);
        let before = e.text.clone();
        f(&mut e);
        let sign = if from.contains('¦') { '¦' } else { '|' };
        assert_eq!(shown(&e, sign), to);
        if e.text != before {
            e.undo();
            assert_eq!(e.text, before, "one step to undo");
        }
    }

    fn enter_key(e: &mut TextEdit) {
        if !enter(e, true) {
            e.insert("\n");
        }
    }

    #[test]
    fn enter_goes_on_with_lists_and_quotes() {
        check("- a|", enter_key, "- a\n- |");
        check("- a| b", enter_key, "- a\n- |b");
        check("  * a|", enter_key, "  * a\n  * |");
        check("- [x] a|", enter_key, "- [x] a\n- [ ] |");
        check(
            "1. a|\n2. b\n   - x\n3. c\n\n4. d",
            enter_key,
            "1. a\n2. |\n3. b\n   - x\n4. c\n\n4. d",
        );
        check("> a|", enter_key, "> a\n> |");
        check("> - a|", enter_key, "> - a\n> - |");
        check("- a\n- |", enter_key, "- a\n|");
        check("- a\n  - |", enter_key, "- a\n- |");
        check("> a\n> |", enter_key, "> a\n|");
        check("text|", enter_key, "text\n|");
        check("|- a", enter_key, "\n|- a");
        check("-| a", enter_key, "-\n| a");
    }

    #[test]
    fn code_is_closed_and_keeps_its_indent() {
        check("```rust|", enter_key, "```rust\n|\n```");
        check("- a\n  ```|", enter_key, "- a\n  ```\n  |\n  ```");
        check(
            "```rust|\n\n```js\nx\n```",
            enter_key,
            "```rust\n|\n```\n\n```js\nx\n```",
        );
        check("```\n    a|\n```", enter_key, "```\n    a\n    |\n```");
        check("```\n- a|\n```", enter_key, "```\n- a\n|\n```");
        check(
            "```rust|\nlet a;\n```",
            enter_key,
            "```rust\n|\nlet a;\n```",
        );
        check("```\na\n```|", enter_key, "```\na\n```\n|");
        check("```\n|\n```", |e| tab(e, false, true), "```\n    |\n```");
    }

    #[test]
    fn tables_grow_and_line_up() {
        check(
            "| a | long |¦",
            enter_key,
            "| a   | long |\n| --- | ---- |\n| ¦    |      |",
        );
        let t = "|a|b|\n|-|-|\n|1|2¦|";
        check(
            t,
            |e| tab(e, false, true),
            "| a   | b   |\n| --- | --- |\n| 1   | 2   |\n| ¦    |     |",
        );
        check(
            t,
            |e| tab(e, true, true),
            "| a   | b   |\n| --- | --- |\n| ¦1¦   | 2   |",
        );
        check(
            "|a¦|b|\n|-|-|\n|1|2|",
            |e| tab(e, false, true),
            "| a   | ¦b¦   |\n| --- | --- |\n| 1   | 2   |",
        );
        check(
            "|a|b¦|\n|-|-|\n|1|2|",
            |e| tab(e, false, true),
            "| a   | b   |\n| --- | --- |\n| ¦1¦   | 2   |",
        );
        check(
            "|a|\n|-|\n|1|¦",
            enter_key,
            "| a   |\n| --- |\n| 1   |\n| ¦    |",
        );
        check("|a|\n|-|\n|1|\n| |¦", enter_key, "|a|\n|-|\n|1|\n¦");
        check("|a|¦\n|-|\n|1|", enter_key, "| a   |\n| --- |\n| ¦1¦   |");
    }

    #[test]
    fn tab_moves_items_with_what_is_in_them() {
        check(
            "- a\n- b|\n  - c\n- d",
            |e| tab(e, false, true),
            "- a\n  - b|\n    - c\n- d",
        );
        check("1. a\n2. b|", |e| tab(e, false, true), "1. a\n   2. b|");
        check(
            "- a\n  - b|\n    - c",
            |e| tab(e, true, true),
            "- a\n- b|\n  - c",
        );
        check("- a|", |e| tab(e, false, true), "- a|");
        check("- a\n  - b|", |e| tab(e, false, true), "- a\n  - b|");
        check("|a\nb|\nc", |e| tab(e, false, true), "|    a\n    b|\nc");
        check("|    a\n  b\n|c", |e| tab(e, true, true), "|a\nb|\nc");
        check("a|", |e| tab(e, false, true), "a    |");
    }

    #[test]
    fn signs_go_around_words_and_away_again() {
        check("a wo|rd b", |e| wrap(e, "**"), "a **|word|** b");
        check("a **wo|rd** b", |e| wrap(e, "**"), "a |word| b");
        check("a | b", |e| wrap(e, "**"), "a **|** b");
        check("|a b |c", |e| wrap(e, "*"), "*|a b|* c");
        check("**wo|rd**", |e| wrap(e, "*"), "***|word|***");
        check("***wo|rd***", |e| wrap(e, "*"), "**|word|**");
        check("`a|`", |e| wrap(e, "`"), "|a|");
        check("a |b| c", |e| link(e, ""), "a [b](|) c");
        check("|b|", |e| link(e, "https://a.b"), "[b](https://a.b)|");
        check("|https://a.b|", |e| link(e, ""), "[|](https://a.b)");
        check("a |b| c", |e| assert!(around(e, "*")), "a *|b|* c");
        check("|b|", |e| assert!(around(e, "[")), "[|b|]");
        assert!(!around(&mut at("a|"), "*") && !around(&mut at("|a|"), "x"));
        check(
            "|b| c",
            |e| paste(e, "https://a.b\n", true),
            "[b](https://a.b)| c",
        );
        check("a|", |e| paste(e, "x\r\n\ty\u{7}", true), "ax\n\ty|");
        assert!(is_url("https://a.b") && !is_url("https://") && !is_url("https://a b"));
    }

    #[test]
    fn headings_boxes_and_bullets_come_and_go() {
        check("a|b", |e| heading(e, 2), "## a|b");
        check("## a|b", |e| heading(e, 2), "a|b");
        check("## a|b", |e| heading(e, 1), "# a|b");
        check("#|# ab", |e| heading(e, 0), "|ab");
        check("a|b", task, "- [ ] a|b");
        check("- a|b", task, "- [ ] a|b");
        check("- [ ] a|b", task, "- [x] a|b");
        check("> 1. [x] a|", task, "> 1. [ ] a|");
        let back = |e: &mut TextEdit| assert!(backspace(e));
        check("- |a", back, "|a");
        check("  - [ ] |a", back, "  |a");
        assert!(!backspace(&mut at("- a|")));
        assert!(!backspace(&mut at("a|")));
    }

    #[test]
    fn only_what_changed_is_replaced() {
        let mut e = at("one é two| three");
        replace_all(&mut e, "one ü two three", 10);
        assert_eq!(shown(&e, '|'), "one ü two| three");
        e.undo();
        assert_eq!(e.text, "one é two three");
    }

    #[test]
    fn tab_takes_everything_of_an_item_along() {
        let deeper = |e: &mut TextEdit| tab(e, false, true);
        let out = |e: &mut TextEdit| tab(e, true, true);
        let (flat, deep) = (
            "- a\n- b|\n\n  more\n\n  - c\n\nend",
            "- a\n  - b|\n\n    more\n\n    - c\n\nend",
        );
        check(flat, deeper, deep);
        check(deep, out, flat);
        check("- a\n\n- b|", deeper, "- a\n\n  - b|");
        check("- a\n\n  - b|", out, "- a\n\n- b|");
        check("- a\n\ntext\n\n- b|", deeper, "- a\n\ntext\n\n- b|");
    }

    #[test]
    fn tab_goes_through_tables_in_lists_and_quotes() {
        let next = |e: &mut TextEdit| tab(e, false, true);
        check(
            "- | a¦ | b |\n  | - | - |\n  | c | d |",
            next,
            "- | a   | ¦b¦   |\n  | --- | --- |\n  | c   | d   |",
        );
        check(
            "> | a | b |\n> | - | - |\n> | c¦ | d |",
            next,
            "> | a   | b   |\n> | --- | --- |\n> | c   | ¦d¦   |",
        );
    }

    #[test]
    fn only_real_fences_are_code() {
        assert!(fence("```a`b\nx", 8).is_none());
        assert!(fence("```\n    ```\nx", 13).is_some());
        assert!(fence("```\n   ```\nx", 12).is_none());
    }
}
