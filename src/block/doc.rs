//! Markdown to read: its boxes to tick, and the search in it. The window draws it, see
//! [`crate::ui::page`].

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use rune::Key;
use rune_kit::markdown::{self, Case, Dialect, InputEdit, InputTransform};
use rune_markdown::{CodeBlockKind, Event, Parser, Tag, TagEnd};

use super::dress::{OPTIONS, alert_name, front_matter, line_end};
use super::{Ask, Found, Move, Press};

/// The element key of the box the keys are at.
pub const TASK_KEY: &str = "task-at";
/// Find matches kept.
const FOUND_MAX: usize = 2_000;
/// How much larger or smaller a diagram can be made.
const ZOOM: std::ops::RangeInclusive<f32> = 0.25..=6.0;

/// One `- [ ]` line.
#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    /// Where its `[` is.
    pub mark: usize,
    pub done: bool,
    /// Its text, on the same line.
    pub text: Range<usize>,
}

#[derive(Default)]
pub struct Doc {
    text: Arc<str>,
    /// The text is one diagram, not Markdown.
    is_diagram: bool,
    tasks: Vec<Task>,
    diagrams: Vec<Arc<str>>,
    /// The diagram that has the whole pane.
    whole: Option<usize>,
    /// How large it is, when it isn't made to fit.
    zoom: Option<f32>,
    /// The box the keys are at.
    at: Option<usize>,
    query: String,
    /// Each match, which can be in pieces where its style changes.
    found: Vec<Vec<Range<usize>>>,
    active: Option<usize>,
}

/// The boxes and the diagrams of a text.
fn parts(text: &str) -> (Vec<Task>, Vec<Arc<str>>) {
    let mut out = Vec::new();
    let mut diagrams = Vec::new();
    let mut diagram: Option<String> = None;
    for (event, range) in Parser::new_ext(text, OPTIONS).into_offset_iter() {
        match &event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(language)))
                if language
                    .split_whitespace()
                    .next()
                    .is_some_and(|l| l.eq_ignore_ascii_case("mermaid")) =>
            {
                diagram = Some(String::new());
            }
            Event::Text(t) => {
                if let Some(source) = &mut diagram {
                    source.push_str(t);
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                diagrams.extend(diagram.take().map(Arc::from));
            }
            _ => {}
        }
        if let Event::TaskListMarker(done) = event {
            let mark = range.start;
            let rest = &text[range.end..];
            let start = range.end + (rest.len() - rest.trim_start_matches([' ', '\t']).len());
            let end = text[start..]
                .find('\n')
                .map_or(text.len(), |i| start + i)
                .max(start);
            let end = start + text[start..end].trim_end().len();
            out.push(Task {
                mark,
                done,
                text: start..end,
            });
        }
    }
    (out, diagrams)
}

/// The small digits of a footnote.
fn small(mut n: usize) -> String {
    const DIGITS: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
    let mut out = String::new();
    loop {
        out.insert(0, DIGITS[n % 10]);
        n /= 10;
        if n == 0 {
            return out;
        }
    }
}

/// What the kit's Markdown doesn't know, in words it does: front matter, alerts and footnotes.
fn in_kit_words(text: &str) -> Vec<InputEdit> {
    let mut out = Vec::new();
    let front = front_matter(text);
    if front > 0 {
        let last = text[..front].trim_end().rfind('\n').map_or(0, |i| i + 1);
        out.push(InputEdit::new(0..3, "```yaml"));
        out.push(InputEdit::new(last..last + 3, "```"));
    }
    if !["[^", "[!", "!["].iter().any(|s| text.contains(s)) {
        return out;
    }
    // Links open now: what is inside of one can't be another.
    let mut links = 0;
    let mut notes: HashMap<String, usize> = HashMap::new();
    let mut number = |label: &str| {
        let next = notes.len() + 1;
        small(*notes.entry(label.into()).or_insert(next))
    };
    for (event, range) in Parser::new_ext(&text[front..], OPTIONS).into_offset_iter() {
        let range = range.start + front..range.end + front;
        match event {
            Event::Start(Tag::BlockQuote(Some(kind))) => {
                let end = line_end(text, range.start);
                if let Some(at) = text[range.start..end].find("[!") {
                    let name = format!("**{}**\\", alert_name(kind));
                    out.push(InputEdit::new(range.start + at..end, name));
                }
            }
            Event::Start(Tag::Link { .. }) => links += 1,
            Event::End(TagEnd::Link) => links -= 1,
            // Rune is built without decoders, so a picture is a link to it.
            Event::Start(Tag::Image { dest_url, .. }) => {
                let all = &text[range.clone()];
                let end = all.find("](").unwrap_or(all.len() - 1).max(2);
                let name = &all[2..end];
                let file = dest_url.rsplit('/').next().unwrap_or_default();
                let name = if name.trim().is_empty() { file } else { name };
                if links > 0 {
                    out.push(InputEdit::new(range, name.to_string()));
                } else {
                    let to = range.start..range.start + end;
                    out.push(InputEdit::new(to, format!("[{name}")));
                }
            }
            Event::FootnoteReference(label) => out.push(InputEdit::new(range, number(&label))),
            Event::Start(Tag::FootnoteDefinition(label)) => {
                let end = range.start + label.len() + 4;
                if text.get(range.start..end).is_some_and(|t| t.ends_with(':')) {
                    out.push(InputEdit::new(range.start..end, number(&label)));
                }
            }
            _ => {}
        }
    }
    out
}

