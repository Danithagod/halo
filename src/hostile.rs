//! Everything that reads what other people wrote gets text made to break it: programs' output,
//! files of a cloned repository, settings. Nothing may panic, since that ends the window.
//!
//! The cases are the same on every run. For more of them, each with `HALO_HOSTILE` seconds:
//!
//! ```text
//! HALO_HOSTILE=30 cargo test hostile::
//! ```

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rune::{Key, KeyEvent, Mods, TextEdit};

use crate::block::output::Output;
use crate::block::project::git;
use crate::block::{dress, lens, paths, repo, tidy, todo, trust, typing};
use crate::config::{self, Config};
use crate::preset::Preset;
use crate::session::Session;
use crate::terminal::pty::PaneShared;
use crate::terminal::{TerminalView, commands, find, links, osc, paste};
use crate::theme;

struct Rng(u64);

impl Rng {
    fn next(&mut self, below: usize) -> usize {
        self.0 = (self.0)
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize % below.max(1)
    }

    fn one<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.next(of.len())]
    }

    /// Characters that are more than a byte, more than a cell, less than one, or turn the line.
    fn odd(&mut self) -> &'static str {
        self.one(&[
            "é",
            "ß",
            "İ",
            "日本",
            "👩‍👩‍👧",
            "🇩🇪",
            "\u{301}",
            "\u{200b}",
            "\u{202e}",
            "\u{feff}",
            "\0",
            "\u{7f}",
            "\u{9b}",
            "\u{2028}",
            "\u{ffff}",
            "\u{10ffff}",
            "\t",
            "\r",
            " ",
            "\u{a0}",
        ])
    }

    fn number(&mut self) -> &'static str {
        self.one(&[
            "0",
            "1",
            "2",
            "7",
            "80",
            "-1",
            "65535",
            "65536",
            "4294967295",
            "4294967296",
            "18446744073709551615",
            "99999999999999999999999",
            "1e999",
            "-0",
            "NaN",
            "",
        ])
    }

    /// Pieces of `of`, odd characters and numbers, in any order.
    fn text(&mut self, of: &[&str], most: usize) -> String {
        let mut out = String::new();
        for _ in 0..self.next(most) {
            match self.next(12) {
                0 => out.push_str(self.odd()),
                1 => out.push_str(self.number()),
                2 => out.push_str(self.one(&["\n", "\n", " ", "  ", "x", "word"])),
                3 => {
                    let part = self.one(of);
                    let n = 1 + self.next(40);
                    out.push_str(&part.repeat(n));
                }
                _ => out.push_str(self.one(of)),
            }
        }
        out
    }
}

/// `own`, and as much again of every word in the code that reads the text. What it looks for is
/// what can trip it.
fn words(own: &[&'static str], code: &[&'static str]) -> Vec<&'static str> {
    let mut found = Vec::new();
    for code in code {
        // A quote as a character would turn the inside of the texts after it out.
        let code = code.replace("'\"'", " ");
        let mut rest = code.as_str();
        while let Some(at) = rest.find('"') {
            let mut text = String::new();
            let mut chars = rest[at + 1..].char_indices();
            let mut end = rest.len();
            while let Some((i, c)) = chars.next() {
                match c {
                    '"' => {
                        end = at + 1 + i + 1;
                        break;
                    }
                    '\\' => match chars.next() {
                        Some((_, 'n')) => text.push('\n'),
                        Some((_, 'r')) => text.push('\r'),
                        Some((_, 't')) => text.push('\t'),
                        Some((_, 'x')) => {
                            let hex: String = chars.by_ref().take(2).map(|(_, c)| c).collect();
                            text.extend(u8::from_str_radix(&hex, 16).ok().map(char::from));
                        }
                        Some((_, 'u')) => {
                            let hex: String = (chars.by_ref().map(|(_, c)| c))
                                .skip(1)
                                .take_while(|c| *c != '}')
                                .collect();
                            text.extend(
                                u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32),
                            );
                        }
                        Some((_, c)) => text.push(c),
                        None => {}
                    },
                    c => text.push(c),
                }
            }
            if (1..=40).contains(&text.len()) {
                found.push(text);
            }
            rest = &rest[end..];
        }
    }
    found.sort_unstable();
    found.dedup();
    assert!(found.len() > 20, "the code has more words than that");
    let own: Vec<&str> = (own.iter().copied().cycle())
        .take(found.len().max(own.len()))
        .collect();
    let found = found
        .into_iter()
        .map(|text| &*Box::leak(text.into_boxed_str()));
    own.into_iter().chain(found).collect()
}

const TERMINAL: &[&str] = &[
    include_str!("terminal/links.rs"),
    include_str!("terminal/osc.rs"),
    include_str!("terminal/pty.rs"),
    include_str!("terminal/alerts.rs"),
    include_str!("terminal/commands.rs"),
    include_str!("terminal/kitty.rs"),
    include_str!("block/paths.rs"),
    include_str!("app/agents.rs"),
];

#[test]
fn the_words_of_the_code_are_found() {
    let all = words(&["own"], TERMINAL);
    for word in [
        "own",
        "mailto:",
        "https://",
        "cmdline_url=",
        "file://",
        "\x1b]133;A\x07",
    ] {
        assert!(all.contains(&word), "{word}");
    }
}

