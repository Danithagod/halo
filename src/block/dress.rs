//! How Markdown looks while it is written: what is bold, which signs are hidden until the cursor
//! comes to them, where the boxes and the diagrams are. The window puts it on the text, see
//! [`crate::ui::write`].

use std::cell::OnceCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use rune::Span;
use rune_highlights::Lang;
use rune_markdown::{BlockQuoteKind, CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};

use super::Tone;
use super::syntax;

/// The Markdown that is known here, as in the page that is read.
pub const OPTIONS: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_FOOTNOTES)
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_GFM)
    .union(Options::ENABLE_AUTOLINKS);

/// How a part of the text looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Heading(u8),
    Bold,
    Italic,
    Struck,
    Code,
    Link,
    /// The signs of Markdown itself.
    Sign,
    /// A task that is done.
    Done,
    Alert(BlockQuoteKind),
    /// Code, by its syntax.
    Token(Tone),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub range: Range<usize>,
    pub look: Look,
}

pub fn alert_name(kind: BlockQuoteKind) -> &'static str {
    match kind {
        BlockQuoteKind::Note => "Note",
        BlockQuoteKind::Tip => "Tip",
        BlockQuoteKind::Important => "Important",
        BlockQuoteKind::Warning => "Warning",
        BlockQuoteKind::Caution => "Caution",
    }
}

/// Signs that are only shown while the cursor is in what they belong to.
#[derive(Clone, Debug, PartialEq)]
pub struct Sign {
    pub range: Range<usize>,
    pub of: Range<usize>,
    /// What stands there otherwise.
    pub shown: &'static str,
}

/// What is behind whole lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    Code,
    Quote,
    Alert(BlockQuoteKind),
    TableHead,
}

/// A box to tick: where its `[` is, and whether it is ticked.
pub type Box = (usize, bool);

#[derive(Clone, Debug, PartialEq)]
pub struct Diagram {
    /// All its lines, with the fences.
    pub lines: Range<usize>,
    pub source: Arc<str>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dress {
    pub parts: Vec<Part>,
    pub signs: Vec<Sign>,
    pub bands: Vec<(Range<usize>, Band)>,
    pub boxes: Vec<Box>,
    pub diagrams: Vec<Diagram>,
    /// Where links lead.
    pub links: Vec<(Range<usize>, Rc<str>)>,
    /// Lines across the page.
    pub rules: Vec<Range<usize>>,
    /// For a text that is shown as it was typed: its parts, one after another.
    pub typed: Option<OnceCell<Rc<[Span]>>>,
}

impl Dress {
    /// The same look with every sign in its place, and diagrams as their text. With nothing
    /// hidden, no place in the text has to be worked out again after each letter.
    pub fn with_all_signs(mut self) -> Dress {
        self.signs = Vec::new();
        self.bands = Vec::new();
        self.diagrams = Vec::new();
        self.rules = Vec::new();
        self.typed = Some(OnceCell::new());
        self
    }
}

/// The front matter at the start of a file, if it has any: everything up to the text after it.
pub fn front_matter(text: &str) -> usize {
    let Some(rest) = text.strip_prefix("---\n") else {
        return 0;
    };
    let mut at = 4;
    let mut named = false;
    for line in rest.split_inclusive('\n') {
        at += line.len();
        if matches!(line.trim_end(), "---" | "...") {
            // Between two lines across the page can be a heading.
            return if named || at == 4 + line.len() { at } else { 0 };
        }
        // Without a name in front, `---` was only a line across the page.
        if !named && !line.starts_with('#') {
            if !line.contains(':') {
                return 0;
            }
            named = true;
        }
    }
    0
}

/// The end of the line `at` is in, without its line break.
pub fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

pub fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

/// Bytes the signs of quotes take at the start of `line`.
pub fn quote_len(line: &str) -> usize {
    let mut at = 0;
    loop {
        let rest = &line[at..];
        let inner = rest.trim_start_matches(' ');
        let spaces = rest.len() - inner.len();
        let Some(after) = inner.strip_prefix('>') else {
            return at;
        };
        if spaces > 3 {
            return at;
        }
        at += spaces + 1 + usize::from(after.starts_with(' '));
    }
}

/// Bytes a bullet or a number takes at the start of `line`, without the space after it.
pub fn bullet_len(line: &str) -> Option<usize> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let n = match line.as_bytes().get(digits)? {
        b'-' | b'*' | b'+' if digits == 0 => 1,
        b'.' | b')' if (1..=9).contains(&digits) => digits + 1,
        _ => return None,
    };
    match line.as_bytes().get(n) {
        None | Some(b' ' | b'\t' | b'\n') => Some(n),
        _ => None,
    }
}