/// How a text is given to the kit's Markdown.
pub fn kit_words() -> InputTransform {
    InputTransform::new(in_kit_words)
}

/// What the box at `mark` becomes when it is ticked, or not any more.
pub fn flipped(text: &str, mark: usize) -> Option<&'static str> {
    match text.get(mark..mark + 3)? {
        "[ ]" | "[~]" => Some("[x]"),
        "[x]" | "[X]" => Some("[ ]"),
        _ => None,
    }
}

impl Doc {
    pub fn set(&mut self, text: &str) {
        if *self.text == *text {
            return;
        }
        self.text = text.into();
        if self.is_diagram {
            self.diagrams = vec![self.text.clone()];
            self.whole = Some(0);
        } else {
            (self.tasks, self.diagrams) = parts(text);
            self.whole = self.whole.filter(|i| *i < self.diagrams.len());
        }
        self.at = self.at.filter(|i| *i < self.tasks.len());
        self.search();
    }

    pub fn text(&self) -> &Arc<str> {
        &self.text
    }

    /// All of the text is one diagram.
    pub fn is_diagram(&mut self, on: bool) {
        self.is_diagram = on;
    }

    pub fn diagrams(&self) -> &[Arc<str>] {
        &self.diagrams
    }

    /// The diagram that has the whole pane, and how large it is if it isn't made to fit.
    pub fn whole(&self) -> Option<(&Arc<str>, Option<f32>)> {
        Some((self.diagrams.get(self.whole?)?, self.zoom))
    }

    /// Give a diagram the whole pane.
    pub fn show_diagram(&mut self, source: &str) {
        let source = source.trim_end();
        self.whole = self
            .diagrams
            .iter()
            .position(|d| d.trim_end() == source)
            .or(self.whole);
        self.zoom = None;
    }

    /// A key while a diagram has the whole pane. `scale` is how large it is when it fits.
    fn whole_key(&mut self, press: &Press, asks: &mut Vec<Ask>) -> bool {
        let n = self.diagrams.len();
        let mut go = |to| asks.push(Ask::Scroll(to));
        match press.key {
            Key::Escape if !self.is_diagram => self.whole = None,
            Key::Up => go(Move::Lines(-3)),
            Key::Down => go(Move::Lines(3)),
            Key::Left => go(Move::Sideways(-3)),
            Key::Right => go(Move::Sideways(3)),
            Key::PageUp => go(Move::Pages(-1)),
            Key::PageDown => go(Move::Pages(1)),
            Key::Home => go(Move::Start),
            Key::End => go(Move::End),
            Key::Tab if n > 1 => self.next_diagram(!press.shift),
            _ => match press.typed() {
                Some("d" | "n") if n > 1 => self.next_diagram(true),
                Some("D" | "N") if n > 1 => self.next_diagram(false),
                Some("d") if !self.is_diagram => self.whole = None,
                Some("+" | "=") => self.zoom_by(1.25),
                Some("-" | "_") => self.zoom_by(0.8),
                Some("0") => self.zoom = None,
                Some("k") => go(Move::Lines(-3)),
                Some("j") => go(Move::Lines(3)),
                Some("h") => go(Move::Sideways(-3)),
                Some("l") => go(Move::Sideways(3)),
                _ => return false,
            },
        }
        true
    }

    fn next_diagram(&mut self, forward: bool) {
        let n = self.diagrams.len();
        self.whole = Some(match self.whole {
            None => 0,
            Some(i) if forward => (i + 1) % n,
            Some(i) => (i + n - 1) % n,
        });
        self.zoom = None;
    }

    pub fn zoom_by(&mut self, by: f32) {
        let to = (self.zoom.unwrap_or(1.0) * by).clamp(*ZOOM.start(), *ZOOM.end());
        // Back at its own size it is just that, whatever was rounded on the way.
        self.zoom = Some(if (to - 1.0).abs() < 0.02 { 1.0 } else { to });
    }

    /// Boxes ticked, and boxes there are.
    pub fn progress(&self) -> (usize, usize) {
        let done = self.tasks.iter().filter(|t| t.done).count();
        (done, self.tasks.len())
    }

