//! What one command printed, as a table or a tree (see [`lens`]), or as it was.

use std::path::Path;

use rune::Key;

use super::edit::wrap;
use super::lens::{Report, Row};
use super::{
    Ask, Block, Canvas, Fill, Paint, Press, Span, Tone, fit, keep_in_view, paths, span, text_width,
};
use crate::hints::{Hints, key};

/// The most a column takes, except for the last one.
const COLUMN: usize = 48;

#[derive(Default)]
pub struct Output {
    command: String,
    /// The folder the command ran in.
    folder: String,
    text: String,
    report: Report,
    widths: Vec<usize>,
    /// The rows on show, without what is folded or filtered out.
    shown: Vec<usize>,
    at: usize,
    top: usize,
    height: usize,
    filter: String,
    filtering: bool,
    /// Show the text itself.
    raw: bool,
    raw_top: usize,
    /// The text's lines at a width.
    lines: (usize, Vec<(usize, usize)>),
}

impl Output {
    pub fn new(command: String, folder: String, text: String, report: Report) -> Self {
        let mut widths: Vec<usize> = (report.head.iter())
            .map(|h| text_width(h).min(COLUMN))
            .collect();
        for row in report.rows.iter().filter(|r| !r.wide) {
            for (n, cell) in row.cells.iter().enumerate() {
                if widths.len() <= n {
                    widths.push(0);
                }
                widths[n] = widths[n].max(text_width(&cell.text)).min(COLUMN);
            }
        }
        let mut out = Self {
            command,
            folder,
            text,
            report,
            widths,
            height: 1,
            ..Self::default()
        };
        out.refresh();
        out
    }

    fn has_more(&self, i: usize) -> bool {
        let rows = &self.report.rows;
        rows.get(i + 1)
            .is_some_and(|next| next.depth > rows[i].depth)
    }

    fn refresh(&mut self) {
        let selected = self.shown.get(self.at).copied().unwrap_or(0);
        let rows = &self.report.rows;
        self.shown.clear();
        if self.filter.is_empty() {
            let mut hidden = usize::MAX;
            for (i, row) in rows.iter().enumerate() {
                if row.depth > hidden {
                    continue;
                }
                hidden = if row.folded { row.depth } else { usize::MAX };
                self.shown.push(i);
            }
        } else {
            let filter = self.filter.to_lowercase();
            // The rows above the current one that it belongs to, and whether they are listed.
            let mut above: Vec<(usize, bool)> = Vec::new();
            for (i, row) in rows.iter().enumerate() {
                above.retain(|(a, _)| rows[*a].depth < row.depth);
                above.push((i, false));
                if row
                    .cells
                    .iter()
                    .any(|c| c.text.to_lowercase().contains(&filter))
                {
                    for (a, listed) in &mut above {
                        if !std::mem::replace(listed, true) {
                            self.shown.push(*a);
                        }
                    }
                }
            }
        }
        // The selected row, or the one it was folded into.
        self.at = self
            .shown
            .partition_point(|i| *i <= selected)
            .saturating_sub(1);
    }

    fn fold(&mut self, i: usize, folded: bool) {
        if self.has_more(i) && self.filter.is_empty() {
            self.report.rows[i].folded = folded;
        }
    }

    fn step(&mut self, by: isize) {
        if self.raw {
            self.raw_top = self.raw_top.saturating_add_signed(by);
        } else {
            self.at = self
                .at
                .saturating_add_signed(by)
                .min(self.shown.len().saturating_sub(1));
        }
    }

    /// The file a row is about.
    fn open(&self, row: &Row, edit: bool, asks: &mut Vec<Ask>) {
        let Some((path, line)) = &row.place else {
            return;
        };
        // A network path would send the user's credentials to whoever printed it.
        let network = path.starts_with("//") || path.starts_with(r"\\");
        let line = *line;
        asks.push(
            match paths::find(path, Path::new(&self.folder)).filter(|_| !network) {
                Some(path) if edit => Ask::Edit { path, line },
                Some(path) => Ask::View {
                    path,
                    line,
                    focus: true,
                },
                None => Ask::Say(format!("{path} isn't there")),
            },
        );
    }