impl Dress {
    fn part(&mut self, range: Range<usize>, look: Look) {
        if !range.is_empty() {
            self.parts.push(Part { range, look });
        }
    }

    fn sign(&mut self, range: Range<usize>, of: &Range<usize>) {
        if !range.is_empty() {
            self.part(range.clone(), Look::Sign);
            self.signs.push(Sign {
                range,
                of: of.clone(),
                shown: "",
            });
        }
    }

    /// Signs of the same length on both sides.
    fn around(&mut self, all: &Range<usize>, n: usize, look: Look) {
        if all.len() >= 2 * n {
            self.part(all.start + n..all.end - n, look);
            self.sign(all.start..all.start + n, all);
            self.sign(all.end - n..all.end, all);
        }
    }

    fn quote(&mut self, text: &str, range: &Range<usize>, kind: Option<BlockQuoteKind>) {
        let band = kind.map_or(Band::Quote, Band::Alert);
        let mut at = line_start(text, range.start);
        self.bands.push((at..range.end, band));
        while at < range.end {
            let end = line_end(text, at);
            let n = quote_len(&text[at..end]);
            // The first bar is beside the lines, those of quotes inside stand among the text.
            let deep = text[at..at + n].bytes().filter(|b| *b == b'>').count();
            if n > 0 {
                self.signs.push(Sign {
                    range: at..at + n,
                    of: at..end,
                    shown: ["  ", "  ", "  ▎ "].get(deep).unwrap_or(&"  ▎ ▎ "),
                });
            }
            if let (Some(kind), true) = (kind, at <= range.start) {
                let first = at + n;
                self.part(first..end, Look::Alert(kind));
                self.signs.push(Sign {
                    range: first..first + text[first..end].trim_end().len(),
                    of: at..end,
                    shown: alert_name(kind),
                });
            }
            at = end + 1;
        }
    }

    fn heading(&mut self, text: &str, range: &Range<usize>, level: u8) {
        let first = line_end(text, range.start).min(range.end);
        let line = range.start..first;
        let body = text[line.clone()].trim_start_matches('#');
        let signs = line.len() - body.len();
        if signs > 0 && signs <= 6 {
            let space = body.len() - body.trim_start_matches([' ', '\t']).len();
            self.part(line.clone(), Look::Heading(level));
            self.sign(line.start..line.start + signs + space, &line);
        } else {
            // Underlined: all but the last line is its text.
            let all = range.start..range.start + text[range.clone()].trim_end().len();
            let last = line_start(text, all.end);
            self.part(all.start..last.max(all.start), Look::Heading(level));
            self.part(last..all.end, Look::Sign);
        }
    }

    fn code(&mut self, text: &str, range: &Range<usize>, language: Option<&str>) {
        // A list or a quote can stand before it.
        let start = line_start(text, range.start);
        let end = range.start + text[range.clone()].trim_end_matches('\n').len();
        self.bands.push((start..end, Band::Code));
        let Some(language) = language else { return };
        let opening = line_end(text, range.start).min(end);
        self.part(range.start..opening, Look::Sign);
        let from = (opening + 1).min(end);
        let last = line_start(text, end).max(from);
        let sign = text.as_bytes().get(range.start).copied();
        let close = text[last..end].trim_start_matches([' ', '>']);
        let closed = last > range.start
            && close.len() >= 3
            && close.bytes().all(|b| Some(b) == sign || b == b' ');
        let body = from..if closed { last } else { end };
        if closed {
            self.part(last..end, Look::Sign);
        }
        // The fences themselves go, their lines stay as an edge around the code.
        let signs = text[range.start..opening]
            .bytes()
            .take_while(|b| Some(*b) == sign)
            .count();
        let all = start..end;
        let mut hide = |range: Range<usize>, shown| {
            let of = all.clone();
            self.signs.push(Sign { range, of, shown });
        };
        // An empty line has no color behind it, one with a space does.
        let named = !language.trim().is_empty();
        hide(
            range.start..range.start + signs,
            if named { "" } else { " " },
        );
        if closed {
            hide(end - close.len()..end, " ");
        }
        if body.is_empty() {
            return;
        }
        let source = &text[body.clone()];
        let name = language.split([' ', ',', '{']).next().unwrap_or_default();
        if name.eq_ignore_ascii_case("mermaid") {
            self.diagrams.push(Diagram {
                lines: start..end,
                source: source.into(),
            });
        }
        if let Some(lang) = Lang::from_name(name) {
            for c in syntax::color(lang, source) {
                let part = body.start + c.start as usize..body.start + c.end as usize;
                self.part(part, Look::Token(c.tone));
            }
        }
    }

