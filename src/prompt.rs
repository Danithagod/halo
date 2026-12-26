//! What a terminal's prompt looks like: a few styles to choose from, or the shell's own. Each is
//! made of pieces, which the settings draw as they are and shells get as text for their prompt
//! (see `terminal/shell/`). The colors are the terminal's 16, so they go with the theme.

use std::path::Path;

pub struct Style {
    pub name: &'static str,
    pub title: &'static str,
}

const fn style(name: &'static str, title: &'static str) -> Style {
    Style { name, title }
}

/// The styles. The first leaves the prompt to the shell and to what the user has set up for it.
pub const STYLES: [Style; 11] = [
    style("own", "The shell's own"),
    style("short", "Short"),
    style("line", "Line"),
    style("two-lines", "Two lines"),
    style("slashes", "Slashes"),
    style("bar", "Bar"),
    style("tag", "Tag"),
    style("fade", "Fade"),
    style("blocks", "Blocks"),
    style("arrows", "Arrows"),
    style("frame", "Frame"),
];

pub const NAMES: [&str; STYLES.len()] = {
    let mut names = [""; STYLES.len()];
    let mut i = 0;
    while i < names.len() {
        names[i] = STYLES[i].name;
        i += 1;
    }
    names
};

/// What a piece says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Say {
    Text(&'static str),
    /// The folder, without the start of a long way there.
    Folder,
    /// The folder's name alone.
    Name,
    Branch,
    /// How the last command ended.
    Code,
    /// On to the next line.
    Break,
}

/// Something in a prompt, in one of the terminal's colors and on one of them. On a color but in
/// none it is cut out of it: the terminal's background shows, which every color goes with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    pub say: Say,
    pub ink: Option<u8>,
    pub on: Option<u8>,
}

const RED: u8 = 1;
const GREEN: u8 = 2;
const BLUE: u8 = 4;
const PINK: u8 = 5;
const DARK: u8 = 0;
const GRAY: u8 = 8;
const LIGHT: u8 = 15;

/// The pieces of a style, in a folder with a git branch or without, after a command that failed
/// or didn't. Nothing for the shell's own prompt. A failure always shows in more than a color, as
/// some themes have no red among the terminal's.
pub fn pieces(name: &str, branch: bool, failed: bool) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut put = |say, ink, on| out.push(Piece { say, ink, on });
    // The branch and the failure, each after `gap`.
    let rest = |put: &mut dyn FnMut(Say, Option<u8>, Option<u8>), gap, line, ink| {
        for (say, ink) in [
            branch.then_some((Say::Branch, ink)),
            failed.then_some((Say::Code, RED)),
        ]
        .into_iter()
        .flatten()
        {
            put(Say::Text(gap), Some(line), None);
            put(say, Some(ink), None);
        }
    };
    let mark = Some(if failed { RED } else { GREEN });
    let tone = if failed { RED } else { BLUE };
    match name {
        "short" => {
            put(Say::Name, Some(BLUE), None);
            if failed {
                put(Say::Text(" "), Some(RED), None);
                put(Say::Code, Some(RED), None);
            }
            put(Say::Text(" ❯ "), mark, None);
        }
        "line" => {
            put(Say::Folder, Some(BLUE), None);
            rest(&mut put, " ", GRAY, PINK);
            put(Say::Text(" ❯ "), mark, None);
        }
        "two-lines" => {
            put(Say::Folder, Some(BLUE), None);
            rest(&mut put, " ", GRAY, PINK);
            put(Say::Break, mark, None);
            put(Say::Text("❯ "), mark, None);
        }
        "slashes" => {
            put(Say::Folder, Some(LIGHT), None);
            rest(&mut put, " // ", GRAY, BLUE);
            put(Say::Text(" >> "), mark, None);
        }
        "tag" => {
            put(Say::Text(" "), None, Some(tone));
            put(Say::Name, None, Some(tone));
            put(Say::Text(" "), None, Some(tone));
            rest(&mut put, " ", GRAY, PINK);
            put(Say::Text(" ❯ "), mark, None);
        }
        "bar" => {
            put(Say::Text("▍ "), Some(tone), None);
            put(Say::Folder, Some(LIGHT), None);
            rest(&mut put, "  ", GRAY, GRAY);
            put(Say::Break, Some(tone), None);
            put(Say::Text("▍ "), Some(tone), None);
        }
        "fade" => {
            put(Say::Text(" "), None, Some(tone));
            put(Say::Folder, None, Some(tone));
            put(Say::Text(" "), None, Some(tone));
            put(Say::Text("▓▒░"), Some(tone), None);
            rest(&mut put, " ", GRAY, PINK);
            put(Say::Text(" ❯ "), mark, None);
        }
        "frame" => {
            put(Say::Text("┌─ "), Some(GRAY), None);
            put(Say::Folder, Some(BLUE), None);
            rest(&mut put, " ─ ", GRAY, PINK);
            put(Say::Break, Some(GRAY), None);
            put(Say::Text("└─"), Some(GRAY), None);
            put(Say::Text("❯ "), mark, None);
        }
        "blocks" | "arrows" => {
            let mut parts = vec![(Say::Folder, None, BLUE)];
            parts.extend(branch.then_some((Say::Branch, Some(LIGHT), DARK)));
            parts.extend(failed.then_some((Say::Code, None, RED)));
            for (i, &(say, ink, on)) in parts.iter().enumerate() {
                let on = Some(on);
                put(Say::Text(" "), ink, on);
                if say == Say::Branch {
                    put(Say::Text("\u{e0a0} "), ink, on);
                }
                put(say, ink, on);
                put(Say::Text(" "), ink, on);
                if name == "arrows" {
                    let next = parts.get(i + 1).map(|p| p.2);
                    put(Say::Text("\u{e0b0}"), on, next);
                }
            }
            put(Say::Text(" "), None, None);
        }
        _ => {}
    }
    out
}

