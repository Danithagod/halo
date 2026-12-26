//! Reading the output of commands: a table or a tree out of the text a command printed.
//!
//! A lens is a function from text to rows. It never sees a terminal, and when anything in the
//! text isn't as it expects, it declines: no table is better than a wrong one.

use rune_json::Value;

use super::paths::take_line;
use super::{Paint, Span, Tone, span};

/// Longer output isn't read.
pub const MAX: usize = 2 * 1024 * 1024;
/// Rows a table has at most.
const ROWS: usize = 100_000;
/// Most columns of one.
const COLUMNS: usize = 64;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    /// Rows that follow and are deeper belong to this one.
    pub depth: usize,
    pub cells: Vec<Span>,
    /// The cells follow each other, instead of standing in the table's columns.
    pub wide: bool,
    /// The file it is about, and the line, or 0.
    pub place: Option<(String, usize)>,
    /// What belongs to it is hidden.
    pub folded: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub summary: String,
    /// The names of the columns, if they need any.
    pub head: Vec<String>,
    pub rows: Vec<Row>,
}

/// The table for what `command` printed, if there is one.
pub fn read(command: &str, text: &str) -> Option<Report> {
    if text.len() > MAX {
        return None;
    }
    // JSON can't be taken for anything else, so it may come from anywhere.
    if text.trim_start().starts_with(['{', '[']) {
        return json(text);
    }
    // Some shells print spaces up to the edge.
    let text: String = text.lines().flat_map(|l| [l.trim_end(), "\n"]).collect();
    let text = text.as_str();
    let words = words(command)?;
    let (program, args) = words.split_first()?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut report = match program.as_str() {
        "git" => git(&args, text),
        "cargo" => cargo(text),
        "ls" | "ll" | "dir" | "gci" | "get-childitem" => listing(&args, text),
        "docker" | "podman" | "kubectl" => columns(text),
        "tsc" | "eslint" | "npm" | "npx" | "pnpm" | "pnpx" | "yarn" | "bun" | "bunx" | "vite"
        | "gcc" | "g++" | "clang" | "clang++" | "make" | "ninja" | "cmake" => problems(text),
        _ => None,
    }?;
    report.rows.truncate(ROWS);
    Some(report)
}