/// Run `round` with many inputs, and name the one that breaks it.
fn hammer(name: &str, rounds: usize, mut round: impl FnMut(&mut Rng) -> Box<dyn FnOnce()>) {
    let long = std::env::var("HALO_HOSTILE")
        .ok()
        .and_then(|s| s.parse().ok());
    let time = Duration::from_secs(long.unwrap_or(0));
    let begun = Instant::now();
    let mut slowest = (Duration::ZERO, 0);
    let mut n = 0;
    while n < rounds || begun.elapsed() < time {
        let seed = 0x9e37_79b9_u64.wrapping_mul(n as u64 + 1) ^ name.len() as u64;
        let run = round(&mut Rng(seed));
        let t = Instant::now();
        assert!(
            catch_unwind(AssertUnwindSafe(run)).is_ok(),
            "{name}: round {n} broke it"
        );
        slowest = slowest.max((t.elapsed(), n));
        n += 1;
    }
    println!(
        "{name}: {n} rounds, slowest {:?} in round {}",
        slowest.0, slowest.1
    );
    assert!(
        slowest.0 < Duration::from_secs(12),
        "{name}: round {} hangs",
        slowest.1
    );
}

const ESCAPES: &[&str] = &[
    "\x1b[",
    "\x1b]",
    "\x1bP",
    "\x1b_",
    "\x1b^",
    "\x1b\\",
    "\x07",
    ";",
    ":",
    "?",
    ">",
    "<",
    "=",
    "!",
    "$",
    "'",
    "\"",
    " q",
    "H",
    "A",
    "B",
    "C",
    "D",
    "E",
    "F",
    "G",
    "J",
    "K",
    "L",
    "M",
    "P",
    "S",
    "T",
    "X",
    "Z",
    "@",
    "`",
    "a",
    "b",
    "c",
    "d",
    "e",
    "f",
    "g",
    "h",
    "l",
    "m",
    "n",
    "r",
    "s",
    "t",
    "u",
    "\x1b[?1049h",
    "\x1b[?1049l",
    "\x1b[?1000h",
    "\x1b[?1006h",
    "\x1b[?2004h",
    "\x1b[?6h",
    "\x1b7",
    "\x1b8",
    "\x1bM",
    "\x1bc",
    "\x1b[!p",
    "\x1bD",
    "\x1bE",
    "\x1b#8",
    "\x1b(0",
    "\x0e",
    "\x0f",
    "\x08",
    "\x0b",
    "\x0c",
    "\x05",
    "\r\n",
    "\n",
    "text",
    "https://a.b/c",
    "mailto:",
    "file:///C:/x",
    "\x1b]0;",
    "\x1b]2;",
    "\x1b]4;",
    "\x1b]7;file://h/",
    "\x1b]7;halo=KEY;file:///C:/",
    "\x1b]9;9;C:\\",
    "\x1b]133;A;halo=KEY\x07",
    "\x1b]133;B;halo=KEY\x07",
    "\x1b]133;C;halo=KEY;cmdline_url=ls%0A",
    "\x1b]133;D;halo=KEY;0\x07",
    "\x1b]133;A;halo=no\x07",
    "\x1b[1b",
    "\x1b[65535b",
    "\x1b[99999999999b",
    "\x1b[?1003h",
    "\x1b[?1004h",
    "\x1b]8;id=1;http://a\x07",
    "\x1b]8;;\x07",
    "\x1b]9;",
    "\x1b]9;4;1;",
    "\x1b]10;?\x07",
    "\x1b]11;?\x07",
    "\x1b]52;c;",
    "\x1b]52;c;?\x07",
    "aGFsbG8=",
    "\x1b]99;i=1:d=0:p=title;",
    "\x1b]133;A\x07",
    "\x1b]133;B\x07",
    "\x1b]133;C\x07",
    "\x1b]133;C;cmdline_url=ls%20",
    "\x1b]133;D;",
    "\x1b]133;D;1\x07",
    "\x1b]777;notify;a;b\x07",
    "\x1b[>1u",
    "\x1b[<u",
    "\x1b[?u",
    "\x1b[=31;1u",
    "\x1b[c",
    "\x1b[>c",
    "\x1b[5n",
    "\x1b[6n",
    "\x1bP$qm\x1b\\",
    "\x1bP+q544e\x1b\\",
    "\x1b[21t",
    "\x1b[14t",
    "\x1b[38;2;1;2;3m",
    "\x1b[58;5;1m",
    "\x1b[4:3m",
    "\x1b[2J",
    "\x1b[3J",
    "─",
    "█",
    "⠿",
];