    /// The box the keys are at.
    pub fn task(&self) -> Option<&Task> {
        self.tasks.get(self.at?)
    }

    /// The keys go on from the box at `mark`.
    pub fn go_to(&mut self, mark: usize) {
        self.at = self.tasks.iter().position(|t| t.mark == mark);
    }

    pub fn matches(&self) -> (&[Vec<Range<usize>>], Option<usize>) {
        (&self.found, self.active)
    }

    /// The element key of a match.
    pub fn match_key(i: usize) -> String {
        format!("found-{i}")
    }

    fn step(&mut self, forward: bool, asks: &mut Vec<Ask>) {
        let n = self.tasks.len();
        if n == 0 {
            return;
        }
        self.at = Some(match self.at {
            None if forward => 0,
            None => n - 1,
            Some(i) if forward => (i + 1) % n,
            Some(i) => (i + n - 1) % n,
        });
        asks.push(Ask::Scroll(Move::Show(TASK_KEY.into())));
    }

    /// A key while reading. `Some` with a box's place when that one is to be ticked.
    pub fn key(&mut self, press: &Press, asks: &mut Vec<Ask>) -> (bool, Option<usize>) {
        if press.plain() && self.whole.is_some() {
            return (self.whole_key(press, asks), None);
        }
        let mut go = |to| asks.push(Ask::Scroll(to));
        match press.key {
            _ if !press.plain() => return (false, None),
            Key::Up => go(Move::Lines(-2)),
            Key::Down => go(Move::Lines(2)),
            Key::PageUp => go(Move::Pages(-1)),
            Key::PageDown => go(Move::Pages(1)),
            Key::Home => go(Move::Start),
            Key::End => go(Move::End),
            Key::Tab => self.step(!press.shift, asks),
            Key::Escape if self.at.is_some() || !self.query.is_empty() => {
                self.at = None;
                self.find("");
            }
            _ => match press.typed() {
                Some("k") => go(Move::Lines(-2)),
                Some("j") => go(Move::Lines(2)),
                Some("g") => go(Move::Start),
                Some("G") => go(Move::End),
                Some("/") => asks.push(Ask::Find),
                Some("d") if !self.diagrams.is_empty() => self.next_diagram(true),
                Some("n") => self.find_step(true, asks),
                Some("N") => self.find_step(false, asks),
                Some(" ") => match self.task() {
                    Some(task) => return (true, Some(task.mark)),
                    None if self.tasks.is_empty() => {
                        go(Move::Pages(if press.shift { -1 } else { 1 }));
                    }
                    // The first thing still to do.
                    None => {
                        let open = self.tasks.iter().position(|t| !t.done).unwrap_or(0);
                        self.at = Some(open);
                        go(Move::Show(TASK_KEY.into()));
                    }
                },
                _ => return (false, None),
            },
        }
        (true, None)
    }

    pub fn find(&mut self, query: &str) {
        if self.query != query {
            self.query = query.into();
            self.active = None;
            self.search();
        }
    }

    fn search(&mut self) {
        self.found.clear();
        if !self.query.is_empty() {
            // Capitals matter only when the query has some.
            let case = if self.query.chars().any(char::is_uppercase) {
                Case::Sensitive
            } else {
                Case::Insensitive
            };
            self.found = markdown::find_with_transform(
                &self.text,
                &self.query,
                case,
                Dialect::default(),
                &kit_words(),
            );
            self.found.truncate(FOUND_MAX);
        }
        let last = self.found.len().checked_sub(1);
        self.active = last.map(|last| self.active.unwrap_or(0).min(last));
    }

    pub fn find_step(&mut self, forward: bool, asks: &mut Vec<Ask>) {
        let n = self.found.len();
        if let Some(i) = self.active.filter(|_| n > 0) {
            let to = if forward { i + 1 } else { i + n - 1 } % n;
            self.active = Some(to);
            asks.push(Ask::Scroll(Move::Show(Self::match_key(to))));
        }
    }

    pub fn found(&self) -> Found {
        (self.active, self.found.len())
    }
}

fn ends_in(path: &std::path::Path, names: &[&str]) -> bool {
    let ext = path.extension().and_then(|e| e.to_str());
    ext.is_some_and(|e| names.iter().any(|m| e.eq_ignore_ascii_case(m)))
}

/// Whether a file is a Mermaid diagram, by its name.
pub fn is_diagram(path: &std::path::Path) -> bool {
    ends_in(path, &["mmd", "mermaid"])
}