/// The words of a command line, from the program's name on. `None` when it is more than one
/// command, or its output goes elsewhere.
pub fn words(command: &str) -> Option<Vec<String>> {
    let mut words: Vec<String> = Vec::new();
    let (mut word, mut any, mut quote) = (String::new(), false, None);
    for c in command.trim().chars() {
        match (quote, c) {
            (_, '`') => return None,
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.push(c),
            (None, '"' | '\'') => (quote, any) = (Some(c), true),
            (None, '|' | ';' | '&' | '<' | '>' | '(' | ')' | '\n' | '\r') => return None,
            (None, c) if c.is_whitespace() => {
                if any || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                any = false;
            }
            (None, c) => word.push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    if any || !word.is_empty() {
        words.push(word);
    }
    let variable = |w: &str| {
        w.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    };
    let mut from = 0;
    loop {
        let word = words.get(from)?;
        let name = word
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let name = ["exe", "cmd"]
            .iter()
            .find_map(|e| name.strip_suffix(e)?.strip_suffix('.'))
            .unwrap_or(&name);
        if variable(word) {
            from += 1;
        } else if matches!(
            name,
            "sudo" | "doas" | "time" | "env" | "command" | "winpty" | "nohup"
        ) {
            from += 1;
            // An option could take the next word.
            if words.get(from)?.starts_with('-') {
                return None;
            }
        } else {
            let name = name.to_string();
            words.drain(..from);
            words[0] = name;
            return Some(words);
        }
    }
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn at(path: &str, line: usize) -> String {
    if line == 0 {
        path.into()
    } else {
        format!("{path}:{line}")
    }
}

// ── git ─────────────────────────────────────────────────────────────────────

fn git(args: &[&str], text: &str) -> Option<Report> {
    let mut args = args.iter();
    let mut folder = None;
    let what = loop {
        match *args.next()? {
            "-C" if folder.is_none() => folder = Some(args.next()?),
            "-c" => drop(args.next()?),
            option if option.starts_with('-') => {}
            what => break what,
        }
    };
    let mut report = match what {
        "status" => status(text).or_else(|| short_status(text)),
        "log" => log(text).or_else(|| short_log(text)),
        "diff" | "show" => diff(text, what == "show"),
        _ => None,
    }?;
    if let Some(folder) = folder {
        for (path, _) in report.rows.iter_mut().filter_map(|r| r.place.as_mut()) {
            *path = format!("{folder}/{path}");
        }
    }
    Some(report)
}

fn status(text: &str) -> Option<Report> {
    let mut lines = text.lines();
    let first = lines.next()?;
    let on = [
        "On branch ",
        "HEAD detached ",
        "Not currently on any branch",
        "No commits yet",
    ];
    if !on.iter().any(|s| first.starts_with(s)) {
        return None;
    }
    let mut rows = Vec::new();
    let mut part = None;
    for line in lines {
        let name = line.trim();
        if !line.starts_with([' ', '\t']) {
            part = match name {
                "Changes to be committed:" => Some(("staged", Tone::Green)),
                "Changes not staged for commit:" => Some(("changed", Tone::Yellow)),
                "Unmerged paths:" => Some(("conflict", Tone::Red)),
                "Untracked files:" => Some(("untracked", Tone::Faint)),
                // A blank line stands after the hints of a part, and before the next one.
                "" => part,
                _ => None,
            };
        } else if let Some((part, tone)) = part
            && !name.starts_with('(')
        {
            let (kind, path) = match name.split_once(':') {
                Some((kind, path)) if path.starts_with("  ") => (kind, path.trim()),
                _ => ("new", name),
            };
            rows.push(changed(part, tone, kind, path));
        }
    }
    let changes = if rows.is_empty() {
        "Nothing changed".into()
    } else {
        count(rows.len(), "change")
    };
    let branch = first.strip_prefix("On branch ").unwrap_or(first);
    Some(Report {
        summary: format!("{branch} · {changes}"),
        head: Vec::new(),
        rows,
    })
}

fn changed(part: &str, tone: Tone, kind: &str, path: &str) -> Row {
    let now = path.rsplit(" -> ").next().unwrap_or(path).trim_matches('"');
    Row {
        cells: vec![
            span(part, tone),
            span(kind, Tone::Muted),
            span(path, Tone::Text),
        ],
        // A folder of new files ends with a slash.
        place: (kind != "deleted" && !now.ends_with('/')).then(|| (now.into(), 0)),
        ..Row::default()
    }
}

fn short_status(text: &str) -> Option<Report> {
    let mut branch = String::new();
    let mut rows = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        if let Some(name) = line.strip_prefix("## ") {
            branch = format!("{name}   ");
            continue;
        }
        let b = line.as_bytes();
        let known = |c: u8| b" MADRCUT?!".contains(&c);
        if b.len() < 4 || !known(b[0]) || !known(b[1]) || b[2] != b' ' || &b[..2] == b"  " {
            return None;
        }
        let path = line[3..].trim();
        let kind = |c| match c {
            b'M' => "modified",
            b'A' => "new file",
            b'D' => "deleted",
            b'R' => "renamed",
            b'C' => "copied",
            b'T' => "typechange",
            _ => "new",
        };
        match (b[0], b[1]) {
            (b'?', _) => rows.push(changed("untracked", Tone::Faint, "new", path)),
            (b'!', _) => rows.push(changed("ignored", Tone::Faint, "new", path)),
            (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => {
                rows.push(changed("conflict", Tone::Red, "both changed", path));
            }
            (x, y) => {
                if x != b' ' {
                    rows.push(changed("staged", Tone::Green, kind(x), path));
                }
                if y != b' ' {
                    rows.push(changed("changed", Tone::Yellow, kind(y), path));
                }
            }
        }
    }
    if rows.is_empty() && branch.is_empty() {
        return None;
    }
    Some(Report {
        summary: branch + &count(rows.len(), "change"),
        head: Vec::new(),
        rows,
    })
}

fn is_hash(word: &str) -> bool {
    (7..=64).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_hexdigit())
}

fn commits(rows: Vec<Row>) -> Option<Report> {
    let n = rows.iter().filter(|r| r.depth == 0).count();
    (n > 0).then(|| Report {
        summary: count(n, "commit"),
        head: Vec::new(),
        rows,
    })
}

fn log(text: &str) -> Option<Report> {
    let mut rows: Vec<Row> = Vec::new();
    let mut last = 0;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        if let Some(rest) = line.strip_prefix("commit ") {
            let hash = rest.split(' ').next().filter(|h| is_hash(h))?;
            last = rows.len();
            rows.push(Row {
                cells: [
                    (&hash[..7], Tone::Yellow),
                    ("", Tone::Text),
                    ("", Tone::Muted),
                    ("", Tone::Faint),
                ]
                .map(|(text, tone)| span(text, tone))
                .to_vec(),
                folded: true,
                ..Row::default()
            });
            continue;
        }
        let cells = &mut rows.get_mut(last)?.cells;
        if let Some(text) = line.strip_prefix("    ") {
            if cells[1].text.is_empty() {
                cells[1].text = text.trim().into();
            } else {
                rows.push(under(1, span(text, Tone::Muted)));
            }
        } else if let Some(author) = line.strip_prefix("Author:") {
            cells[2].text = author.split('<').next().unwrap_or_default().trim().into();
        } else if let Some(date) = line.strip_prefix("Date:") {
            // `Tue Dec 22 10:11:12 2026 +0100`: the time zone says little.
            let date = date.trim();
            cells[3].text = date
                .rsplit_once(" +")
                .or(date.rsplit_once(" -"))
                .map_or(date, |d| d.0)
                .into();
        } else if !line.starts_with("Merge:") {
            return None;
        }
    }
    commits(rows)
}

/// `git log --oneline`.
fn short_log(text: &str) -> Option<Report> {
    let row = |line: &str| {
        let (hash, subject) = line.split_once(' ')?;
        is_hash(hash).then(|| Row {
            cells: vec![span(hash, Tone::Yellow), span(subject, Tone::Text)],
            ..Row::default()
        })
    };
    commits(
        text.lines()
            .filter(|l| !l.trim().is_empty())
            .map(row)
            .collect::<Option<_>>()?,
    )
}

fn under(depth: usize, text: Span) -> Row {
    Row {
        depth,
        cells: vec![text],
        wide: true,
        ..Row::default()
    }
}

/// `12,5` in `@@ -12,5 +14,6 @@`: the first line, and how many.
fn hunk_side(text: &str) -> Option<(usize, usize)> {
    match text.split_once(',') {
        Some((line, n)) => Some((line.parse().ok()?, n.parse().ok()?)),
        None => Some((text.parse().ok()?, 1)),
    }
}

fn diff(text: &str, commit: bool) -> Option<Report> {
    const KNOWN: [&str; 12] = [
        "index ",
        "new file ",
        "deleted file ",
        "old mode ",
        "new mode ",
        "similarity ",
        "dissimilarity ",
        "rename ",
        "copy ",
        "--- ",
        "+++ ",
        "\\ No newline",
    ];
    let mut rows: Vec<Row> = Vec::new();
    let mut file = None;
    let (mut old, mut new, mut line_no) = (0, 0, 0);
    let (mut added, mut removed) = (Vec::new(), Vec::new());
    for line in text.lines() {
        if old + new > 0 {
            let (tone, a, b) = match line.as_bytes().first() {
                Some(b'+') => (Tone::Green, 0, 1),
                Some(b'-') => (Tone::Red, 1, 0),
                Some(b' ') | None => (Tone::Muted, 1, 1),
                Some(b'\\') => continue,
                _ => return None,
            };
            (old, new) = (usize::checked_sub(old, a)?, usize::checked_sub(new, b)?);
            *added.last_mut()? += usize::from(tone == Tone::Green);
            *removed.last_mut()? += usize::from(tone == Tone::Red);
            let path = file.and_then(|f: usize| rows[f].place.clone());
            rows.push(Row {
                place: path.map(|p| (p.0, line_no)),
                ..under(2, span(line, tone))
            });
            line_no += b;
        } else if let Some(names) = line.strip_prefix("diff --git ") {
            // The name after `b/`, if no line below tells it better.
            let name = names
                .rsplit_once(" b/")
                .map_or(names, |n| n.1)
                .trim_matches('"');
            file = Some(rows.len());
            added.push(0);
            removed.push(0);
            rows.push(Row {
                cells: vec![span(name, Tone::Strong)],
                place: Some((name.into(), 0)),
                folded: true,
                ..Row::default()
            });
        } else if file.is_none() {
            if !commit && !line.trim().is_empty() {
                return None;
            }
        } else if let Some(rest) = line.strip_prefix("@@ -") {
            let (sides, _) = rest.split_once(" @@")?;
            let (a, b) = sides.split_once(" +")?;
            let first = hunk_side(b)?;
            (old, new, line_no) = (hunk_side(a)?.1, first.1, first.0);
            let path = rows[file?].place.clone();
            rows.push(Row {
                place: path.map(|p| (p.0, line_no)),
                ..under(1, span(line, Tone::Cyan))
            });
        } else if line.starts_with("deleted file ") {
            rows[file?].place = None;
        } else if line.starts_with("Binary files ") {
            rows.push(under(1, span("binary", Tone::Faint)));
        } else if !line.trim().is_empty() && !KNOWN.iter().any(|k| line.starts_with(k)) {
            return None;
        }
    }
    // Cut short, by a pager for one.
    if old + new > 0 || file.is_none() {
        return None;
    }
    let files = added.len();
    for (n, row) in rows.iter_mut().filter(|r| r.depth == 0).enumerate() {
        row.cells.push(span(format!("+{}", added[n]), Tone::Green));
        row.cells.push(span(format!("-{}", removed[n]), Tone::Red));
    }
    let (added, removed) = (added.iter().sum::<usize>(), removed.iter().sum::<usize>());
    Some(Report {
        summary: format!("{} · +{added} -{removed}", count(files, "file")),
        head: Vec::new(),
        rows,
    })
}

// ── Compilers and tests ─────────────────────────────────────────────────────

/// Something wrong, and the lines that tell more.
struct Problem {
    /// 0 failed tests, 1 errors, 2 warnings: the order they are listed in.
    rank: usize,
    text: String,
    place: Option<(String, usize)>,
    more: Vec<String>,
}

fn problem_rows(mut problems: Vec<Problem>) -> Vec<Row> {
    problems.sort_by_key(|p| p.rank);
    let mut rows = Vec::new();
    for p in problems {
        let (kind, tone) = [
            ("failed", Tone::Red),
            ("error", Tone::Red),
            ("warning", Tone::Yellow),
        ][p.rank];
        let place = p
            .place
            .as_ref()
            .map(|(path, line)| at(path, *line))
            .unwrap_or_default();
        rows.push(Row {
            cells: vec![
                span(kind, tone),
                span(place, Tone::Muted),
                span(p.text, Tone::Text),
            ],
            place: p.place.clone(),
            folded: true,
            ..Row::default()
        });
        rows.extend(p.more.into_iter().map(|line| Row {
            place: p.place.clone(),
            ..under(1, span(line, Tone::Muted))
        }));
    }
    rows
}

fn tally(problems: &[Problem], passed: Option<usize>) -> String {
    let n = |rank| problems.iter().filter(|p| p.rank == rank).count();
    let mut parts = Vec::new();
    if n(0) > 0 {
        parts.push(format!("{} failed", n(0)));
    }
    parts.extend(passed.map(|n| format!("{n} passed")));
    parts.extend(
        [(1, "error"), (2, "warning")]
            .iter()
            .filter(|(r, _)| n(*r) > 0)
            .map(|(r, w)| count(n(*r), w)),
    );
    if parts.is_empty() {
        "No problems".into()
    } else {
        parts.join(" · ")
    }
}

fn place_of(text: &str) -> Option<(String, usize)> {
    let chars: Vec<char> = text.trim().trim_end_matches(':').chars().collect();
    let (len, line) = take_line(&chars);
    (line > 0).then(|| (chars[..len].iter().collect(), line))
}

fn cargo(text: &str) -> Option<Report> {
    // Said about the problems above them, or by cargo about the whole.
    let about = |m: &str| {
        m.starts_with("could not compile")
            || m.starts_with("aborting due to")
            || m.starts_with("test failed, to rerun")
            || m.starts_with("build failed")
            || m.ends_with(" emitted")
            || (m.starts_with('`') && m.contains(" generated "))
    };
    let mut problems: Vec<Problem> = Vec::new();
    let mut failed: Vec<&str> = Vec::new();
    let mut passed = None;
    let mut finished = false;
    // Whether the lines belong to the last problem, and to a test's own output.
    let (mut inside, mut test, mut message) = (false, false, false);
    for line in text.lines() {
        if let Some(name) = line
            .strip_prefix("---- ")
            .and_then(|l| l.split(" stdout ----").next())
            && line.ends_with(" stdout ----")
        {
            problems.push(Problem {
                rank: 0,
                text: name.into(),
                place: None,
                more: Vec::new(),
            });
            (inside, test, message) = (true, true, false);
            continue;
        }
        if let Some(rest) = line.strip_prefix("test result: ") {
            let n = rest
                .split_once(" passed")
                .and_then(|(n, _)| n.rsplit(' ').next()?.parse::<usize>().ok())?;
            passed = Some(passed.unwrap_or(0) + n);
            (inside, test) = (false, false);
            continue;
        }
        if test {
            let last = problems.last_mut()?;
            if line == "failures:" {
                (inside, test) = (false, false);
                continue;
            }
            if message {
                last.text = format!("{}: {}", last.text, line.trim());
                message = false;
            }
            if let Some((_, place)) = line.split_once("panicked at ")
                && last.place.is_none()
            {
                last.place = place_of(place);
                message = last.place.is_some();
            }
            if !line.trim().is_empty() {
                last.more.push(line.into());
            }
            continue;
        }
        let kind = ["error", "warning"]
            .iter()
            .position(|k| line.starts_with(k));
        if let Some(kind) = kind
            && let Some((code, text)) = line.split_once(": ")
            && (!code.contains(' ') || code.ends_with(']'))
        {
            inside = !about(text);
            if inside {
                let code = code.split_once('[').map_or(String::new(), |c| {
                    format!("  {}", c.1.trim_end_matches(']'))
                });
                let text = format!("{text}{code}");
                problems.push(Problem {
                    rank: kind + 1,
                    text,
                    place: None,
                    more: vec![line.into()],
                });
            }
        } else if line.trim().is_empty() {
            inside = false;
        } else if inside {
            let last = problems.last_mut()?;
            if let Some(place) = line.trim_start().strip_prefix("--> ")
                && last.place.is_none()
            {
                last.place = place_of(place);
            }
            last.more.push(line.into());
        } else if let Some(name) = line
            .strip_prefix("test ")
            .and_then(|l| l.strip_suffix(" ... FAILED"))
        {
            failed.push(name);
        } else {
            finished |= line.trim_start().starts_with("Finished ");
        }
    }
    // One that printed nothing, or not in the usual way.
    for name in failed {
        let told = |p: &Problem| {
            p.rank == 0
                && p.text
                    .strip_prefix(name)
                    .is_some_and(|r| r.is_empty() || r.starts_with(": "))
        };
        if !problems.iter().any(told) {
            problems.push(Problem {
                rank: 0,
                text: name.into(),
                place: None,
                more: Vec::new(),
            });
        }
    }
    if problems.is_empty() && passed.is_none() && !finished {
        return None;
    }
    let summary = tally(&problems, passed);
    Some(Report {
        summary,
        head: Vec::new(),
        rows: problem_rows(problems),
    })
}

/// `src/a.ts(12,5): error TS2322: …`, `src/a.ts:12:5 - error …`, `a.c:12:5: warning: …`.
fn problem(line: &str) -> Option<Problem> {
    [": ", " - "].iter().find_map(|sep| {
        line.match_indices(sep).take(4).find_map(|(i, _)| {
            let rest = &line[i + sep.len()..];
            let rank = if rest.starts_with("error") || rest.starts_with("fatal error") {
                1
            } else if rest.starts_with("warning") {
                2
            } else {
                return None;
            };
            let place = place_of(&line[..i]).filter(|_| !line.starts_with(char::is_whitespace))?;
            let word = ["fatal error", "error", "warning"]
                .iter()
                .find_map(|w| rest.strip_prefix(w))?;
            let text = word.trim_start_matches([':', ' ']).to_string();
            Some(Problem {
                rank,
                text,
                place: Some(place),
                more: Vec::new(),
            })
        })
    })
}

fn problems(text: &str) -> Option<Report> {
    let mut found: Vec<Problem> = Vec::new();
    // ESLint names a file once, above its lines.
    let mut file = "";
    for line in text.lines() {
        if let Some(p) = problem(line) {
            found.push(p);
        } else if !line.starts_with(' ') {
            file = if line.contains(['/', '\\', '.']) {
                line.trim()
            } else {
                ""
            };
        } else if !file.is_empty() {
            let mut parts = line.trim().splitn(2, char::is_whitespace);
            let on = parts.next().and_then(|p| p.split_once(':'));
            let on = on
                .filter(|(_, col)| col.parse::<usize>().is_ok())
                .and_then(|(l, _)| l.parse().ok());
            let rest = parts.next().unwrap_or_default().trim();
            let rank = ["error ", "warning "]
                .iter()
                .position(|w| rest.starts_with(w));
            if let (Some(on), Some(rank)) = (on, rank) {
                let text = rest.split_once(' ').map_or("", |r| r.1).trim().to_string();
                found.push(Problem {
                    rank: rank + 1,
                    text,
                    place: Some((file.into(), on)),
                    more: Vec::new(),
                });
            }
        }
    }
    if found.is_empty() {
        return None;
    }
    let summary = tally(&found, None);
    Some(Report {
        summary,
        head: Vec::new(),
        rows: problem_rows(found),
    })
}

// ── Lists ───────────────────────────────────────────────────────────────────

fn size(n: u64) -> String {
    let mut n = n as f64;
    for unit in ["B", "KB", "MB"] {
        if n < 1024.0 {
            return if unit == "B" {
                format!("{n} B")
            } else {
                format!("{n:.1} {unit}")
            };
        }
        n /= 1024.0;
    }
    format!("{n:.1} GB")
}

fn listing(args: &[&str], text: &str) -> Option<Report> {
    let rows = powershell_list(text).or_else(|| unix_list(args, text))?;
    let folders = rows.iter().filter(|r| r.place.is_none()).count();
    let summary = format!(
        "{} · {}",
        count(folders, "folder"),
        count(rows.len() - folders, "file")
    );
    Some(Report {
        summary,
        head: ["name", "size", "changed"].map(String::from).to_vec(),
        rows,
    })
}

fn list_row(folder: &str, name: &str, is_folder: bool, size: String, when: String) -> Row {
    let paint: Paint = if is_folder {
        Tone::Blue.into()
    } else {
        Tone::Text.into()
    };
    let path = if folder.is_empty() {
        name.into()
    } else {
        format!("{folder}/{name}")
    };
    Row {
        cells: vec![
            span(name, paint),
            span(size, Tone::Muted),
            span(when, Tone::Faint),
        ],
        place: (!is_folder).then_some((path, 0)),
        ..Row::default()
    }
}

/// Where the names start, given PowerShell's line of column names.
fn names_at(line: &str) -> Option<usize> {
    let words: Vec<&str> = line.split_whitespace().collect();
    (words == ["Mode", "LastWriteTime", "Length", "Name"]).then(|| line.find("Name"))?
}

fn powershell_list(text: &str) -> Option<Vec<Row>> {
    let (mut folder, mut from) = (String::new(), None);
    let mut rows = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        if let Some(at) = names_at(line) {
            from = Some(at);
        } else if line.starts_with("    ")
            && let Some((_, path)) = line.split_once(": ")
        {
            (folder, from) = (path.trim().into(), None);
        } else if !line.starts_with("----") {
            let from = from?;
            let chars: Vec<char> = line.chars().collect();
            if chars.len() <= from || chars[from - 1] != ' ' {
                return None;
            }
            let name: String = chars[from..].iter().collect();
            let left: String = chars[..from].iter().collect();
            let mut words: Vec<&str> = left.split_whitespace().collect();
            let mode = (!words.is_empty())
                .then(|| words.remove(0))
                .filter(|m| m.len() >= 5)?;
            let is_folder = mode.starts_with('d') || mode.starts_with('l');
            // Folders have no size, so the last word is part of the time.
            let bytes = if is_folder {
                None
            } else {
                words.pop().and_then(|w| w.parse().ok())
            };
            if !is_folder && bytes.is_none() {
                return None;
            }
            rows.push(list_row(
                &folder,
                name.trim(),
                is_folder,
                bytes.map(size).unwrap_or_default(),
                words.join(" "),
            ));
        }
    }
    (!rows.is_empty()).then_some(rows)
}