#[test]
fn a_program_can_print_anything() {
    let style = theme::TERM_STYLE;
    let of = words(ESCAPES, TERMINAL);
    hammer("terminal", 400, |r| {
        let (rows, cols) = (1 + r.next(30) as u16, 1 + r.next(90) as u16);
        let steps: Vec<(String, usize, usize, usize)> = (0..1 + r.next(6))
            .map(|_| (r.text(&of, 60), r.next(9), r.next(120), r.next(40)))
            .collect();
        let cut = r.next(7);
        Box::new(move || {
            let pane = PaneShared::mock_with_scrollback(rows, cols, 60);
            let key = pane.give_key();
            pane.set_fold_output(5);
            let mut view = TerminalView::new();
            for (text, what, a, b) in steps {
                // The reader hands over whatever has arrived, in the middle of a character too.
                let text = text.replace("halo=KEY", key.trim_end_matches(';'));
                let bytes = text.as_bytes();
                let (one, two) = bytes.split_at(cut.min(bytes.len()));
                pane.feed(one);
                pane.feed(two);
                match what {
                    0 | 1 => pane.resize(a as u16, b as u16),
                    2 => pane.scroll_by(a as isize - 60),
                    3 => pane.scroll_to_line(a),
                    4 => drop(pane.unfold(a)),
                    5 => drop(pane.with_parser(|p| p.screen().replay(200))),
                    6 => {
                        let last = pane.with_parser(|p| p.callbacks().last_command().cloned());
                        if let Some(c) = last {
                            pane.toggle_fold(&c);
                        }
                    }
                    7 => {
                        // Another window takes it up.
                        let (replay, state) =
                            pane.with_parser(|p| (p.screen().replay(200), p.callbacks().state()));
                        let state = rune_json::to_string(&state).unwrap();
                        assert!(state.len() < 4 << 20);
                        let other = PaneShared::mock_with_scrollback(rows, cols, 60);
                        let state = rune_json::parse_owned(&state).unwrap();
                        other.restore(cols, rows, replay.as_bytes(), &state);
                        other.feed(two);
                    }
                    _ => {}
                }
                view.mark_dirty();
                view.sync_if_dirty(&pane, style);
                let found = pane.with_parser(|p| find::scan(p.screen(), "te"));
                view.set_find(found, Some(0));
                pane.with_parser(|p| {
                    links::scan_rows(p.screen());
                    p.callbacks().command_at(Some(a));
                    let (rows, _) = p.screen().size();
                    for row in 0..rows.get() {
                        let (line, ..) = links::row_chars(p.screen(), row);
                        for at in 0..line.len() {
                            paths::guesses(&line, at);
                        }
                        crate::terminal::word_bounds(p.screen().row_cells(row), a as u16);
                    }
                    crate::terminal::line_bounds(p.screen(), a);
                });
                pane.take_alerts();
                pane.take_place();
                pane.take_clipboard();
            }
            // What a program printed is never sent back to be typed.
            let written = pane.written();
            assert!(!written.windows(4).any(|w| w == b"word" || w == b"text"));
            assert!(!written.contains(&b'\n') && !written.contains(&b'\r'));
        })
    });
}

#[test]
fn single_sequences_can_say_anything() {
    let of = words(
        &[
            "%",
            "%4",
            "%zz",
            "%e2",
            "file:",
            "//",
            "/",
            "\\",
            "C:",
            "localhost",
            "?",
            "#",
            "A",
            "B",
            "C",
            "D",
            "cmdline=",
            "cmdline_url=",
            "aid=",
            ";",
            "4",
            "3",
            "http",
            "://",
            "id=",
        ],
        TERMINAL,
    );
    hammer("sequences", 4000, |r| {
        let parts: Vec<String> = (0..1 + r.next(5)).map(|_| r.text(&of, 12)).collect();
        Box::new(move || {
            let bytes: Vec<&[u8]> = parts.iter().map(|p| p.as_bytes()).collect();
            osc::osc8(&bytes);
            osc::osc133(&bytes);
            osc::joined(&bytes);
            osc::percent_decode(&parts[0]);
            for (shell, linux) in [(false, false), (false, true), (true, false)] {
                osc::folder(&bytes, shell, linux);
            }
            osc::command_label(&parts[0]);
            crate::terminal::short_cwd(&parts[0]);
            paste::risk(&parts[0], true);
            paste::one_line(&parts[0]);
            commands::duration_label(Duration::from_millis(parts[0].len() as u64 * 977));
            let mut alerts = crate::terminal::alerts::Alerts::default();
            alerts.osc9(&bytes);
            alerts.osc99(&bytes);
            alerts.osc777(&bytes);
            for a in alerts.take() {
                let _ = format!("{a:?}");
            }
            let line: Vec<char> = parts[0].chars().collect();
            for at in 0..line.len() + 1 {
                paths::guesses(&line, at);
            }
            paths::is_remote(&parts[0]);
            paths::clean(Path::new(&parts[0]));
        })
    });
}

/// A program that prints as much as it can of what Halo keeps.
#[test]
fn what_is_kept_of_a_program_has_an_end() {
    let pane = PaneShared::mock_with_scrollback(4, 20, 1000);
    let key = pane.give_key();
    let long = "%01é\u{202e}".repeat(400_000);
    let begun = Instant::now();
    for i in 0..600 {
        let part = &long[..if i % 100 == 0 { long.len() } else { 24_000 }];
        pane.feed(
            format!(
                "\x1b]2;{part}\x07\x1b]7;{key}file:///{part}\x07\x1b]133;A;{key}\x07$ \
                 \x1b]133;C;{key}cmdline_url=ls{i}{part}\x07\x1b]8;;http://a/{part}\x07x\x1b]8;;\x07\
                 \x1b[65535b\r\n\x1b]133;D;{key}0\x07\x1b]9;{part}\x07\x1b]99;i={i};{part}\x07"
            )
            .as_bytes(),
        );
    }
    let state = pane.with_parser(|p| rune_json::to_string(&p.callbacks().state()).unwrap());
    // As much as the background host says in one go.
    assert!(state.len() < 4 << 20, "{}", state.len());
    assert!(pane.with_parser(|p| p.callbacks().title.chars().count()) <= 256);
    assert!(pane.take_alerts().len() < 100);
    assert!(
        begun.elapsed() < Duration::from_secs(40),
        "{:?}",
        begun.elapsed()
    );
}