    fn enter(&mut self, asks: &mut Vec<Ask>) {
        let Some(i) = self.shown.get(self.at).copied() else {
            return;
        };
        let row = &self.report.rows[i];
        if row.place.is_some() {
            self.open(row, false, asks);
        } else {
            self.fold(i, !self.report.rows[i].folded);
        }
    }

    fn head(&self) -> Vec<Span> {
        if self.filtering || !self.filter.is_empty() {
            let cursor = Paint {
                reverse: self.filtering,
                ..Tone::Accent.into()
            };
            return vec![
                span("/", Tone::Accent),
                span(self.filter.as_str(), Tone::Strong),
                span(" ", cursor),
            ];
        }
        vec![span(self.report.summary.as_str(), Tone::Muted)]
    }

    fn row(&self, i: usize, cols: usize, selected: bool) -> Vec<Span> {
        let row = &self.report.rows[i];
        let folded = row.folded && self.filter.is_empty();
        let mark = match (self.has_more(i), folded) {
            (true, true) => "+ ",
            (true, false) => "- ",
            _ => "  ",
        };
        let mut out = Vec::new();
        // Without a single row that opens, the marks would only be a gap.
        if self.report.rows.iter().any(|r| r.depth > 0) {
            out.push(span(
                format!("{}{mark}", "  ".repeat(row.depth.min(16))),
                Tone::Faint,
            ));
        }
        let mut used: usize = out.iter().map(|s| text_width(&s.text)).sum();
        for (n, cell) in row.cells.iter().enumerate() {
            let mut cell = cell.clone();
            if selected && cell.paint.tone == Tone::Text {
                cell.paint.tone = Tone::Strong;
            }
            if !row.wide && n + 1 < row.cells.len() {
                let width = self.widths[n];
                cell.text = fit(&cell.text, width);
                let gap = width + 2 - text_width(&cell.text);
                cell.text.push_str(&" ".repeat(gap));
            }
            cell.text = fit(&cell.text, cols.saturating_sub(used));
            used += text_width(&cell.text);
            out.push(cell);
        }
        out
    }
}

