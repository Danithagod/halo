//! Changing single lines of `halo.toml`. Comments, order and spacing stay as they are.

use super::{Line, list_end, parse_value};
use crate::keymap::Chord;

/// A change to one key. No value takes the key out.
#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    /// The table, or nothing for the settings above all tables.
    pub table: &'static str,
    pub key: String,
    pub value: Option<String>,
}

impl Edit {
    pub fn same_key(&self, other: &Edit) -> bool {
        self.table == other.table && self.key == other.key
    }

    /// Whether a key written in the file is the one meant.
    fn is_for(&self, table: &str, key: &str) -> bool {
        table == self.table
            && match self.table {
                "keys" => Chord::parse(key).is_ok_and(|c| c.to_string() == self.key),
                _ => key == self.key,
            }
    }

    fn line(&self, value: &str) -> String {
        match self.table {
            "keys" => format!("{} = {value}", super::quoted(&self.key)),
            _ => format!("{} = {value}", self.key),
        }
    }
}

pub fn apply(text: &str, edit: &Edit) -> String {
    let (bom, text) = match text.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", text),
    };
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();

    let mut table = String::new();
    // Lines with the key, the last one of a list, and whether their value can be read.
    let mut found: Vec<(usize, usize, bool)> = Vec::new();
    // The end of the table the key belongs in, and the first header there is.
    let mut last: Option<usize> = None;
    let mut first_header = None;
    let mut next = 0;
    while next < lines.len() {
        let (i, line) = (next, &lines[next]);
        let end = list_end(&lines, i);
        next = end.unwrap_or(i) + 1;
        match Line::read(line) {
            Line::Table(name) => {
                first_header = first_header.or(Some(i));
                table = name;
                if !edit.table.is_empty() && table == edit.table {
                    last = Some(i);
                }
            }
            Line::Pair { key, value } => {
                if table == edit.table {
                    last = Some(next - 1);
                }
                if edit.is_for(&table, &key) {
                    let good = end.is_some() || parse_value(&line[value]).is_ok();
                    found.push((i, next, good));
                }
            }
            Line::Empty | Line::Bad(_) => {}
        }
    }

    let Some(value) = &edit.value else {
        for (i, end, _) in found.iter().rev() {
            lines.drain(*i..*end);
        }
        return bom.to_string() + &lines.concat();
    };
    // The line that counts is the first with a value that can be read.
    if let Some((i, end, _)) = found.iter().find(|(.., good)| *good).or(found.first()) {
        lines.drain(i + 1..*end);
        if let Line::Pair { value: at, .. } = Line::read(&lines[*i]) {
            let gap = if lines[*i][..at.start].ends_with('=') {
                " "
            } else {
                ""
            };
            lines[*i].replace_range(at, &format!("{gap}{value}"));
        }
        return bom.to_string() + &lines.concat();
    }

    let new = edit.line(value) + newline;
    let at = match (last, first_header) {
        (Some(i), _) => i + 1,
        // Above the first table, and above the comments that belong to it.
        (None, Some(header)) if edit.table.is_empty() => {
            let comments = lines[..header]
                .iter()
                .rev()
                .take_while(|l| l.trim_start().starts_with('#'))
                .count();
            lines.insert(header - comments, newline.to_string());
            header - comments
        }
        _ => lines.len(),
    };
    if let Some(before) = at.checked_sub(1).and_then(|i| lines.get_mut(i))
        && !before.ends_with('\n')
    {
        before.push_str(newline);
    }
    if last.is_none() && !edit.table.is_empty() {
        let gap = if lines.is_empty() { "" } else { newline };
        lines.insert(at, format!("{gap}[{}]{newline}{new}", edit.table));
    } else {
        lines.insert(at, new);
    }
    bom.to_string() + &lines.concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(text: &str, key: &str, value: Option<&str>) -> String {
        apply(
            text,
            &Edit {
                table: "",
                key: key.into(),
                value: value.map(str::to_string),
            },
        )
    }

    fn bind(text: &str, key: &str, value: Option<&str>) -> String {
        apply(
            text,
            &Edit {
                table: "keys",
                key: key.into(),
                value: value.map(super::super::quoted),
            },
        )
    }

    const FILE: &str = "# My Halo\nfont_size  =  14   # was 13\nshell = \"pwsh # 7\"\n\n# Mine\n[keys]\n\"Shift+Ctrl+X\" = \"zoom\" # big\n";

    #[test]
    fn only_the_value_on_the_line_changes() {
        assert_eq!(
            set(FILE, "font_size", Some("15.5")),
            FILE.replace(
                "font_size  =  14   # was 13",
                "font_size  =  15.5   # was 13"
            ),
        );
        assert_eq!(
            set(FILE, "shell", Some("\"nu\"")),
            FILE.replace("\"pwsh # 7\"", "\"nu\""),
        );
        assert_eq!(
            set(FILE, "shell", None),
            FILE.replace("shell = \"pwsh # 7\"\n", "")
        );
        assert_eq!(set(FILE, "bell", None), FILE);
        // Windows line ends, a mark at the start and no line end at the end.
        let odd = "\u{feff}bell = true\r\nmeters=false";
        assert_eq!(
            set(odd, "bell", Some("false")),
            "\u{feff}bell = false\r\nmeters=false"
        );
        assert_eq!(
            set(odd, "meters", Some("true")),
            "\u{feff}bell = true\r\nmeters= true"
        );
        assert_eq!(
            set(odd, "notify", Some("true")),
            "\u{feff}bell = true\r\nmeters=false\r\nnotify = true\r\n",
        );
        assert_eq!(set("bell =\n", "bell", Some("true")), "bell = true\n");
    }

    #[test]
    fn a_new_key_goes_where_it_belongs() {
        assert_eq!(set("", "bell", Some("false")), "bell = false\n");
        assert_eq!(
            set(FILE, "bell", Some("false")),
            FILE.replace("# 7\"\n", "# 7\"\nbell = false\n"),
        );
        assert_eq!(
            set("# Hello\n\n# Mine\n[keys]\n", "bell", Some("false")),
            "# Hello\n\nbell = false\n\n# Mine\n[keys]\n",
        );
        assert_eq!(
            set("# Hello\n", "bell", Some("true")),
            "# Hello\nbell = true\n"
        );
        assert_eq!(
            bind("", "leader x", Some("zoom")),
            "[keys]\n\"leader x\" = \"zoom\"\n"
        );
        assert_eq!(
            bind("bell = true", "leader \"", Some("zoom")),
            "bell = true\n\n[keys]\n\"leader \\\"\" = \"zoom\"\n",
        );
        assert_eq!(
            bind(FILE, "f5", Some("zoom")),
            format!("{FILE}\"f5\" = \"zoom\"\n")
        );
        assert_eq!(
            bind("[keys]\n\n[theme]\nname = 1\n", "f5", Some("zoom")),
            "[keys]\n\"f5\" = \"zoom\"\n\n[theme]\nname = 1\n",
        );
    }

    #[test]
    fn a_chord_is_found_however_it_was_written() {
        assert_eq!(
            bind(FILE, "ctrl+shift+x", Some("find")),
            FILE.replace("\"zoom\" # big", "\"find\" # big"),
        );
        assert_eq!(
            bind(FILE, "ctrl+shift+x", None),
            FILE.replace("\"Shift+Ctrl+X\" = \"zoom\" # big\n", ""),
        );
        // An equals sign in the key isn't the one that ends it.
        let text = "[keys]\n\"ctrl+=\" = \"zoom\"\n";
        assert_eq!(
            bind(text, "ctrl+=", Some("find")),
            text.replace("zoom", "find")
        );
    }

    #[test]
    fn what_was_set_is_what_is_read_back() {
        for text in [
            "",
            FILE,
            "font_size = oops\nfont_size = 12\nfont_size = 11\n",
            "font_size = x",
        ] {
            let (config, _) = super::super::parse(&set(text, "font_size", Some("20")));
            assert_eq!(config.font_size, 20.0, "{text}");
            let (config, messages) = super::super::parse(&set(text, "font_size", None));
            assert_eq!((config.font_size, messages), (13.5, Vec::new()), "{text}");
        }
    }

    #[test]
    fn a_list_over_several_lines_stays_whole() {
        let list = "agents = [\n  \"claude\",\n]\n";
        assert_eq!(
            set(list, "bell", Some("false")),
            format!("{list}bell = false\n")
        );
        assert_eq!(set(list, "agents", Some("[]")), "agents = []\n");
        assert_eq!(
            set(&format!("{list}bell = true\n"), "agents", None),
            "bell = true\n"
        );
    }
}