/// Whether a file is shown as a page rather than as lines, by its name.
pub fn is_page(path: &std::path::Path) -> bool {
    ends_in(path, &["md", "markdown", "mdown", "mkd"]) || is_diagram(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str =
        "# Do\n\n- [ ] one **bold**\n- [x] two\n  - [ ] deep\n\n```\n- [ ] code\n```\n1. [X] three";

    fn press(d: &mut Doc, key: Key) -> (Vec<Ask>, Option<usize>) {
        let mut asks = Vec::new();
        let press = Press {
            key: &key,
            ctrl: false,
            alt: false,
            shift: false,
        };
        let (_, tick) = d.key(&press, &mut asks);
        (asks, tick)
    }

    #[test]
    fn boxes_are_found_ticked_and_gone_through() {
        let mut d = Doc::default();
        d.set(LIST);
        let texts: Vec<&str> = d.tasks.iter().map(|t| &LIST[t.text.clone()]).collect();
        assert_eq!(texts, ["one **bold**", "two", "deep", "three"]);
        assert_eq!(d.progress(), (2, 4));
        for t in &d.tasks {
            assert_eq!(LIST.as_bytes()[t.mark], b'[');
        }
        // Space goes to the first open one, and then ticks it.
        let space = || Key::Text(" ".into());
        assert_eq!(press(&mut d, space()).1, None);
        let mark = press(&mut d, space()).1.unwrap();
        let ticked = |text: &str, mark: usize| {
            let to = flipped(text, mark)?;
            Some(format!("{}{to}{}", &text[..mark], &text[mark + 3..]))
        };
        let text = ticked(LIST, mark).unwrap();
        assert_eq!(text, LIST.replacen("[ ]", "[x]", 1));
        d.set(&text);
        assert_eq!((d.progress(), d.at), ((3, 4), Some(0)));
        assert_eq!(ticked(&text, mark).unwrap(), LIST);
        assert_eq!(ticked(LIST, 0), None);
        assert_eq!(ticked("ab", 1), None);
        press(&mut d, Key::Tab);
        assert_eq!(d.at, Some(1));
        d.set("nothing to do");
        assert_eq!(d.task(), None);
        assert_eq!(
            press(&mut d, space()).0,
            [Ask::Scroll(Move::Pages(1))],
            "without boxes, space is a page"
        );
    }

    #[test]
    fn diagrams_get_the_whole_pane_and_a_size() {
        let mut d = Doc::default();
        d.set("# A\n\n```mermaid\npie\n```\n\n- b\n\n  ```mermaid\n  gantt\n  ```\n");
        assert_eq!(d.diagrams().len(), 2);
        let key = |t: &str| Key::Text(t.into());
        press(&mut d, key("d"));
        assert_eq!(&**d.whole().unwrap().0, "pie\n");
        press(&mut d, key("d"));
        press(&mut d, key("+"));
        assert_eq!(d.whole(), Some((&Arc::from("gantt\n"), Some(1.25))));
        press(&mut d, key("-"));
        assert_eq!(d.whole().unwrap().1, Some(1.0));
        press(&mut d, Key::Escape);
        assert_eq!(d.whole(), None);
        d.show_diagram("gantt");
        assert_eq!(&**d.whole().unwrap().0, "gantt\n");
        d.set("no more");
        assert_eq!(d.whole(), None);
    }

    #[test]
    fn the_kit_gets_words_it_knows() {
        let shown = |text: &str| {
            let mut edits = in_kit_words(text);
            edits.sort_by_key(|e| std::cmp::Reverse(e.range.start));
            let mut out = text.to_string();
            for e in edits {
                out.replace_range(e.range, &e.replacement);
            }
            out
        };
        assert_eq!(shown("---\na: b\n---\nx"), "```yaml\na: b\n```\nx");
        assert_eq!(shown("> [!TIP]\n> x"), "> **Tip**\\\n> x");
        assert_eq!(
            shown("a[^x] b[^2]\n\n[^x]: one\n\n[^2]: two"),
            "a¹ b²\n\n¹ one\n\n² two"
        );
        assert_eq!(
            shown("![a](b.png) ![](c/d.png) [![e](f)](g)"),
            "[a](b.png) [d.png](c/d.png) [e](g)"
        );
        let code = "`[^1]`\n\n```\n> [!TIP]\n```\n";
        assert_eq!(shown(code), code);
        assert_eq!(small(120), "¹²⁰");
    }

    #[test]
    fn a_search_sees_the_text_and_not_its_marks() {
        let mut d = Doc::default();
        d.set("Some **bold text** and `Bold` again\n\nbold");
        d.find("bold");
        assert_eq!(d.found(), (Some(0), 3));
        d.find("bold text");
        assert_eq!(d.found().1, 1);
        d.find("Bold");
        assert_eq!(d.found().1, 1);
        d.find("**");
        assert_eq!(d.found(), (None, 0));
        d.find("o");
        let mut asks = Vec::new();
        d.find_step(false, &mut asks);
        assert_eq!(d.found().0, Some(d.found().1 - 1));
        assert_eq!(asks.len(), 1);
    }
}