impl Block for Output {
    fn kind(&self) -> &'static str {
        "output"
    }

    fn title(&self) -> String {
        self.command.clone()
    }

    fn saved(&self) -> String {
        String::new()
    }

    fn hints(&self) -> Hints {
        if self.filtering {
            return [key("Enter", "keep"), key("Esc", "clear")].into();
        }
        if self.raw {
            return [key("r", "table"), key("c", "copy all"), key("q", "close")].into();
        }
        [
            key("Enter", "open"),
            key("/", "filter"),
            key("y", "copy the row"),
            key("c", "copy all"),
            key("Space", "fold"),
            key("r", "as printed"),
            key("q", "close"),
        ]
        .into()
    }

    fn draw(&mut self, c: &mut Canvas) {
        if self.command.is_empty() {
            let text = "The output of a terminal's last command appears here.";
            return c.line(0, Fill::None, &[span(text, Tone::Faint)]);
        }
        self.height = c.rows.max(1);
        if self.raw {
            if self.lines.0 != c.cols {
                self.lines = (c.cols, wrap(&self.text, c.cols));
            }
            let lines = &self.lines.1;
            self.raw_top = self.raw_top.min(lines.len().saturating_sub(c.rows));
            for (row, (start, end)) in lines.iter().skip(self.raw_top).take(c.rows).enumerate() {
                c.line(
                    row,
                    Fill::None,
                    &[span(&self.text[*start..*end], Tone::Text)],
                );
            }
            return;
        }
        c.line(0, Fill::None, &self.head());
        let mut from = 2;
        if !self.report.head.is_empty() {
            let name = |(n, h): (usize, &String)| {
                span(format!("{h:<w$}", w = self.widths[n] + 2), Tone::Faint)
            };
            c.line(
                1,
                Fill::None,
                &self
                    .report
                    .head
                    .iter()
                    .enumerate()
                    .map(name)
                    .collect::<Vec<_>>(),
            );
        } else if self.shown.is_empty() {
            from = 1;
        }
        self.height = c.rows.saturating_sub(from).max(1);
        self.top = keep_in_view(self.top, self.at, self.height)
            .min(self.shown.len().saturating_sub(self.height));
        for (n, i) in self
            .shown
            .iter()
            .enumerate()
            .skip(self.top)
            .take(self.height)
        {
            let selected = n == self.at;
            let fill = if selected { Fill::Selected } else { Fill::None };
            c.line(from + n - self.top, fill, &self.row(*i, c.cols, selected));
        }
    }

    fn key(&mut self, press: &Press, asks: &mut Vec<Ask>) -> bool {
        if self.filtering {
            match press.key {
                Key::Enter => self.filtering = false,
                Key::Escape => {
                    self.filtering = false;
                    self.filter.clear();
                }
                Key::Backspace => drop(self.filter.pop()),
                Key::Up => self.step(-1),
                Key::Down => self.step(1),
                _ => self.filter.push_str(press.typed().unwrap_or_default()),
            }
            self.refresh();
            return true;
        }
        if !press.plain() {
            return false;
        }
        let page = self.height as isize;
        let row = self.shown.get(self.at).copied().filter(|_| !self.raw);
        match (press.key, row) {
            (Key::Up, _) => self.step(-1),
            (Key::Down, _) => self.step(1),
            (Key::PageUp, _) => self.step(-page),
            (Key::PageDown, _) => self.step(page),
            (Key::Home, _) => self.step(isize::MIN),
            (Key::End, _) => self.step(isize::MAX),
            (Key::Enter, _) if !self.raw => self.enter(asks),
            (Key::Left, Some(i)) => {
                // Close what is open, or go to the row this one belongs to.
                let rows = &self.report.rows;
                if self.has_more(i) && !rows[i].folded {
                    self.fold(i, true);
                } else if let Some(above) = self.shown[..self.at]
                    .iter()
                    .rposition(|a| rows[*a].depth < rows[i].depth)
                {
                    self.at = above;
                }
            }
            (Key::Right, Some(i)) => self.fold(i, false),
            (Key::Escape, _) if !self.filter.is_empty() => self.filter.clear(),
            (Key::Escape, _) => asks.push(Ask::Leave),
            _ => match (press.typed(), row) {
                (Some("k"), _) => self.step(-1),
                (Some("j"), _) => self.step(1),
                (Some(" "), Some(i)) => self.fold(i, !self.report.rows[i].folded),
                (Some("e"), Some(i)) => self.open(&self.report.rows[i], true, asks),
                (Some("y"), Some(i)) => {
                    let cells: Vec<&str> = self.report.rows[i]
                        .cells
                        .iter()
                        .map(|c| c.text.as_str())
                        .collect();
                    let between = if self.report.rows[i].wide { "" } else { "\t" };
                    asks.push(Ask::Copy(cells.join(between)));
                }
                (Some("c"), _) => asks.push(Ask::Copy(self.text.clone())),
                (Some("r"), _) => self.raw = !self.raw && !self.command.is_empty(),
                (Some("/"), _) if !self.raw => self.filtering = true,
                (Some("q"), _) => asks.push(Ask::Close),
                _ => return false,
            },
        }
        self.refresh();
        true
    }

    fn text(&mut self, text: &str) {
        if self.filtering {
            self.filter.extend(text.chars().filter(|c| !c.is_control()));
            self.refresh();
        }
    }

    fn click(&mut self, row: usize, _col: usize, clicks: u32, asks: &mut Vec<Ask>) {
        let n = (self.top + row).wrapping_sub(2);
        if row < 2 || n >= self.shown.len() {
            return;
        }
        let again = self.at == n;
        self.at = n;
        let i = self.shown[n];
        if clicks == 2 && self.report.rows[i].place.is_some() {
            self.enter(asks);
        } else if clicks == 1 && again {
            self.fold(i, !self.report.rows[i].folded);
        }
        self.refresh();
    }

    fn scroll(&mut self, lines: isize) {
        self.step(lines);
    }

    fn poll(&mut self, _shown: bool) -> bool {
        false
    }

    fn selectable(&self) -> bool {
        self.raw
    }
}

