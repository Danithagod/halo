//! Syntax colors, from the highlighter OpenCode's own app uses.

use std::ops::Range;
use std::path::Path;

use rune_highlights::{Highlighter, Lang, Token};

use super::{Paint, Tone};

/// Source beyond this stays plain.
const MAX: usize = 2 * 1024 * 1024;

/// A colored part of a text, in bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colored {
    pub start: u32,
    pub end: u32,
    pub tone: Tone,
}

/// The language of a file, by its name or its first line.
pub fn language(path: &Path, text: &str) -> Lang {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let known = match name.as_str() {
        "cargo.lock" | "uv.lock" | "poetry.lock" => "toml",
        "makefile" | "gnumakefile" => "make",
        "cmakelists.txt" => "cmake",
        ".bashrc" | ".bash_profile" | ".profile" | ".zshrc" => "bash",
        _ if name.starts_with("dockerfile") => "dockerfile",
        _ if name.starts_with(".env") => "ini",
        _ => name.rsplit_once('.').map_or("", |(_, ext)| ext),
    };
    let first = text.lines().next().filter(|l| l.starts_with("#!"));
    let program = first.and_then(|l| {
        l.split([' ', '/'])
            .rfind(|w| !w.is_empty() && !w.starts_with('-'))
    });
    let program = program.map(|p| p.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.'));
    [known, program.unwrap_or_default()]
        .into_iter()
        .filter(|n| !n.is_empty())
        .find_map(Lang::from_name)
        .unwrap_or(Lang::PLAIN)
}

fn tone(token: Token) -> Tone {
    let name = token.name();
    match name.split('.').next().unwrap_or(name) {
        "comment" => Tone::Faint,
        "string" | "character" => {
            if name.contains("escape") || name.contains("special") || name.contains("regex") {
                Tone::Yellow
            } else {
                Tone::Green
            }
        }
        "keyword" | "conditional" | "repeat" | "include" | "storageclass" => Tone::Magenta,
        "number" | "float" | "boolean" | "constant" => Tone::Yellow,
        "function" | "method" | "constructor" | "tag" => Tone::Blue,
        "type" | "enum" | "namespace" | "module" | "variant" => Tone::Cyan,
        "attribute" | "preproc" | "label" | "decorator" => Tone::Yellow,
        "punctuation" | "operator" => Tone::Muted,
        "title" | "markup" | "text" => Tone::Strong,
        "link_uri" | "link_text" => Tone::Accent,
        _ => Tone::Text,
    }
}

/// The colored parts of `text`, in order. Plain parts are left out.
pub fn color(lang: Lang, text: &str) -> Vec<Colored> {
    if lang == Lang::PLAIN || text.len() > MAX {
        return Vec::new();
    }
    let mut out: Vec<Colored> = Vec::new();
    for (range, token) in Highlighter::new().highlight(lang, text) {
        let tone = tone(token);
        let (start, end) = (range.start as u32, range.end as u32);
        match out.last_mut() {
            _ if tone == Tone::Text => {}
            Some(last) if last.end == start && last.tone == tone => last.end = end,
            _ => out.push(Colored { start, end, tone }),
        }
    }
    out.shrink_to_fit();
    out
}

/// `line`, bytes `at` of a text, cut into styled parts by `colors`.
pub fn cut<'a>(line: &'a str, at: usize, colors: &[Colored]) -> Vec<(&'a str, Paint)> {
    let Range { start, end } = at..at + line.len();
    let first = colors.partition_point(|c| c.end as usize <= start);
    let mut out = Vec::new();
    let mut from = start;
    for c in colors[first..]
        .iter()
        .take_while(|c| (c.start as usize) < end)
    {
        let (a, b) = ((c.start as usize).max(from), (c.end as usize).min(end));
        for (range, tone) in [(from..a, Tone::Text), (a..b, c.tone)] {
            if let Some(part) = line.get(range.start - start..range.end - start)
                && !part.is_empty()
            {
                out.push((part, Paint::from(tone)));
            }
        }
        from = b.max(from);
    }
    if let Some(rest) = line.get(from - start..)
        && !rest.is_empty()
    {
        out.push((rest, Paint::default()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rune gives up on each of these with a panic of its own, and shows them without colors.
    #[test]
    fn a_text_that_cannot_be_colored_ends_nothing() {
        for (name, part, size) in [
            ("tsx", "a<", 80_000),
            ("ts", "a<", 80_000),
            ("php", "`${", 160_000),
        ] {
            let text = part.repeat(size / part.len());
            assert_eq!(color(Lang::from_name(name).unwrap(), &text), [], "{name}");
        }
        assert!(!color(Lang::from_name("ts").unwrap(), "let a = 1;").is_empty());
    }

    #[test]
    fn languages_come_from_names_and_first_lines() {
        let name = |path: &str, text: &str| language(Path::new(path), text).name();
        assert_eq!(name("src/app.rs", ""), "rust");
        assert_eq!(name("a/Cargo.lock", ""), "toml");
        assert_eq!(name("Dockerfile.dev", ""), "docker");
        assert_eq!(name("run", "#!/usr/bin/env python3\n"), "python");
        assert_eq!(name("notes", "hello"), Lang::PLAIN.name());
        for ext in [
            "ts", "tsx", "js", "py", "go", "json", "toml", "yaml", "md", "css", "html", "sh",
            "ps1", "c", "cpp",
        ] {
            assert_ne!(name(&format!("x.{ext}"), ""), Lang::PLAIN.name(), "{ext}");
        }
    }

    #[test]
    fn lines_are_cut_where_the_colors_change() {
        let text = "fn main() {\n    let x = \"é1\"; // done\n}\n";
        let colors = color(Lang::from_name("rust").unwrap(), text);
        let at = text.find("    let").unwrap();
        let line = text[at..].lines().next().unwrap();
        let parts = cut(line, at, &colors);
        assert_eq!(parts.iter().map(|(t, _)| *t).collect::<String>(), line);
        let tone = |s: &str| {
            parts
                .iter()
                .find(|(t, _)| t.trim() == s)
                .map(|(_, p)| p.tone)
        };
        assert_eq!(tone("let"), Some(Tone::Magenta));
        assert_eq!(tone("\"é1\""), Some(Tone::Green));
        assert_eq!(tone("// done"), Some(Tone::Faint));
    }
}