/// The state of a terminal, with everything in it changed for something else.
#[test]
fn a_background_host_can_say_anything() {
    let pane = PaneShared::mock_with_scrollback(6, 30, 60);
    for i in 0..5 {
        pane.feed(
            format!(
                "\x1b]7;file:///C:/x\x07\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C;ls {i}\x07\
                 a\r\nb \x1b]8;;http://a\x07x\x1b]8;;\x07\r\n\x1b]133;D;{i}\x07\x1b[>1u"
            )
            .as_bytes(),
        );
    }
    let state = pane.with_parser(|p| rune_json::to_string(&p.callbacks().state()).unwrap());
    let style = theme::TERM_STYLE;
    hammer("state", 600, move |r| {
        // Numbers and words are changed; the rest stays, so that it is read to the end.
        let mut text = String::new();
        let mut rest = state.as_str();
        while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
            let end = rest[at..]
                .find(|c: char| !c.is_ascii_digit())
                .map_or(rest.len(), |n| at + n);
            text.push_str(&rest[..at]);
            match r.next(4) {
                0 => text.push_str(r.one(&["0", "1", "7", "65536", "18446744073709551615", "-1"])),
                1 => text.push_str(r.one(&["null", "281474976710655", "99", "300", "1.5"])),
                _ => text.push_str(&rest[at..end]),
            }
            rest = &rest[end..];
        }
        text.push_str(rest);
        let (rows, cols) = (1 + r.next(20) as u16, 1 + r.next(60) as u16);
        let line = r.next(200);
        Box::new(move || {
            let Ok(state) = rune_json::parse_owned(&text) else {
                return;
            };
            let pane = PaneShared::mock_with_scrollback(rows, cols, 40);
            pane.set_fold_output(2);
            pane.restore(cols, rows, b"a\r\nb\r\nc\r\n", &state);
            let mut view = TerminalView::new();
            for _ in 0..2 {
                view.mark_dirty();
                view.sync_if_dirty(&pane, style);
                pane.with_parser(|p| {
                    p.callbacks().command_at(Some(line));
                    p.callbacks().command_at(None);
                    p.callbacks().is_typing(p.screen());
                    p.callbacks().state();
                });
                pane.scroll_to_line(line);
                if let Some(c) = pane.with_parser(|p| p.callbacks().last_command().cloned()) {
                    pane.toggle_fold(&c);
                }
                pane.feed(b"\x1b]133;A\x07$ \x1b]133;C;x\x07y\r\n\x1b]133;D;0\x07\x1b[2J\x1b[H");
                pane.resize(cols + 3, rows + 1);
            }
        })
    });
}

const GIT: &[&str] = &[
    "# branch.oid ",
    "# branch.head ",
    "# branch.upstream ",
    "# branch.ab +",
    " -",
    "1 ",
    "2 ",
    "u ",
    "? ",
    "! ",
    ".M ",
    "R. ",
    "N... 100644 100644 100644 ",
    "0123456789abcdef0123456789abcdef01234567 ",
    "R100 ",
    "src/a b.rs",
    "../../x",
    "//evil/share",
    "C:/x",
    "\0",
    "\0",
    "\0",
    "diff --git a/x b/x\n",
    "@@ -1,3 +",
    "@@ -1 +1 @@\n",
    "+a\n",
    "-b\n",
    " c\n",
    "\\ No newline at end of file\n",
    "Binary files a and b differ\n",
    "filter.lfs.clean\n",
    "core.fsmonitor\n",
    "true",
];

#[test]
fn git_can_say_anything_about_a_repository() {
    let code = [
        include_str!("block/repo.rs"),
        include_str!("block/trust.rs"),
    ];
    let of = words(GIT, &code);
    hammer("git", 4000, |r| {
        let (out, at) = (r.text(&of, 80), r.next(9));
        Box::new(move || {
            for change in repo::parse_status(&out).changes {
                assert!(trust::is_inside(&change.path), "{:?}", change.path);
            }
            let diff = repo::split_diff(out.as_bytes());
            diff.patch(at);
            diff.line(at);
            diff.is_binary();
            trust::is_inside(&out);
        })
    });
}

/// Copy a folder with what is in it.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let to = to.join(e.file_name());
        if e.path().is_dir() {
            copy(&e.path(), &to);
        } else {
            std::fs::copy(e.path(), to).unwrap();
        }
    }
}