/// What a style looks like in a terminal, for the settings to show.
pub fn sample(name: &str) -> String {
    let mut out = prompt(Shell::Plain, &pieces(name, true, false));
    for (from, to) in [
        ("\x01", "~/code/halo"),
        ("\x02", "halo"),
        ("\x03", "main"),
        ("\x0b", "\r\n"),
    ] {
        out = out.replace(from, to);
    }
    if out.is_empty() {
        out.push_str("\x1b[90mAs your shell files set it up");
    } else {
        out.push_str("cargo test");
    }
    out
}

/// How a shell wants what isn't text of its prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shell {
    /// Told apart by the characters 1 to 4, which no name has, and 11 for the next line.
    Plain,
    Bash,
    Zsh,
    Cmd,
}

fn escape(shell: Shell, codes: &str) -> String {
    match shell {
        Shell::Plain => format!("\x1b[{codes}m"),
        Shell::Bash => format!("\\[\\e[{codes}m\\]"),
        Shell::Zsh => format!("%{{\x1b[{codes}m%}}"),
        Shell::Cmd => format!("$E[{codes}m"),
    }
}

fn say(shell: Shell, what: Say) -> String {
    let of = |plain: &str, bash: &str, zsh: &str, cmd: &str| {
        let all = [plain, bash, zsh, cmd];
        all[shell as usize].to_string()
    };
    match what {
        Say::Text(t) => t.to_string(),
        Say::Folder => of("\x01", "${__halo_dir}", "%5v", "$P"),
        Say::Name => of("\x02", "${__halo_name}", "%6v", "$P"),
        Say::Branch => of("\x03", "${__halo_git}", "%7v", ""),
        Say::Code => of("\x04", "${__halo_code}", "%8v", ""),
        Say::Break => of("\x0b", "\\n", "\x0b", "$_"),
    }
}

/// A prompt as a shell takes it.
fn prompt(shell: Shell, pieces: &[Piece]) -> String {
    let mut out = String::new();
    let mut now = (None, None);
    for p in pieces {
        if now != (p.ink, p.on) {
            let color = |c: u8, from: u8| u32::from(c % 8 + from + if c < 8 { 0 } else { 60 });
            let codes = match (p.ink, p.on) {
                (None, None) => "0".to_string(),
                (Some(ink), None) => format!("0;{}", color(ink, 30)),
                (Some(ink), Some(on)) => format!("0;{};{}", color(ink, 30), color(on, 40)),
                (None, Some(on)) => format!("0;7;{}", color(on, 30)),
            };
            out += &escape(shell, &codes);
            now = (p.ink, p.on);
        }
        out += &say(shell, p.say);
    }
    if now != (None, None) {
        out += &escape(shell, "0");
    }
    out
}

/// What the scripts read at each prompt: how many lines there are above the last and how that
/// ends, as it is and after a failure, then the prompt without anything, with a branch, after a
/// failure, and with both.
fn file(shell: Shell, name: &str) -> String {
    let above = |p: &&Piece| p.say == Say::Break;
    let mut out = pieces(name, false, false)
        .iter()
        .filter(above)
        .count()
        .to_string();
    // PowerShell writes the end again while what is typed has an error, and then without one.
    for failed in [false, true] {
        out.push('\t');
        if let Some(Piece { say, ink, on }) = pieces(name, false, failed).pop() {
            let say = match say {
                Say::Text(t) if t.trim().is_empty() => say,
                Say::Text(t) => Say::Text(t.trim_start()),
                _ => say,
            };
            out += &prompt(Shell::Plain, &[Piece { say, ink, on }]);
        }
    }
    out.push('\n');
    for (failed, branch) in [(false, false), (false, true), (true, false), (true, true)] {
        // Variables that are always empty tell the scripts that it is one of these.
        out += match shell {
            Shell::Bash => "${__halo_on}",
            Shell::Zsh => "%9v",
            _ => "",
        };
        out += &prompt(shell, &pieces(name, branch, failed));
        out.push('\n');
    }
    out
}