fn unix_list(args: &[&str], text: &str) -> Option<Vec<Row>> {
    let mut named = args.iter().filter(|a| !a.starts_with('-'));
    let mut folder = match (named.next(), named.next()) {
        (Some(one), None) if !one.contains(['*', '?', '[']) => {
            one.trim_end_matches('/').to_string()
        }
        _ => String::new(),
    };
    let mut rows = Vec::new();
    for line in text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with("total "))
    {
        if let Some(name) = line
            .strip_suffix(':')
            .filter(|_| !line.starts_with(['-', 'd', 'l']) || !line.contains(' '))
        {
            folder = name.trim_end_matches('/').into();
            continue;
        }
        let mut rest = line;
        let mut words = Vec::new();
        for _ in 0..8 {
            let (word, after) = rest.trim_start().split_once(' ')?;
            words.push(word);
            rest = after;
        }
        let mode = words[0];
        if !(10..=11).contains(&mode.len())
            || !mode.is_ascii()
            || !"-dlbcps".contains(&mode[..1])
            || !mode[1..].contains(['r', '-'])
        {
            return None;
        }
        // It can be a long `ls` of one file.
        let folder = if folder == rest { "" } else { folder.as_str() };
        let name = if mode.starts_with('l') {
            rest.split(" -> ").next().unwrap_or(rest)
        } else {
            rest
        };
        let bytes = words[4].parse().map_or_else(|_| words[4].to_string(), size);
        let is_folder = mode.starts_with('d');
        let bytes = if is_folder { String::new() } else { bytes };
        rows.push(list_row(
            folder,
            name,
            is_folder,
            bytes,
            words[5..].join(" "),
        ));
    }
    (!rows.is_empty()).then_some(rows)
}