/// Git reads a repository's own files in its own way. Whatever they say, it doesn't end up at
/// settings that Halo hasn't looked at.
#[test]
fn git_does_not_go_where_halo_has_not_looked() {
    let p = repo::tests::committed("hostile-git");
    let mark = p.0.with_extension("ran");
    let _ = std::fs::remove_file(&mark);
    let inner = p.0.join("inner");
    std::fs::create_dir(&inner).unwrap();
    // As long as before, so git has to look inside.
    let text = std::fs::read_to_string(p.0.join("README.md")).unwrap();
    for folder in [&p.0, &inner] {
        std::fs::write(folder.join("README.md"), text.to_uppercase()).unwrap();
        std::fs::write(folder.join(".gitattributes"), "* filter=x\n").unwrap();
    }
    let own = p.0.join(".git");
    let settings = std::fs::read_to_string(own.join("config")).unwrap();
    copy(&own, &inner.join("own"));
    let bad = mark.to_string_lossy().replace('\\', "/");
    let bad = format!("{settings}[filter \"x\"]\n\tclean = \"touch '{bad}'; cat\"\n");
    std::fs::write(own.join("config"), &bad).unwrap();
    for name in [" own", "bad", "own/bad", ". own"] {
        copy(&own, &inner.join(name));
    }
    // Every one of the traps works.
    let status = |c: &mut std::process::Command| {
        assert!(c.args(["status", "-uno"]).status().unwrap().success());
    };
    std::fs::write(inner.join(".git"), "gitdir: bad").unwrap();
    status(&mut git(&inner));
    std::fs::remove_file(&mark).unwrap();

    let read = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = std::rc::Rc::clone(&read);
    let of = [
        "own",
        "own",
        " own",
        "bad",
        ". own",
        "/",
        "\\",
        "./",
        "../",
        "../inner/",
        " ",
        "\t",
        "\n",
        "\r",
        "\r\n",
        ".",
        "\0",
        "\"",
        "#",
        "gitdir: ",
    ];
    let mut n = 0;
    hammer("folders", 60, |r| {
        let start = ["gitdir: ", "gitdir: own", "gitdir: ", "gitdir:", ""][r.next(5)];
        let pointer = format!("{start}{}", r.text(&of, 4));
        let shared = (r.next(4) == 0).then(|| r.text(&of, 4));
        let (inner, mark, seen) = (inner.clone(), mark.clone(), std::rc::Rc::clone(&seen));
        // Settings of their own, or the answer would be remembered.
        n += 1;
        let settings = format!("{settings}# {n}\n");
        Box::new(move || {
            std::fs::write(inner.join("own/config"), settings).unwrap();
            std::fs::write(inner.join(".git"), &pointer).unwrap();
            let common = inner.join("own/commondir");
            let _ = std::fs::remove_file(&common);
            if let Some(shared) = &shared {
                std::fs::write(&common, shared).unwrap();
            }
            seen.set(seen.get() + usize::from(trust::may_read(&inner)));
            repo::branch(&inner, Duration::from_secs(10));
            assert!(!mark.exists(), "{pointer:?} {shared:?}");
        })
    });
    // Often enough it was really let in.
    println!("folders: git was let in {} times", read.get());
    assert!(read.get() > 3);
}

const PRINTED: &[&str] = &[
    "commit ",
    "0123456789abcdef0123456789abcdef01234567",
    "Author: ",
    "Date:   ",
    "diff --git a/x b/x",
    "\n+++ b/",
    "\n--- a/",
    "\n@@ -1,3 +1,4 @@",
    "\n@@ -",
    ",",
    " @@",
    "\n+",
    "\n-",
    "\n ",
    "## main...origin/main [ahead ",
    "]",
    "?? ",
    " M ",
    "UU ",
    "R  a -> b",
    "\tmodified:   ",
    "Changes not staged for commit:\n",
    "On branch ",
    "error[E0308]: ",
    "error: ",
    "warning: ",
    "  --> src/",
    ":",
    ": ",
    "test ",
    " ... FAILED",
    " ... ok",
    "---- ",
    " stdout ----",
    "thread '",
    "' panicked at ",
    "failures:\n",
    "test result: ",
    "-rw-r--r-- ",
    "drwxr-xr-x ",
    "total ",
    " -> ",
    "Mode ",
    "LastWriteTime ",
    "----  ",
    "-a--- ",
    "    Directory: C:\\",
    "12/24/2026  10:00 AM ",
    "NAME   ",
    "CONTAINER ID   ",
    "  ",
    "|",
    "src/a.rs(1,2): error TS1: ",
    "{",
    "}",
    "[",
    "\"a\": ",
    "\"",
    "null",
    "true",
    "\\u00",
    "✖ ",
    "  1:2  error  x",
    "index 1..2",
    "rename from ",
    "Binary files a and b differ",
];

#[test]
fn output_can_be_anything_as_a_table() {
    let commands = [
        "git status",
        "git status -s",
        "git log",
        "git log --oneline",
        "git diff",
        "git show",
        "git branch",
        "git stash list",
        "cargo test",
        "cargo build",
        "ls -la",
        "dir",
        "docker ps",
        "kubectl get pods",
        "tsc",
        "eslint .",
        "gcc a.c",
        "cat x.json",
        "ls 日本",
        "git",
        "",
    ];
    let of = words(PRINTED, &[include_str!("block/lens.rs")]);
    hammer("tables", 6000, |r| {
        let command = r.one(&commands);
        let text = r.text(&of, 40);
        Box::new(move || {
            if let Some(report) = lens::read(command, &text) {
                let (command, text) = (command.to_string(), text.clone());
                let mut table = Output::new(command, String::new(), text, report);
                crate::block::drawn(&mut table, 12, 60);
            }
            lens::words(&text);
        })
    });
}