/// The prompt for `cmd`, which can't tell the branch or how a command ended.
pub fn cmd(name: &str) -> Option<String> {
    let pieces = pieces(name, false, false);
    (!pieces.is_empty()).then(|| prompt(Shell::Cmd, &pieces))
}

/// The start of the names of the files in `folder`.
pub fn base(folder: &Path) -> String {
    let base = folder.join("prompt").to_string_lossy().into_owned();
    // bash takes these on Windows too.
    if cfg!(windows) {
        base.replace('\\', "/")
    } else {
        base
    }
}

/// Have the shells use this style from their next prompt on.
pub fn write(folder: &Path, name: &str) -> std::io::Result<()> {
    let base = base(folder);
    for (shell, end) in [
        (Shell::Plain, ""),
        (Shell::Bash, "-bash"),
        (Shell::Zsh, "-zsh"),
    ] {
        let path = format!("{base}{end}");
        if pieces(name, false, false).is_empty() {
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => continue,
            }
        }
        // In one step, as a shell may be reading it.
        let new = format!("{path}.new");
        std::fs::create_dir_all(folder)?;
        std::fs::write(&new, file(shell, name))?;
        std::fs::rename(&new, &path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_style_shows_where_it_is() {
        assert!(pieces("own", true, true).is_empty() && cmd("own").is_none());
        for name in &NAMES[1..] {
            let of = |branch, failed| pieces(name, branch, failed);
            let has = |all: &[Piece], say| all.iter().any(|p| p.say == say);
            assert!(
                has(&of(false, false), Say::Folder) || has(&of(false, false), Say::Name),
                "{name}"
            );
            assert_ne!(of(false, false), of(false, true), "{name}");
            assert!(has(&of(false, true), Say::Code), "{name}");
            assert!(!has(&of(false, true), Say::Branch) && !has(&of(true, false), Say::Code));
            assert!(cmd(name).unwrap().contains("$P"), "{name}");
        }
    }

    /// What a prompt says can be read in every theme, and a failure never looks like a success.
    #[test]
    fn every_style_can_be_read_in_every_theme() {
        use crate::theme::{LOOKS, contrast, term_of};
        for (look, l) in LOOKS.iter().enumerate() {
            let t = term_of(look);
            let color = |c: Option<u8>| c.map(|c| t.indexed[usize::from(c)]);
            for name in &NAMES[1..] {
                for (branch, failed) in [(false, false), (true, false), (false, true), (true, true)]
                {
                    let all = pieces(name, branch, failed);
                    for p in &all {
                        let shape = |s: &str| s.trim().is_empty() || s == "\u{e0b0}";
                        if p.say == Say::Break || matches!(p.say, Say::Text(s) if shape(s)) {
                            continue;
                        }
                        let on = color(p.on).unwrap_or(t.bg);
                        let ink = color(p.ink).unwrap_or(t.bg);
                        let ratio = contrast(ink, on);
                        let what = (l.name, name, p.say);
                        assert!(ratio >= 4.5, "{what:?} has contrast {ratio:.2}");
                    }
                    let red = all.iter().any(|p| [p.ink, p.on].contains(&Some(RED)));
                    assert_eq!(red, failed, "{} {name}", l.name);
                }
            }
        }
    }

    #[test]
    fn prompts_are_written_the_way_each_shell_reads_them() {
        let short = |shell| prompt(shell, &pieces("short", false, true));
        assert_eq!(
            short(Shell::Plain),
            "\x1b[0;34m\x02\x1b[0;31m \x04 ❯ \x1b[0m"
        );
        assert_eq!(
            short(Shell::Bash),
            r"\[\e[0;34m\]${__halo_name}\[\e[0;31m\] ${__halo_code} ❯ \[\e[0m\]"
        );
        assert_eq!(short(Shell::Cmd), "$E[0;34m$P$E[0;31m  ❯ $E[0m");
        let blocks = prompt(Shell::Plain, &pieces("blocks", true, false));
        assert!(blocks.contains("\x1b[0;7;34m \x01 \x1b[0;97;40m"));
        for name in &NAMES[1..] {
            for shell in [Shell::Plain, Shell::Bash, Shell::Zsh] {
                assert_eq!(file(shell, name).lines().count(), 5, "{name}");
            }
        }
        let frame = "1\t\x1b[0;32m❯ \x1b[0m\t\x1b[0;31m❯ \x1b[0m\n";
        assert!(file(Shell::Plain, "frame").starts_with(frame));
        assert!(file(Shell::Plain, "blocks").starts_with("0\t \t \n"));
    }
}