/// Columns under names in capitals, as `docker ps` and `kubectl get` print them.
fn columns(text: &str) -> Option<Report> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let head: Vec<char> = lines.next()?.chars().collect();
    if head.iter().any(|c| c.is_lowercase()) || head.first()?.is_whitespace() {
        return None;
    }
    let gap = |i: usize| i == 0 || (i > 1 && head[i - 1] == ' ' && head[i - 2] == ' ');
    let starts: Vec<usize> = (0..head.len())
        .filter(|i| head[*i] != ' ' && gap(*i))
        .collect();
    // Each line gets a cell for each of them, so a made-up line could take all memory.
    if !(2..=COLUMNS).contains(&starts.len()) {
        return None;
    }
    let cut = |line: &[char]| -> Option<Vec<String>> {
        let mut cells = Vec::new();
        for (n, from) in starts.iter().enumerate() {
            if *from > 0 && line.get(from - 1).is_some_and(|c| *c != ' ') {
                return None;
            }
            let to = starts
                .get(n + 1)
                .map_or(line.len(), |t| (*t).min(line.len()));
            let cell: String = line.get(*from..to).unwrap_or_default().iter().collect();
            cells.push(cell.trim().to_string());
        }
        Some(cells)
    };
    let mut rows = Vec::new();
    for line in lines {
        let cells = cut(&line.chars().collect::<Vec<_>>())?;
        let tone = |n| if n == 0 { Tone::Text } else { Tone::Muted };
        let cells = cells
            .into_iter()
            .enumerate()
            .map(|(n, c)| span(c, tone(n)))
            .collect();
        rows.push(Row {
            cells,
            ..Row::default()
        });
    }
    let head = cut(&head)?.iter().map(|h| h.to_lowercase()).collect();
    Some(Report {
        summary: count(rows.len(), "row"),
        head,
        rows,
    })
}