const MARKDOWN: &[&str] = &[
    "# ",
    "## ",
    "- ",
    "* ",
    "+ ",
    "1. ",
    "9999999999. ",
    "> ",
    ">> ",
    "- [ ] ",
    "- [x] ",
    "[~]",
    "```",
    "````",
    "~~~",
    "```mermaid\n",
    "graph TD; A-->B",
    "|",
    "| a | b |\n|---|:-:|\n| 1 | 2 |\n",
    "\\|",
    "---",
    "===",
    "***",
    "**",
    "*",
    "_",
    "__",
    "~~",
    "`",
    "[",
    "](",
    ")",
    "![",
    "<",
    ">",
    "<!--",
    "-->",
    "<b>",
    "https://a.b",
    "[^1]",
    "[^1]: ",
    "\\",
    "&amp;",
    "    ",
    "  ",
    "\n\n",
    "\n",
    "\r\n",
    "+++\n",
    "---\n",
    "[!NOTE]",
    "$$",
    ":",
    "\ttab",
];

#[test]
fn a_page_can_hold_anything() {
    let code = [
        include_str!("block/dress.rs"),
        include_str!("block/doc.rs"),
        include_str!("block/typing.rs"),
        include_str!("block/tidy.rs"),
    ];
    let of = words(MARKDOWN, &code);
    hammer("pages", 1500, |r| {
        let text = r.text(&of, 60);
        let (a, b, what) = (r.next(200), r.next(200), r.next(12));
        let more = r.text(&of, 5);
        Box::new(move || {
            let mut dresser = dress::Dresser::default();
            dresser.dress(&text);
            dresser.diagram(&text);
            let mut doc = crate::block::doc::Doc::default();
            doc.set(&text);
            doc.find("a");
            let tidied = tidy::tidy(&text);
            let near = |at: usize| {
                let at = at.min(text.len());
                (0..=at)
                    .rev()
                    .find(|i| text.is_char_boundary(*i))
                    .unwrap_or(0)
            };
            tidy::moved(&text, &tidied, near(a));
            let mut e = TextEdit::new(&text);
            (e.anchor, e.focus) = (near(a), near(b));
            match what {
                0 => drop(typing::enter(&mut e, true)),
                1 => typing::tab(&mut e, false, true),
                2 => typing::tab(&mut e, true, true),
                3 => drop(typing::backspace(&mut e)),
                4 => typing::wrap(&mut e, "**"),
                5 => drop(typing::around(&mut e, "`")),
                6 => typing::paste(&mut e, &more, true),
                7 => typing::link(&mut e, "https://a.b"),
                8 => typing::heading(&mut e, 1 + a % 6),
                9 => typing::task(&mut e),
                10 => drop(typing::flip(&mut e, near(a))),
                _ => drop(typing::enter(&mut e, false)),
            }
            assert!(e.text.is_char_boundary(e.focus) && e.text.is_char_boundary(e.anchor));
        })
    });
}

#[test]
fn a_board_can_hold_anything() {
    let code = [
        include_str!("block/todo.rs"),
        include_str!("block/board.rs"),
    ];
    let of = words(MARKDOWN, &code);
    hammer("boards", 3000, |r| {
        let text = r.text(&of, 50);
        let title = r.text(&of, 4);
        let places = [r.next(4), r.next(6), r.next(4), r.next(6)];
        Box::new(move || {
            let columns = todo::columns(&text);
            todo::card_at(&columns, places[1]);
            let (from, to) = ((places[0], places[1]), (places[2], places[3]));
            todo::tick(&text, from);
            todo::place_card(&text, from, to);
            todo::add(&text, to, &title);
            todo::rename(&text, from, &title);
            todo::remove(&text, from);
        })
    });
}

const SETTINGS: &[&str] = &[
    "theme",
    "leader",
    "scrollback",
    "font_size",
    "agents",
    "[keys]",
    "[",
    "]",
    "\"",
    "'",
    "=",
    " = ",
    ",",
    "#",
    "true",
    "false",
    "\"ctrl+b\"",
    "ctrl+",
    "leader ",
    "+",
    "++",
    "layout",
    "name",
    "folder",
    "auto",
    "run",
    "show",
    "path",
    "1 | 2",
    "(",
    ")",
    "%",
    "/",
    "60%",
    "[1]",
    "\\",
    "\\u",
    "halo-session 2",
    "workspace",
    "pane",
    "tree",
    "(split right 0.5 (leaf 1) (leaf 2))",
    "(leaf ",
    "split",
    "right",
    "down",
    "\n",
    "\n",
    "active",
    "zoom",
    "float",
    "parked",
];