#[cfg(test)]
mod tests {
    use super::super::{drawn, lens};
    use super::*;

    const TEXT: &str =
        "error[E0425]: no `y`\n --> src/b.rs:12:5\n  |\n\nwarning: unused\n --> src/a.rs:4:9\n\n";

    fn some(folder: &str) -> Output {
        Output::new(
            "cargo build".into(),
            folder.into(),
            TEXT.into(),
            lens::read("cargo build", TEXT).unwrap(),
        )
    }

    fn press(o: &mut Output, key: Key) -> Vec<Ask> {
        let mut asks = Vec::new();
        o.key(
            &Press {
                key: &key,
                ctrl: false,
                alt: false,
                shift: false,
            },
            &mut asks,
        );
        asks
    }

    fn typed(o: &mut Output, text: &str) -> Vec<Ask> {
        text.chars()
            .flat_map(|c| press(o, Key::Text(c.to_string())))
            .collect()
    }

    #[test]
    fn a_table_of_one_endless_line_is_only_that() {
        // More than a width in a format may be: a container can print anything.
        for n in [100, 65_534, 200_000] {
            let text = format!("{}  B\n", "A".repeat(n));
            let report = lens::read("docker logs x", &text).unwrap();
            let mut o = Output::new("docker logs x".into(), String::new(), text, report);
            drawn(&mut o, 5, 50);
        }
        // Each line would get a cell for every one of these.
        let text = "A  ".repeat(20_000) + "\n" + &"x\n".repeat(800);
        assert!(lens::read("docker logs x", &text).is_none());
    }

    #[test]
    fn rows_fold_filter_and_give_way_to_the_text() {
        let mut o = some("");
        assert_eq!(
            drawn(&mut o, 5, 50),
            [
                "1 error · 1 warning",
                "",
                "+ error    src/b.rs:12  no `y`  E0425",
                "+ warning  src/a.rs:4   unused",
                "",
            ]
        );
        typed(&mut o, " ");
        assert_eq!(
            drawn(&mut o, 5, 50)[2..],
            [
                "- error    src/b.rs:12  no `y`  E0425",
                "    error[E0425]: no `y`",
                "     --> src/b.rs:12:5"
            ]
        );
        typed(&mut o, "jj");
        press(&mut o, Key::Left);
        press(&mut o, Key::Left);
        assert_eq!(drawn(&mut o, 5, 50)[3], "+ warning  src/a.rs:4   unused");
        typed(&mut o, "/a.rs");
        press(&mut o, Key::Enter);
        assert_eq!(
            drawn(&mut o, 5, 50),
            [
                "/a.rs",
                "",
                "- warning  src/a.rs:4   unused",
                "     --> src/a.rs:4:9",
                ""
            ]
        );
        press(&mut o, Key::Escape);
        assert_eq!(typed(&mut o, "c"), [Ask::Copy(TEXT.into())]);
        typed(&mut o, "r");
        assert_eq!(
            drawn(&mut o, 2, 50),
            ["error[E0425]: no `y`", " --> src/b.rs:12:5"]
        );
        assert!(o.selectable());
        // Narrower than any column.
        typed(&mut o, "r");
        drawn(&mut o, 1, 3);
        drawn(&mut Output::default(), 3, 20);
        typed(&mut Output::default(), "jk ery/x");
    }

    #[test]
    fn a_row_opens_its_file() {
        let dir = std::env::temp_dir().join(format!("halo-output-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/b.rs"), "x").unwrap();
        let mut o = some(&dir.join("src").to_string_lossy());
        let asks = press(&mut o, Key::Enter);
        assert!(
            matches!(&asks[..], [Ask::View { path, line: 12, focus: true }] if path.ends_with("src/b.rs")),
            "{asks:?}"
        );
        typed(&mut o, "j");
        assert_eq!(
            press(&mut o, Key::Enter),
            [Ask::Say("src/a.rs isn't there".into())]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