    fn table(&mut self, text: &str, range: &Range<usize>) {
        let mut at = line_start(text, range.start);
        for n in 0.. {
            if at >= range.end {
                break;
            }
            let end = line_end(text, at);
            if n == 0 {
                self.bands.push((at..end, Band::TableHead));
                self.part(at..end, Look::Bold);
            }
            if n == 1 {
                self.part(at..end, Look::Sign);
            } else {
                let mut escaped = false;
                for (i, b) in text.as_bytes()[at..end].iter().enumerate() {
                    if *b == b'|' && !escaped {
                        self.part(at + i..at + i + 1, Look::Sign);
                    }
                    escaped = *b == b'\\' && !escaped;
                }
            }
            at = end + 1;
        }
    }

    /// Take in `text`, a piece that means the same on its own.
    fn read(&mut self, text: &str) {
        // Where the signs of a table stay: its columns would move.
        let mut table = 0..0;
        let mut quotes = 0;
        let mut links: Vec<(Range<usize>, bool)> = Vec::new();
        let mut inner_end = 0;
        for (event, range) in Parser::new_ext(text, OPTIONS).into_offset_iter() {
            let before = self.signs.len();
            match event {
                Event::Start(tag) => match tag {
                    Tag::Heading { level, .. } => self.heading(text, &range, level as u8),
                    Tag::BlockQuote(kind) => {
                        quotes += 1;
                        if quotes == 1 {
                            self.quote(text, &range, kind);
                        }
                    }
                    Tag::CodeBlock(CodeBlockKind::Fenced(language)) => {
                        self.code(text, &range, Some(&language));
                    }
                    Tag::CodeBlock(CodeBlockKind::Indented) => self.code(text, &range, None),
                    Tag::Table(_) => {
                        table = range.clone();
                        self.table(text, &range);
                    }
                    Tag::Item => self.item(text, &range),
                    Tag::Strong => self.around(&range, 2, Look::Bold),
                    Tag::Emphasis => self.around(&range, 1, Look::Italic),
                    Tag::Strikethrough => {
                        let n = text[range.clone()]
                            .bytes()
                            .take_while(|b| *b == b'~')
                            .count();
                        self.around(&range, n.min(2), Look::Struck);
                    }
                    Tag::Link {
                        link_type,
                        dest_url,
                        ..
                    } => {
                        let bare = matches!(link_type, LinkType::Autolink | LinkType::Email);
                        let to = if link_type == LinkType::Email && !dest_url.contains(':') {
                            format!("mailto:{dest_url}").into()
                        } else {
                            (&*dest_url).into()
                        };
                        self.links.push((range.clone(), to));
                        inner_end = range.start + 1;
                        links.push((range.clone(), bare));
                    }
                    Tag::Image { .. } => self.part(range.clone(), Look::Link),
                    Tag::FootnoteDefinition(label) => {
                        let n = (label.len() + 4).min(range.len());
                        self.part(range.start..range.start + n, Look::Sign);
                    }
                    Tag::HtmlBlock => self.part(range.clone(), Look::Sign),
                    _ => {}
                },
                Event::End(end) => {
                    match end {
                        TagEnd::BlockQuote(_) => quotes -= 1,
                        TagEnd::Link => {
                            if let Some((all, bare)) = links.pop() {
                                self.link(text, &all, bare, inner_end);
                            }
                        }
                        _ => {}
                    }
                    inner_end = range.end;
                }
                Event::Code(_) => {
                    let n = text[range.clone()]
                        .bytes()
                        .take_while(|b| *b == b'`')
                        .count();
                    self.around(&range, n, Look::Code);
                    inner_end = range.end;
                }
                Event::TaskListMarker(done) => self.task(text, &range, done),
                Event::Rule => {
                    let end = range.start + text[range.clone()].trim_end().len();
                    self.part(range.start..end, Look::Sign);
                    self.rules.push(range.start..end);
                }
                Event::InlineHtml(_) => {
                    self.part(range.clone(), Look::Sign);
                    inner_end = range.end;
                }
                Event::FootnoteReference(_) => {
                    self.part(range.clone(), Look::Link);
                    inner_end = range.end;
                }
                Event::Text(_) | Event::SoftBreak | Event::HardBreak => inner_end = range.end,
                _ => {}
            }
            if table.contains(&range.start) {
                self.signs.truncate(before);
            }
        }
    }