#[test]
fn a_settings_file_can_hold_anything() {
    let whole = crate::app::State::demo_quad()
        .to_session()
        .expect("a session")
        .to_text();
    let code = [
        include_str!("config.rs"),
        include_str!("config/edit.rs"),
        include_str!("config/settings.rs"),
        include_str!("keymap.rs"),
        include_str!("palette.rs"),
        include_str!("preset.rs"),
        include_str!("session.rs"),
    ];
    let of = words(SETTINGS, &code);
    hammer("settings", 4000, |r| {
        let text = r.text(&of, 40);
        let mut session = whole.clone();
        // A session that was damaged, rather than one that never was.
        for _ in 0..r.next(4) {
            let at = r.next(session.len() + 1);
            let at = (0..=at)
                .rev()
                .find(|i| session.is_char_boundary(*i))
                .unwrap_or(0);
            let part = r.text(&of, 4);
            session.insert_str(at, &part);
        }
        let key = r.text(&of, 3);
        Box::new(move || {
            let (new, _) = config::parse_over(&text, &Config::default());
            let _ = new.cursor_shape();
            let _ = crate::keymap::Keymap::new(&new);
            let _ = crate::keymap::Chord::parse(&key);
            let _ = crate::palette::Action::from_name(&key);
            let edit = config::edit::Edit {
                table: "",
                key: "agents".into(),
                value: Some("[]".into()),
            };
            config::edit::apply(&text, &edit);
            let _ = Preset::from_text(&text);
            let _ = crate::preset::read_layout(&key);
            for text in [&text, &session] {
                if let Some(s) = Session::from_text(text) {
                    // What was read can be written, and is read as the same again.
                    let written = s.to_text();
                    let again = Session::from_text(&written).expect("its own text");
                    assert_eq!(again.to_text(), written);
                }
            }
        })
    });
}

/// What nests goes as deep as somebody likes.
#[test]
fn deep_nesting_does_not_run_out_of_stack() {
    let deep = 60_000;
    let texts = [
        "> ".repeat(deep),
        "- ".repeat(deep),
        "[".repeat(deep),
        "![".repeat(deep) + &"](x)".repeat(deep),
        "*a ".repeat(deep),
        "(split right 0.5 ".repeat(deep),
        "(1 | ".repeat(deep),
    ];
    let begun = Instant::now();
    for text in &texts {
        let mut doc = crate::block::doc::Doc::default();
        doc.set(text);
        dress::Dresser::default().dress(text);
        let _ = Session::from_text(&format!("halo-session 2\nworkspace a\ntree {text}\n"));
        let _ = crate::preset::read_layout(text);
    }
    let nested = "[".repeat(deep) + &"]".repeat(deep);
    assert!(rune_json::parse_owned(&nested).is_err());
    lens::read("cat a.json", &nested);
    println!("nesting: {:?}", begun.elapsed());
}

/// Keys and mouse on a window full of such text.
#[test]
fn keys_work_on_a_window_full_of_nonsense() {
    let of = words(ESCAPES, TERMINAL);
    hammer("window", 60, |r| {
        let text = r.text(&of, 80);
        let keys: Vec<(usize, usize)> = (0..30).map(|_| (r.next(24), r.next(8))).collect();
        Box::new(move || {
            let mut s = crate::app::State::demo_quad();
            let mut tx = rune::Tx::default();
            for (key, mods) in keys {
                for w in &s.workspaces {
                    for p in w.panes.values() {
                        p.shared.feed(text.as_bytes());
                    }
                }
                let begun = Instant::now();
                crate::app::poll(&mut s, 0.016, &mut tx);
                let mods = Mods {
                    ctrl: mods & 1 != 0,
                    cmd: mods & 1 != 0,
                    shift: mods & 2 != 0,
                    alt: mods & 4 != 0,
                    ..Mods::NONE
                };
                let key = [
                    Key::Up,
                    Key::Down,
                    Key::Left,
                    Key::Right,
                    Key::PageUp,
                    Key::PageDown,
                    Key::Home,
                    Key::End,
                    Key::Enter,
                    Key::Escape,
                    Key::Tab,
                    Key::Backspace,
                    Key::Delete,
                    Key::Function(3),
                    Key::Text("é".into()),
                    Key::Text("a".into()),
                    Key::Command('b'),
                    Key::Command('f'),
                    Key::Command('d'),
                    Key::Command('p'),
                    Key::Command('l'),
                    Key::Command('i'),
                    Key::Command('x'),
                    Key::Text("%".into()),
                ][key]
                    .clone();
                // Neither the user's files nor their clipboard belong in a test.
                crate::app::on_key_capture(&mut s, &KeyEvent { key, mods }, &mut tx);
                let took = begun.elapsed();
                assert!(took.as_millis() < 1500, "a frame and a key took {took:?}");
            }
        })
    });
}

#[test]
fn tests_change_only_temporary_files() {
    use crate::block::browse::disk;
    let mine = std::env::current_dir().unwrap();
    let file = mine.join("Cargo.toml");
    assert!(disk::bin(std::slice::from_ref(&file)).is_err());
    assert!(disk::rename(&file, "x").is_err());
    assert!(disk::make(&mine, "x", false).is_err());
    assert!(disk::put(std::slice::from_ref(&file), &std::env::temp_dir(), true).is_err());
    assert!(crate::session::write(&mine.join("x"), "x").is_err());
    assert!(file.exists() && !mine.join("x").exists());
}

