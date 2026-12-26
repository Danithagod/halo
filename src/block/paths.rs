//! Finding paths to files in a line of output: `src/app.rs:120:5`, `lib.ts(12,5)`,
//! `File "x.py", line 3`.

use std::path::{Path, PathBuf};

/// Folders above the shell's in which a relative path is looked for. Build tools print paths
/// from the project's root, wherever in it they were started.
const ABOVE: usize = 5;

/// Text that could be the path of a file. The indexes are of characters.
#[derive(Clone, Debug, PartialEq)]
pub struct Guess {
    pub start: usize,
    pub end: usize,
    pub path: String,
    /// 0 when it names no line.
    pub line: usize,
}

/// Characters that end a path without quotes around it.
fn ends_path(c: char) -> bool {
    c.is_whitespace() || c.is_control() || "\"'`<>|*?│┃║".contains(c)
}

/// Take `:12:5` or `(12,5)` off the end of `text`. Returns the path and the line.
pub(super) fn take_line(text: &[char]) -> (usize, usize) {
    let digits = |end: usize| {
        let n = text[..end]
            .iter()
            .rev()
            .take_while(|c| c.is_ascii_digit())
            .count();
        let value = text[end - n..end]
            .iter()
            .collect::<String>()
            .parse::<usize>()
            .ok();
        value.map(|v| (end - n, v))
    };
    let end = text.len();
    if text.last() == Some(&')')
        && let Some((at, last)) = digits(end - 1)
        && at > 0
    {
        if text[at - 1] == '(' {
            return (at - 1, last);
        }
        if text[at - 1] == ','
            && let Some((at, line)) = digits(at - 1)
            && at > 0
            && text[at - 1] == '('
        {
            return (at - 1, line);
        }
    }
    let Some((at, last)) = digits(end).filter(|(at, _)| *at > 1 && text[at - 1] == ':') else {
        return (end, 0);
    };
    match digits(at - 1).filter(|(a, _)| *a > 1 && text[a - 1] == ':') {
        Some((a, line)) => (a - 1, line),
        None => (at - 1, last),
    }
}

/// Whether a path leads to another computer, or could. Opening one sends the user's credentials
/// to whoever printed it.
pub fn is_remote(path: &str) -> bool {
    let slash = |c: u8| matches!(c, b'/' | b'\\');
    // `\\??\UNC\…` is another way to say `\\\\…`.
    matches!(path.as_bytes(), [a, b, ..] if slash(*a) && (slash(*b) || *b == b'?'))
}

/// Whether a file is a link to another computer, or to a link that is one.
pub fn leads_away(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|about| about.is_symlink()) && is_away(path)
}

/// Whether a link anywhere in `path` leads to another computer. The links are read one by one, and
/// none is followed before it is known where it leads.
pub fn is_away(path: &Path) -> bool {
    /// More than this in a row are taken for a circle.
    const LINKS: usize = 40;
    let from = |path: &Path| is_remote(&path.to_string_lossy());
    if from(path) {
        // It is already there, and so are the folders above. Asking about each takes long.
        return std::fs::read_link(path).is_ok_and(|to| from(&to));
    }
    let mut path = clean(path);
    for _ in 0..LINKS {
        let above: Vec<&Path> = path.ancestors().collect();
        let link = (above.iter().rev()).find_map(|p| Some((*p, std::fs::read_link(p).ok()?)));
        let Some((at, to)) = link else {
            return false;
        };
        if from(&to) {
            return true;
        }
        let rest = path.strip_prefix(at).unwrap_or(Path::new(""));
        path = clean(&at.parent().unwrap_or(at).join(to).join(rest));
    }
    true
}

/// Whether text could be a path at all. Words are let through only when they look like the name
/// of a file, so that reading a page of prose asks the disk for nothing.
fn like_path(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() > 1
        && b.len() < 1024
        && !is_remote(path)
        && !path.contains("://")
        && (path.contains(['.', '/', '\\']) || b[0].is_ascii_uppercase())
        && path.chars().any(char::is_alphanumeric)
}