    fn item(&mut self, text: &str, range: &Range<usize>) {
        let line = &text[range.start..line_end(text, range.start)];
        let Some(n) = bullet_len(line) else { return };
        let sign = range.start..range.start + n;
        self.part(sign.clone(), Look::Sign);
        if n == 1 {
            // The bullet turns back into its sign when the cursor is right at it.
            self.signs.push(Sign {
                range: sign.clone(),
                of: sign,
                shown: "•",
            });
        }
    }

    fn task(&mut self, text: &str, range: &Range<usize>, done: bool) {
        self.boxes.push((range.start, done));
        let line = line_start(text, range.start);
        // The box takes the place of the bullet before it.
        let bullet = self.signs.last().filter(|s| s.shown == "•");
        if bullet.is_some_and(|s| s.range.start >= line && s.range.end < range.start) {
            let from = self.signs.pop().map_or(range.start, |s| s.range.start);
            let all = from..range.start + 3;
            self.signs.push(Sign {
                range: all.clone(),
                of: all,
                shown: if done { "[✓]" } else { "[ ]" },
            });
        }
        if done {
            let end = line_end(text, range.end);
            let space = text[range.end..end].len() - text[range.end..end].trim_start().len();
            self.part(range.end + space..end, Look::Done);
        }
    }

    fn link(&mut self, text: &str, all: &Range<usize>, bare: bool, inner_end: usize) {
        if bare || !text[all.clone()].starts_with('[') {
            return self.part(all.clone(), Look::Link);
        }
        let end = inner_end.clamp(all.start + 1, all.end);
        self.part(all.start + 1..end, Look::Link);
        // Nothing could be seen of a link without a text.
        if end > all.start + 1 {
            self.sign(all.start..all.start + 1, all);
            self.sign(end..all.end, all);
        }
    }

    /// Add `other`, which starts at `at`.
    fn add(&mut self, other: &Dress, at: usize) {
        let go = |r: &Range<usize>| r.start + at..r.end + at;
        self.parts.extend(other.parts.iter().map(|p| Part {
            range: go(&p.range),
            look: p.look,
        }));
        self.signs.extend(other.signs.iter().map(|s| Sign {
            range: go(&s.range),
            of: go(&s.of),
            shown: s.shown,
        }));
        self.bands
            .extend(other.bands.iter().map(|(r, b)| (go(r), *b)));
        self.boxes
            .extend(other.boxes.iter().map(|(i, done)| (i + at, *done)));
        self.diagrams.extend(other.diagrams.iter().map(|d| Diagram {
            lines: go(&d.lines),
            source: d.source.clone(),
        }));
        self.links
            .extend(other.links.iter().map(|(r, to)| (go(r), to.clone())));
        self.rules.extend(other.rules.iter().map(go));
    }
}

/// Whether a line that starts with `run` of the same sign is the first of some code.
pub fn opens_code(line: &str, run: usize) -> bool {
    run >= 3 && (line.starts_with('~') || line.starts_with('`') && !line[run..].contains('`'))
}