#[test]
fn the_window_gets_its_turn_whatever_is_printed() {
    for costly in ["\x1b[65535b", "\x1b[65535S", "\x1b[2J", "\x1bc"] {
        let pane = PaneShared::mock(24, 80);
        let text = format!("x{}", costly.repeat((64 << 10) / costly.len()));
        let done = std::sync::atomic::AtomicBool::new(false);
        let begun = Instant::now();
        let mut longest = Duration::ZERO;
        std::thread::scope(|scope| {
            scope.spawn(|| {
                pane.feed(text.as_bytes());
                done.store(true, Ordering::Release);
            });
            while !done.load(Ordering::Acquire) {
                let asked = Instant::now();
                pane.with_parser(|p| p.screen().size());
                longest = longest.max(asked.elapsed());
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        // Next to the whole, as a busy computer makes both longer.
        let all = begun.elapsed();
        println!("{costly:?}: {all:?}, the window waited {longest:?} at most");
        assert!(longest < Duration::from_millis(100) || longest * 4 < all);
    }
}

#[test]
fn a_program_can_ask_for_anything() {
    let code = [include_str!("cli.rs"), include_str!("control.rs")];
    let of = words(
        &["split", "new", "send", "run", "wait", "--", "-", "+"],
        &code,
    );
    hammer("requests", 6000, |r| {
        let mut args: Vec<String> = (0..1 + r.next(7))
            .map(|_| match r.next(4) {
                0 => r.number().to_string(),
                1 => format!("{}{}", r.one(&of), r.number()),
                2 => r.one(&of).trim().to_string(),
                _ => r.text(&of, 4),
            })
            .collect();
        let verbs = [
            "split", "new", "send", "run", "wait", "capture", "open", "ls",
        ];
        args.insert(0, r.one(&verbs).to_string());
        Box::new(move || {
            let _ = crate::cli::parse(&args);
            for arg in &args {
                let _ = crate::control::key(arg);
            }
        })
    });
}

/// Text and movements that meet at the edges of a screen of a few cells.
fn edges(r: &mut Rng) -> String {
    let mut out = String::new();
    for _ in 0..1 + r.next(24) {
        let n = r.next(8);
        match r.next(5) {
            0 | 1 => out.push_str(r.one(&[
                "a", "ab", " ", "日", "日本", "é", "e\u{301}", "❤", "\u{fe0f}", "\u{200d}", "👩",
                "\u{17d8}", "\u{301}", "🇩", "🇪", "ｱ", "\u{ad}", "\t", "\u{8}", "\r", "\n",
            ])),
            2 | 3 => {
                let end = r.one(&[
                    "@", "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "P", "S",
                    "T", "X", "Z", "`", "a", "b", "d", "e", "f", "g", "m", "r", "s", "u",
                ]);
                match r.next(3) {
                    0 => out.push_str(&format!("\x1b[{n}{end}")),
                    1 => out.push_str(&format!("\x1b[{};{n}{end}", r.next(8))),
                    _ => out.push_str(&format!("\x1b[{}{end}", r.number())),
                }
            }
            _ => out.push_str(r.one(&[
                "\x1b7",
                "\x1b8",
                "\x1bD",
                "\x1bE",
                "\x1bM",
                "\x1bH",
                "\x1b[?6h",
                "\x1b[?6l",
                "\x1b[?7l",
                "\x1b[?7h",
                "\x1b[4h",
                "\x1b[4l",
                "\x1b[?1049h",
                "\x1b[?1049l",
                "\x1b[?47h",
                "\x1b[?47l",
                "\x1bc",
                "\x1b[!p",
                "\x1b#8",
                "\x1b[?69h",
                "\x1b[2;3r",
                "\x1b[?2026h",
                "\x1b[?2026l",
            ])),
        }
    }
    out
}

#[test]
fn the_smallest_screen_holds_anything() {
    let size = |n: usize| std::num::NonZeroU16::new(n as u16 + 1).unwrap();
    hammer("edges", 30_000, |r| {
        let (rows, cols, lines) = (size(r.next(4)), size(r.next(6)), r.next(8));
        let steps: Vec<_> = (0..1 + r.next(5))
            .map(|_| (edges(r), r.next(8), size(r.next(5)), size(r.next(7))))
            .collect();
        Box::new(move || {
            let mut p = vt100::Parser::new(rows, cols, lines);
            for (text, what, rows, cols) in &steps {
                p.process(text.as_bytes());
                match what {
                    0 | 1 => p.screen_mut().set_size(*rows, *cols),
                    2 => p.screen_mut().set_scrollback(usize::from(rows.get())),
                    3 => {
                        let mut other = vt100::Parser::new(*rows, *cols, lines);
                        other.process(p.screen().replay(20).as_bytes());
                        other.process(&p.screen().contents_formatted().into_bytes());
                    }
                    _ => {}
                }
                let screen = p.screen();
                let (rows, cols) = screen.size();
                for row in 0..rows.get() {
                    let cell = |col| screen.cell(row, col);
                    for col in 0..cols.get() {
                        let wide = cell(col).is_some_and(|c| c.is_wide());
                        let next = cell(col + 1).is_some_and(|c| c.is_wide_continuation());
                        assert_eq!(wide, next, "{row}:{col} of {rows}x{cols} after {steps:?}");
                    }
                }
            }
        })
    });
}