/// The paths character `at` of a line may belong to, the likeliest first.
pub fn guesses(line: &[char], at: usize) -> Vec<Guess> {
    let mut out: Vec<Guess> = Vec::new();
    if line.get(at).is_none_or(|c| c.is_whitespace()) {
        return out;
    }
    let mut add = |start: usize, end: usize, line_after: usize| {
        let (len, on) = take_line(&line[start..end]);
        let path: String = line[start..start + len].iter().collect();
        if like_path(&path) && (start..end).contains(&at) {
            out.push(Guess {
                start,
                end,
                path,
                line: if on == 0 { line_after } else { on },
            });
        }
    };
    // Between quotes a path may have spaces.
    for quote in ['"', '\'', '`'] {
        let before = line[..at].iter().rposition(|c| *c == quote);
        let odd = line[..at].iter().filter(|c| **c == quote).count() % 2 == 1;
        let after = line[at..].iter().position(|c| *c == quote).map(|i| at + i);
        if let (Some(before), Some(after), true) = (before, after, odd) {
            let rest: String = line[after + 1..].iter().take(24).collect();
            let named = rest.strip_prefix(", line ").map(|r| {
                r.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0)
            });
            add(before + 1, after, named.unwrap_or(0));
        }
    }
    let mut start = line[..at]
        .iter()
        .rposition(|c| ends_path(*c))
        .map_or(0, |i| i + 1);
    let mut end = line[at..]
        .iter()
        .position(|c| ends_path(*c))
        .map_or(line.len(), |i| at + i);
    while start < end && "([{,;=".contains(line[start]) {
        start += 1;
    }
    let open = |end: usize| line[start..end].iter().filter(|c| **c == '(').count();
    let close = |end: usize| line[start..end].iter().filter(|c| **c == ')').count();
    while end > start {
        let c = line[end - 1];
        if ".,;:]}".contains(c) || (c == ')' && close(end) > open(end)) {
            end -= 1;
        } else {
            break;
        }
    }
    if start < end {
        add(start, end, 0);
        // `key=path`, `path:text` as grep prints it, and the sides of a diff.
        let word = &line[start..end];
        if let Some(i) = word.iter().position(|c| *c == '=') {
            add(start + i + 1, end, 0);
        }
        let colons = word
            .iter()
            .enumerate()
            .filter(|(i, c)| **c == ':' && *i > 1);
        for (i, _) in colons.take(3).collect::<Vec<_>>() {
            add(start, start + i, 0);
        }
        if word.len() > 2 && matches!(word[0], 'a' | 'b') && word[1] == '/' {
            add(start + 2, end, 0);
        }
    }
    out
}

/// The file a path means, seen from `folder`.
pub fn find(path: &str, folder: &Path) -> Option<PathBuf> {
    let path = match path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        // A path from the root would take the place of the home folder.
        Some(rest) if Path::new(rest).has_root() => return None,
        Some(rest) => home()?.join(rest),
        None => PathBuf::from(drive(path)),
    };
    if path.has_root() || path.is_absolute() {
        if is_remote(&path.to_string_lossy()) {
            return None;
        }
        return path.is_file().then_some(path);
    }
    if is_remote(&folder.to_string_lossy()) {
        return None;
    }
    folder
        .ancestors()
        .take(ABOVE + 1)
        .map(|f| f.join(&path))
        .find(|p| p.is_file())
        .map(|p| clean(&p))
}

pub fn home() -> Option<PathBuf> {
    ["USERPROFILE", "HOME"]
        .iter()
        .find_map(std::env::var_os)
        .map(PathBuf::from)
}

/// `/c/Users` as Git Bash writes it, as `C:/Users`.
fn drive(path: &str) -> String {
    let b = path.as_bytes();
    if cfg!(windows) && b.len() > 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/' {
        return format!("{}:{}", b[1].to_ascii_uppercase() as char, &path[2..]);
    }
    path.to_string()
}