/// `text` in pieces that can be read on their own: they start after an empty line, at the edge,
/// and never inside of code.
pub fn pieces(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let (mut start, mut at) = (0, 0);
    let mut fence: Option<(u8, usize, usize)> = None;
    // Where the HTML ends that empty lines can be in.
    let mut html: Option<&str> = None;
    let mut empty = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let sign = trimmed.as_bytes().first().copied().unwrap_or(0);
        let run = trimmed.bytes().take_while(|b| *b == sign).count();
        let outside = fence.is_none() && html.is_none();
        let starts = empty && outside && indent == 0 && !trimmed.is_empty();
        if starts && at > start {
            out.push(start..at);
            start = at;
        }
        if outside && sign == b'<' {
            let ends = [
                ("<!--", "-->"),
                ("<pre", "</pre>"),
                ("<script", "</script>"),
                ("<style", "</style>"),
                ("<textarea", "</textarea>"),
            ];
            html = ends
                .iter()
                .find(|(open, _)| trimmed.starts_with(open))
                .map(|e| e.1);
        }
        if html.is_some_and(|end| line.contains(end)) {
            html = None;
        }
        match fence {
            _ if html.is_some() => {}
            // One in a list ends with what it is in.
            Some((s, n, i))
                if s == sign && run >= n && indent < i + 4 && trimmed[run..].trim().is_empty() =>
            {
                fence = None;
            }
            None if opens_code(trimmed, run) => fence = Some((sign, run, indent)),
            _ => {}
        }
        empty = trimmed.is_empty();
        at += line.len();
    }
    if at > start {
        out.push(start..at);
    }
    out
}

/// Reads a text again and again, and only what changed since.
#[derive(Default)]
pub struct Dresser {
    known: HashMap<Rc<str>, Rc<Dress>>,
}

impl Dresser {
    pub fn dress(&mut self, text: &str) -> Dress {
        let mut out = Dress::default();
        let front = front_matter(text);
        if front > 0 {
            out.part(0..front, Look::Sign);
        }
        let mut known = HashMap::with_capacity(self.known.len());
        for piece in pieces(&text[front..]) {
            let at = front + piece.start;
            let piece = &text[at..front + piece.end];
            let (key, dress) = self
                .known
                .remove_entry(piece)
                .or_else(|| {
                    known
                        .get_key_value(piece)
                        .map(|(k, d): (&Rc<str>, &Rc<Dress>)| (k.clone(), d.clone()))
                })
                .unwrap_or_else(|| {
                    let mut dress = Dress::default();
                    dress.read(piece);
                    (piece.into(), Rc::new(dress))
                });
            out.add(&dress, at);
            known.insert(key, dress);
        }
        self.known = known;
        out.signs.sort_by_key(|s| s.range.start);
        out
    }