// ── JSON ────────────────────────────────────────────────────────────────────

fn json(text: &str) -> Option<Report> {
    let value = rune_json::parse_owned(text.trim()).ok()?;
    let mut rows = Vec::new();
    let mut stack = vec![(0, None, &value)];
    while let Some((depth, key, value)) = stack.pop() {
        if rows.len() == ROWS {
            return None;
        }
        let first = stack.len();
        if let Some(items) = value.as_array() {
            stack.extend(
                items
                    .iter()
                    .enumerate()
                    .map(|(i, v)| (depth + 1, Some(i.to_string()), v)),
            );
        } else if let Some(items) = value.as_object() {
            stack.extend(items.iter().map(|(k, v)| (depth + 1, Some(k.clone()), v)));
        }
        let n = stack.len() - first;
        stack[first..].reverse();
        let shown = match value {
            _ if value.as_array().is_some() => span(count(n, "item"), Tone::Faint),
            _ if value.as_object().is_some() => span(count(n, "field"), Tone::Faint),
            _ if value.as_str().is_some() => span(value.as_str().unwrap_or_default(), Tone::Green),
            Value::Null => span("null", Tone::Faint),
            _ => span(rune_json::to_string(value).ok()?, Tone::Yellow),
        };
        // The outermost pair of brackets isn't worth a row.
        if let Some(key) = key {
            let cells = vec![span(key, Tone::Accent), span("  ", Tone::Text), shown];
            rows.push(Row {
                depth: depth - 1,
                cells,
                wide: true,
                place: None,
                folded: depth > 1 && n > 0,
            });
        }
    }
    let n = rows.iter().filter(|r| r.depth == 0).count();
    let what = if value.as_array().is_some() {
        "item"
    } else {
        "field"
    };
    Some(Report {
        summary: format!("json · {}", count(n, what)),
        head: Vec::new(),
        rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cells by `|`, depth by dots, and the place.
    fn plain(r: &Report) -> Vec<String> {
        let row = |r: &Row| {
            let cells: Vec<&str> = r.cells.iter().map(|c| c.text.as_str()).collect();
            let place = r
                .place
                .as_ref()
                .map(|(p, l)| format!(" @{}", at(p, *l)))
                .unwrap_or_default();
            format!("{}{}{place}", ".".repeat(r.depth), cells.join("|"))
        };
        r.rows.iter().map(row).collect()
    }

    fn some(command: &str, text: &str) -> (String, Vec<String>) {
        let r = read(command, text).unwrap_or_else(|| panic!("declined: {command}"));
        (r.summary.clone(), plain(&r))
    }

    #[test]
    fn only_single_commands_are_matched() {
        let is = |c: &str| words(c).map(|w| w.join(" "));
        assert_eq!(
            is("RUST_LOG=x sudo /usr/bin/Git  status").as_deref(),
            Some("git status")
        );
        assert_eq!(
            is(r#"C:\x\cargo.exe test "a | b""#).as_deref(),
            Some("cargo test a | b")
        );
        assert_eq!(is("npx.cmd tsc").as_deref(), Some("npx tsc"));
        for no in [
            "git status | cat",
            "a; b",
            "a && b",
            "ls > x",
            "ls $(x)",
            "a `b`",
            "a 'b",
            "",
            "sudo -u x ls",
            "a\nb",
        ] {
            assert_eq!(is(no), None, "{no}");
        }
        assert!(read("git status | cat", "On branch main\n").is_none());
        assert!(read("vim", "anything").is_none());
    }

    #[test]
    fn git_status_long_and_short() {
        let long = "On branch main\nYour branch is up to date with 'origin/main'.\n\nChanges to be committed:\n  (use \"git restore --staged <file>...\" to unstage)\n        renamed:    a.rs -> b.rs\n\nChanges not staged for commit:\n  (use \"git add <file>...\" to update what will be committed)\n        modified:   src/x.rs\n        deleted:    old.rs\n\nUntracked files:\n  (use \"git add <file>...\" to include in what will be committed)\n        new dir/\n        n.txt\n\nno changes added to commit (use \"git add\")\n";
        let (summary, rows) = some("git -C sub status", long);
        assert_eq!(summary, "main · 5 changes");
        assert_eq!(
            rows,
            [
                "staged|renamed|a.rs -> b.rs @sub/b.rs",
                "changed|modified|src/x.rs @sub/src/x.rs",
                "changed|deleted|old.rs",
                "untracked|new|new dir/",
                "untracked|new|n.txt @sub/n.txt",
            ]
        );
        let (summary, _) = some(
            "git status",
            "On branch x\nnothing to commit, working tree clean\n",
        );
        assert_eq!(summary, "x · Nothing changed");
        let (_, rows) = some(
            "git status -sb",
            "## main...origin/main\nMM a.rs\n?? n.txt\nUU c.rs\n",
        );
        assert_eq!(
            rows,
            [
                "staged|modified|a.rs @a.rs",
                "changed|modified|a.rs @a.rs",
                "untracked|new|n.txt @n.txt",
                "conflict|both changed|c.rs @c.rs",
            ]
        );
        // Another language, or an error.
        assert!(read("git status", "Auf Branch main\n").is_none());
        assert!(read("git status", "fatal: not a git repository\n").is_none());
    }

    #[test]
    fn git_log_and_diff() {
        let log = "commit 0123456789abcdef0123456789abcdef01234567 (HEAD -> main)\nAuthor: Ada L <a@b>\nDate:   Tue Dec 22 10:11:12 2026 +0100\n\n    Say more\n\n    Because.\n\ncommit 1123456789abcdef0123456789abcdef01234567\nMerge: a b\nAuthor: Bo <b@b>\nDate:   Mon Dec 21 10:11:12 2026 +0100\n\n    First\n";
        let (summary, rows) = some("git log", log);
        assert_eq!(summary, "2 commits");
        assert_eq!(
            rows,
            [
                "0123456|Say more|Ada L|Tue Dec 22 10:11:12 2026",
                ".Because.",
                "1123456|First|Bo|Mon Dec 21 10:11:12 2026",
            ]
        );
        assert_eq!(
            some("git log --oneline", "0123456 One\n1123456 (tag: x) Two\n")
                .1
                .len(),
            2
        );
        // Left halfway through a pager.
        assert!(read("git log", &format!("{log}:\n")).is_none());

        let diff = "diff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -3,3 +3,3 @@ fn x()\n one\n--- old\n+new\n\ndiff --git a/i.png b/i.png\nindex 1..2\nBinary files a/i.png and b/i.png differ\n";
        let (summary, rows) = some("git diff", diff);
        assert_eq!(summary, "2 files · +1 -1");
        assert_eq!(
            rows,
            [
                "src/a.rs|+1|-1 @src/a.rs",
                ".@@ -3,3 +3,3 @@ fn x() @src/a.rs:3",
                "..one @src/a.rs:3".replace("..one", ".. one").as_str(),
                "..--- old @src/a.rs:4",
                "..+new @src/a.rs:4",
                ".. @src/a.rs:5",
                "i.png|+0|-0 @i.png",
                ".binary",
            ]
        );
        assert!(read("git diff", &diff[..diff.find("+new").unwrap()]).is_none());
        assert_eq!(
            some("git show", &format!("commit 0123456\n\n    x\n\n{diff}"))
                .1
                .len(),
            8
        );
    }

    #[test]
    fn cargo_problems_and_failed_tests() {
        let text = "   Compiling halo v0.1.0\nwarning: unused variable: `x`\n --> src\\a.rs:4:9\n  |\n4 |     let x = 1;\n  |         ^ help\n\nwarning: `halo` (bin \"halo\") generated 1 warning\nerror[E0425]: cannot find value `y`\n   --> src\\b.rs:12:5\n    |\n\nerror: could not compile `halo` (bin \"halo\") due to 1 previous error\n";
        let (summary, rows) = some("cargo build", text);
        assert_eq!(summary, "1 error · 1 warning");
        assert_eq!(
            rows[0],
            r"error|src\b.rs:12|cannot find value `y`  E0425 @src\b.rs:12"
        );
        assert_eq!(
            rows[4],
            r"warning|src\a.rs:4|unused variable: `x` @src\a.rs:4"
        );
        assert_eq!(rows.len(), 10);

        let text = "running 3 tests\ntest a::ok ... ok\ntest a::bad ... FAILED\ntest a::quiet ... FAILED\n\nfailures:\n\n---- a::bad stdout ----\n\nthread 'a::bad' (4) panicked at src\\a.rs:227:9:\nassertion `left == right` failed\n  left: 1\n right: 2\nnote: run with `RUST_BACKTRACE=1`\n\n\nfailures:\n    a::bad\n    a::quiet\n\ntest result: FAILED. 1 passed; 2 failed; 0 ignored\n\nerror: test failed, to rerun pass `--bin halo`\n";
        let (summary, rows) = some("cargo test", text);
        assert_eq!(summary, "2 failed · 1 passed");
        assert_eq!(
            rows[0],
            r"failed|src\a.rs:227|a::bad: assertion `left == right` failed @src\a.rs:227"
        );
        assert_eq!(rows.last().unwrap(), "failed||a::quiet");
        let wide = "error[E0308]: mismatched types      \n --> src/a.rs:1:2     \n        \n";
        assert_eq!(
            some("cargo check", wide).1[0],
            "error|src/a.rs:1|mismatched types  E0308 @src/a.rs:1"
        );
        assert_eq!(
            some("cargo check", "    Finished `dev` profile in 1s\n").0,
            "No problems"
        );
        assert!(read("cargo --version", "cargo 1.99.1\n").is_none());
    }

    #[test]
    fn other_compilers() {
        let text = "> app@1.0.0 build\n> tsc -b\n\nsrc/a.ts(12,5): error TS2322: Type 'x' is wrong.\nsrc/b.ts:3:1 - error TS1005: ';' expected.\nC:/x/a.c:7:2: warning: unused\n";
        let (summary, rows) = some("npm run build", text);
        assert_eq!(summary, "2 errors · 1 warning");
        assert_eq!(
            rows,
            [
                "error|src/a.ts:12|TS2322: Type 'x' is wrong. @src/a.ts:12",
                "error|src/b.ts:3|TS1005: ';' expected. @src/b.ts:3",
                "warning|C:/x/a.c:7|unused @C:/x/a.c:7",
            ]
        );
        let text = "\nC:\\app\\src\\App.tsx\n  12:5  error    'x' is never used  no-unused-vars\n   3:1  warning  Missing  semi\n\n2 problems (1 error, 1 warning)\n";
        let (_, rows) = some("npx eslint .", text);
        assert_eq!(
            rows[0],
            r"error|C:\app\src\App.tsx:12|'x' is never used  no-unused-vars @C:\app\src\App.tsx:12"
        );
        assert_eq!(rows.len(), 2);
        assert!(read("npm install", "added 3 packages in 2s\n").is_none());
    }

    #[test]
    fn lists_of_files_and_columns() {
        let text = "\n    Directory: C:\\app\n\nMode                 LastWriteTime         Length Name\n----                 -------------         ------ ----\nd----          22/12/2026    10:11                src\n-a---          22/12/2026    10:12           2048 read me.md\n\n";
        let (summary, rows) = some("ls", text);
        assert_eq!(summary, "1 folder · 1 file");
        assert_eq!(
            rows,
            [
                "src||22/12/2026 10:11",
                r"read me.md|2.0 KB|22/12/2026 10:12 @C:\app/read me.md"
            ]
        );
        let text = "total 8\ndrwxr-xr-x 1 me me    0 Dec 22 10:11 dir\n-rw-r--r-- 1 me me 1200 Dec 22 10:11 a b.txt\n";
        assert_eq!(
            some("ls -la src", text).1,
            [
                "dir||Dec 22 10:11",
                "a b.txt|1.2 KB|Dec 22 10:11 @src/a b.txt"
            ]
        );
        assert!(read("ls", "a.txt  b.txt\n").is_none());

        let text = "CONTAINER ID   IMAGE     STATUS         NAMES\n0123456789ab   redis:7   Up 2 minutes   cache\n1123456789ab   nginx     Up 3 hours\n";
        let r = read("docker ps", text).unwrap();
        assert_eq!(r.head, ["container id", "image", "status", "names"]);
        assert_eq!(
            plain(&r),
            [
                "0123456789ab|redis:7|Up 2 minutes|cache",
                "1123456789ab|nginx|Up 3 hours|"
            ]
        );
        assert!(read("docker ps", "Cannot connect to the Docker daemon\n").is_none());
    }

    #[test]
    fn json_from_any_command() {
        let (summary, rows) = some(
            "curl x | jq .",
            "{\"a\": [1, {\"b\": null}],\n \"c\": \"d\"}\n",
        );
        assert_eq!(summary, "json · 2 fields");
        assert_eq!(
            rows,
            [
                "a|  |2 items",
                ".0|  |1",
                ".1|  |1 field",
                "..b|  |null",
                "c|  |d"
            ]
        );
        assert!(read("x", "[warn] nothing\n").is_none());
    }

    #[test]
    fn cut_or_odd_output_never_panics() {
        let samples = [
            ("git status", "On branch é\nUntracked files:\n        ünï\n"),
            ("git diff", "diff --git a/é b/é\n@@ -1 +1 @@\n-é\n+ü\n"),
            ("git log", "commit 0123456789\nAuthor: é\nDate: \n    é\n"),
            (
                "cargo test",
                "error[E1]: é\n --> é:1:1\n---- é stdout ----\npanicked at é:1:1:\né\n",
            ),
            ("ls -l", "-rw-r--r-- 1 é é 1 é 2 3 é\n"),
            (
                "ls",
                "    é: x\nMode   LastWriteTime   Length Name\n-a---   é   1 é\n",
            ),
            ("docker ps", "ÉA   B\né    ü\n"),
            ("npm x", "é.ts(1,2): error é\né/x\n  1:2  error é\n"),
            ("x", "{\"é\": [1.5, \"ü\"]}"),
        ];
        for (command, text) in samples {
            for end in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
                for start in (0..end).filter(|i| text.is_char_boundary(*i)) {
                    read(command, &text[start..end]);
                }
            }
        }
    }

    /// Real output: `HALO_LENS_DIR` has files with the command on the first line.
    #[test]
    #[ignore = "reads saved output"]
    fn saved_output() {
        let Ok(dir) = std::env::var("HALO_LENS_DIR") else {
            return;
        };
        for file in std::fs::read_dir(dir).unwrap().flatten() {
            let all = std::fs::read_to_string(file.path()).unwrap();
            let (command, text) = all.trim_start_matches('\u{feff}').split_once('\n').unwrap();
            let time = std::time::Instant::now();
            let report = read(command, text);
            println!("== {command}   {} bytes, {:?}", text.len(), time.elapsed());
            match report {
                Some(r) => println!(
                    "{}\n{}",
                    r.summary,
                    plain(&r)
                        .iter()
                        .take(7)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
                None => println!("declined"),
            }
        }
    }

    #[test]
    fn a_listing_that_starts_with_other_letters_is_declined() {
        for first in ["éééééé", "日本語のファ", "-éééééé", "d日本語x"] {
            let line = format!("{first} 1 me me 12 Jan 1 10:00 a.txt");
            assert!(unix_list(&["ls", "-l"], &line).is_none(), "{first}");
        }
    }
}