/// Without `.` and `..`, and with one kind of slash. The disk isn't asked.
pub fn clean(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// `path` as it can be typed at the prompt of `shell`, seen from `folder`. `None` when no quoting
/// would make it safe.
pub fn typed(path: &Path, folder: &Path, shell: &str) -> Option<String> {
    let short = path
        .strip_prefix(folder)
        .ok()
        .filter(|p| !p.as_os_str().is_empty());
    let mut text = short.unwrap_or(path).to_str()?.to_string();
    if text.chars().any(char::is_control) {
        return None;
    }
    let shell = shell.to_ascii_lowercase();
    let (cmd, power) = (shell == "cmd", shell == "pwsh" || shell == "powershell");
    if cfg!(windows) && !cmd && !power {
        text = text.replace('\\', "/");
    }
    let simple = |c: char| c.is_alphanumeric() || "_./\\:-+".contains(c);
    if text.chars().all(simple) && !text.starts_with('-') {
        return Some(text);
    }
    if text.starts_with('-') {
        text = format!("./{text}");
    }
    Some(match (cmd, power) {
        // cmd expands `%NAME%` between quotes too.
        (true, _) if text.contains(['"', '%', '!']) => return None,
        (true, _) => format!("\"{text}\""),
        // PowerShell takes curly quotes for straight ones.
        (_, true) if text.contains(['‘', '’', '‚', '‛']) => return None,
        (_, true) => format!("'{}'", text.replace('\'', "''")),
        _ => format!("'{}'", text.replace('\'', "'\\''")),
    })
}

#[cfg(test)]
mod tests {
    use super::super::project::tests::Sample;
    use super::*;

    fn first(line: &str, word: &str) -> Option<(String, usize)> {
        let at = line[..line.find(word).unwrap()].chars().count();
        let chars: Vec<char> = line.chars().collect();
        guesses(&chars, at)
            .into_iter()
            .next()
            .map(|g| (g.path, g.line))
    }

    #[test]
    fn paths_and_lines_are_read_from_what_tools_print() {
        let is = |line: &str, word: &str, path: &str, n: usize| {
            assert_eq!(first(line, word), Some((path.to_string(), n)), "{line}");
        };
        is("  --> src/app.rs:120:5", "app", "src/app.rs", 120);
        is("  --> src/app.rs:120:5", "20:5", "src/app.rs", 120);
        is("src/main.ts(12,5): error TS2322", "main", "src/main.ts", 12);
        is("Program.cs(7): warning", "Program", "Program.cs", 7);
        is(
            "  File \"my app/x.py\", line 31, in <module>",
            "x.py",
            "my app/x.py",
            31,
        );
        is("at run (C:\\work\\a.js:9:1)", "a.js", "C:\\work\\a.js", 9);
        is("see (README.md).", "README", "README.md", 0);
        is("modified:   docs/a b.md", "docs", "docs/a", 0);
        is(
            "thread 'main' panicked at src/lib.rs:4:9:",
            "lib",
            "src/lib.rs",
            4,
        );
        is("Makefile", "Make", "Makefile", 0);
    }

    #[test]
    fn grep_lines_and_diffs_are_also_guessed() {
        let all = |line: &str, at: usize| -> Vec<(String, usize)> {
            let chars: Vec<char> = line.chars().collect();
            guesses(&chars, at)
                .into_iter()
                .map(|g| (g.path, g.line))
                .collect()
        };
        assert!(all("src/a.rs:12:let x", 3).contains(&("src/a.rs".into(), 12)));
        assert!(all("+++ b/src/a.rs", 8).contains(&("src/a.rs".into(), 0)));
        assert!(all("--config=conf/a.toml", 14).contains(&("conf/a.toml".into(), 0)));
    }

    #[test]
    fn links_are_read_before_they_are_followed() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_dir as symlink;
        let p = Sample::new("links");
        let at = |name: &str| p.0.join(name);
        if symlink("//host.invalid/x", at("away")).is_err() {
            println!("links can't be made here");
            return;
        }
        symlink(at("away"), at("second")).unwrap();
        symlink("../second/deep", at("src/third")).unwrap();
        symlink("src", at("near")).unwrap();
        symlink("round", at("round")).unwrap();
        for name in ["away", "second", "src/third", "round"] {
            assert!(leads_away(&at(name)) && is_away(&at(name)), "{name}");
            assert!(!super::super::project::links_to_folder(&at(name)), "{name}");
            // The last part is a plain name, and what is in front of it isn't.
            let inside = at(name).join("a.txt");
            assert!(is_away(&inside), "{name}");
        }
        assert!(!is_away(&at("src/lib.rs")) && !leads_away(&at("src/lib.rs")));
        assert!(!is_away(&at("near/lib.rs")) && !leads_away(&at("near")));
        assert!(!is_away(&at("nothing/here")));
    }

    #[test]
    fn prose_addresses_and_network_paths_are_left_alone() {
        for line in [
            "hello",
            "https://a.b/c.rs",
            r"\\host\share\x.txt",
            "//host/x.txt",
            r"/\host/x",
            "12:30",
        ] {
            let chars: Vec<char> = line.chars().collect();
            assert_eq!(guesses(&chars, 1), [], "{line}");
        }
    }

    #[test]
    fn no_way_to_another_computer_is_taken() {
        for path in [
            r"\\h\s\a",
            "//h/s/a",
            r"/\h\a",
            r"\/h/a",
            r"\??\UNC\h\s\a",
            r"\\?\UNC\h\a",
        ] {
            assert!(is_remote(path), "{path}");
        }
        for path in ["", "/", "/tmp/a", r"C:\a", r"\a", "a//b"] {
            assert!(!is_remote(path), "{path}");
        }
        let here = std::env::temp_dir();
        for path in [r"~/\\h\s\a", "~//h/s/a", "~/C:/a"] {
            assert_eq!(find(path, &here), None, "{path}");
        }
    }

    #[test]
    fn a_path_is_found_from_a_folder_further_down() {
        let root = std::env::temp_dir().join(format!("halo-paths-{}", std::process::id()));
        let deep = root.join("src/deep");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(root.join("src/a.rs"), "").unwrap();
        let want = Some(clean(&root.join("src/a.rs")));
        assert_eq!(find("src/a.rs", &deep), want);
        assert_eq!(find("../a.rs", &deep), want);
        assert_eq!(find("src", &root), None, "a folder isn't a file");
        assert_eq!(find("nope.rs", &deep), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn typed_paths_are_quoted_for_the_shell() {
        let t = |path: &str, shell: &str| typed(Path::new(path), Path::new("work"), shell);
        assert_eq!(t("work/a.rs", "pwsh").as_deref(), Some("a.rs"));
        assert_eq!(t("work/a b.rs", "pwsh").as_deref(), Some("'a b.rs'"));
        assert_eq!(t("work/$(x)'.rs", "pwsh").as_deref(), Some("'$(x)''.rs'"));
        assert_eq!(
            t("work/$(x)'.rs", "bash").as_deref(),
            Some("'$(x)'\\''.rs'")
        );
        assert_eq!(t("work/a b.rs", "cmd").as_deref(), Some("\"a b.rs\""));
        assert_eq!(t("work/%PATH%.rs", "cmd"), None);
        assert_eq!(t("work/a\nb", "bash"), None);
        assert_eq!(t("work/-rf", "bash").as_deref(), Some("'./-rf'"));
    }
}