    /// A file that is one diagram.
    pub fn diagram(&mut self, text: &str) -> Dress {
        let mut out = Dress::default();
        if let Some(lang) = Lang::from_name("mermaid") {
            for c in syntax::color(lang, text) {
                out.part(c.start as usize..c.end as usize, Look::Token(c.tone));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dress(text: &str) -> Dress {
        Dresser::default().dress(text)
    }

    /// The text as it is shown with the cursor nowhere near.
    fn shown(text: &str) -> String {
        let mut out = text.to_string();
        let mut signs = dress(text).signs;
        signs.sort_by_key(|s| std::cmp::Reverse(s.range.start));
        for s in signs {
            out.replace_range(s.range, s.shown);
        }
        out
    }

    fn with(text: &str, look: Look) -> Vec<&str> {
        let of = |p: &Part| (p.look == look).then_some(p.range.clone());
        let ranges: Vec<_> = dress(text).parts.iter().filter_map(of).collect();
        ranges.into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn signs_are_hidden_and_the_text_stays() {
        assert_eq!(shown("## A **b** c"), "A b c");
        assert_eq!(shown("*a* _b_ ***c*** ~~d~~ `e` ``f`g``"), "a b c d e f`g");
        assert_eq!(shown("a [link *x*](https://a.b \"t\") b"), "a link x b");
        assert_eq!(
            shown("see [label][ref]\n\n[ref]: https://a.b\n")
                .lines()
                .next(),
            Some("see [label][ref]")
        );
        assert_eq!(
            shown("<https://a.b> https://c.d"),
            "<https://a.b> https://c.d"
        );
        assert_eq!(shown("[](x) ![alt](y.png)"), "[](x) ![alt](y.png)");
        assert_eq!(shown("> a\n> > b\n\nc"), "  a\n  ▎ b\n\nc");
        assert_eq!(shown("- a\n  * b\n1. c"), "• a\n  • b\n1. c");
        assert_eq!(shown("- [ ] a\n- [x] b"), "[ ] a\n[✓] b");
        assert_eq!(
            shown("2 * 3 * 4 and a_b_c \\*x\\*"),
            "2 * 3 * 4 and a_b_c \\*x\\*"
        );
        assert_eq!(
            shown("```rust\nlet a = **b**;\n```\n"),
            "rust\nlet a = **b**;\n \n"
        );
        // Columns stay where they are.
        assert_eq!(
            shown("| **a** |\n|---|\n| `b` |"),
            "| **a** |\n|---|\n| `b` |"
        );
        assert_eq!(shown("Title\n=====\n"), "Title\n=====\n");
    }

    #[test]
    fn parts_have_their_looks() {
        assert_eq!(with("### A\n", Look::Heading(3)), ["### A"]);
        assert_eq!(with("One\ntwo\n---\n", Look::Heading(2)), ["One\ntwo\n"]);
        assert_eq!(with("a **b** __c__", Look::Bold), ["b", "c"]);
        assert_eq!(with("`` a`b ``", Look::Code), [" a`b "]);
        assert_eq!(with("[a](b) https://c.d", Look::Link), ["a", "https://c.d"]);
        assert_eq!(with("- [x] a **b**\n- [ ] c", Look::Done), ["a **b**"]);
        let d = dress("> [!TIP]\n> text\n");
        assert_eq!(d.bands[0].1, Band::Alert(BlockQuoteKind::Tip));
        let code = "x\n\n```rust\nfn a() {}\n```\n";
        assert_eq!(with(code, Look::Token(Tone::Magenta)), ["fn "]);
        // One that isn't closed yet goes on to the end.
        let d = dress("a\n\n```rust\nfn a() {}\n\nb **c**");
        assert_eq!(d.bands, [(3..29, Band::Code)]);
        assert!(!d.parts.iter().any(|p| p.look == Look::Bold));
    }

    #[test]
    fn boxes_rules_diagrams_and_front_matter_are_found() {
        let text = "---\ntitle: a\n---\n- [ ] a\n\n---\n\n```mermaid\npie\n```\nend";
        let d = dress(text);
        assert_eq!(with(text, Look::Sign)[0], "---\ntitle: a\n---\n");
        let at = |s: &str| text.rfind(s).unwrap();
        assert_eq!(d.boxes, [(at("[ ]"), false)]);
        let rule = at("---")..at("---") + 3;
        assert_eq!(d.rules, vec![rule]);
        assert_eq!(&*d.diagrams[0].source, "pie\n");
        assert_eq!(&text[d.diagrams[0].lines.clone()], "```mermaid\npie\n```");
        assert_eq!(front_matter("---\n\ntext\n---\n"), 0);
        assert_eq!(front_matter("---\na: b\n"), 0);
    }

    #[test]
    fn pieces_are_whole_and_reading_them_again_is_the_same() {
        let text = "# A\n\n- a\n\n  b\n- c\n\n```\n\nx\n\n```\n\ntext\nmore\n\n\n> q\n";
        let all = pieces(text);
        assert_eq!(all.iter().map(|r| r.len()).sum::<usize>(), text.len());
        let parts: Vec<&str> = all.into_iter().map(|r| &text[r]).collect();
        assert_eq!(
            parts,
            [
                "# A\n\n",
                "- a\n\n  b\n- c\n\n",
                "```\n\nx\n\n```\n\n",
                "text\nmore\n\n\n",
                "> q\n"
            ]
        );
        let mut d = Dresser::default();
        let first = d.dress(text);
        assert_eq!(d.dress(text), first);
        let other = text.replace("text", "**text** again and again");
        assert_eq!(d.dress(&other), dress(&other));
        assert_eq!(d.known.len(), 5);
        // Pieces that are the same twice.
        let twice = "a **b**\n\na **b**\n\n";
        assert_eq!(dress(twice).signs.len(), 4);
    }

    #[test]
    fn nothing_breaks_on_half_written_text() {
        let text = "# é\n\n> - [ ] **ü\n>   ```mermaid\n> x\n\n| a |\n|--\n~~~\n[x](\n`\n1) 日本\n***\n<b>\n";
        for (i, _) in text.char_indices() {
            for part in [&text[..i], &text[i..]] {
                let d = dress(part);
                for p in &d.parts {
                    assert!(part.get(p.range.clone()).is_some(), "{part:?}");
                }
                for s in &d.signs {
                    assert!(part.get(s.range.clone()).is_some(), "{part:?}");
                    assert!(s.of.start <= s.range.start && s.range.end <= s.of.end);
                }
            }
        }
    }
}
