//! What git says about a repository, and the changes asked of it. Runs on [`super::Work`]'s
//! threads. The user's own `git` does the work, so hooks, signing and settings apply.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::project::git;
use super::trust;

/// How long reading may take before it is given up.
const READ_TIME: Duration = Duration::from_secs(20);
/// Commits listed.
const COMMITS: usize = 200;
/// Bytes of a diff that are read.
const DIFF_MAX: u64 = 4 * 1024 * 1024;
/// Bytes of a list that are read. One of a million files is shorter.
const LIST_MAX: u64 = 256 * 1024 * 1024;

/// The branch, for a pane's header.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Branch {
    /// Its name, or the start of the commit's when no branch is checked out.
    pub name: String,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub changed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Part {
    Conflicts,
    Untracked,
    Unstaged,
    Staged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub part: Part,
    /// `M`, `A`, `D`, `R` and so on, as git has it.
    pub kind: char,
    /// From the top of the repository, with `/`.
    pub path: String,
    /// Where it was before it was renamed.
    pub from: Option<String>,
}

/// A second folder of a repository with a branch of its own, made or still to be made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    /// The top of the repository it is made from.
    from: PathBuf,
    pub branch: String,
    pub place: PathBuf,
    /// The folder in it that matches `from`.
    pub start: PathBuf,
    /// The repository has programs that git runs when it writes the files.
    pub own_programs: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub branch: Branch,
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub when: String,
    pub who: String,
    pub title: String,
}

/// A file's diff in bytes, as parts of it are given back to git.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Diff {
    pub head: Vec<u8>,
    pub hunks: Vec<Vec<u8>>,
}

/// Something to do in the repository.
#[derive(Clone, Debug, PartialEq)]
pub enum Task {
    Stage(Vec<String>),
    Unstage(Vec<String>),
    /// Put a part of a diff into the index, or take it out if `reverse`.
    Apply {
        patch: Vec<u8>,
        reverse: bool,
    },
    Commit(String),
}

/// Run `command` for at most `time`. The bytes it printed, or what went wrong.
fn run(mut command: Command, time: Option<Duration>) -> Result<Vec<u8>, String> {
    command.stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("git can't be started: {e}"))?;
    let reader = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.by_ref().take(DIFF_MAX).read_to_end(&mut out);
                // Read the rest too, or git would wait for it.
                let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            }
            out
        })
    };
    let out = reader(child.stdout.take().map(|p| Box::new(p) as _));
    let err = reader(child.stderr.take().map(|p| Box::new(p) as _));
    let status = wait(&mut child, time);
    let (Some(status), Ok(out)) = (status, out.join()) else {
        return Err("git took too long".into());
    };
    let err = err.join().unwrap_or_default();
    // `git diff --no-index` ends with 1 when there is a difference.
    if status == 0 || (status == 1 && err.is_empty() && !out.is_empty()) {
        return Ok(out);
    }
    let text = [err, out].concat();
    Err(String::from_utf8_lossy(&text).trim().to_string())
}

/// Everything a program printed, if it ends well and in time.
pub(super) fn output(mut child: Child, time: Duration) -> Option<Vec<u8>> {
    let pipe = child.stdout.take()?;
    let read = std::thread::spawn(move || {
        let mut out = Vec::new();
        pipe.take(LIST_MAX + 1).read_to_end(&mut out).map(|_| out)
    });
    let ended = wait(&mut child, Some(time));
    let out = read.join().ok()?.ok()?;
    (ended == Some(0) && out.len() as u64 <= LIST_MAX).then_some(out)
}

/// The child's exit code. It is ended when its time is up.
fn wait(child: &mut Child, time: Option<Duration>) -> Option<i32> {
    let Some(time) = time else {
        return child.wait().ok().map(|s| s.code().unwrap_or(-1));
    };
    let end = Instant::now() + time;
    let mut pause = Duration::from_millis(1);
    loop {
        if let Some(status) = child.try_wait().ok()? {
            return Some(status.code().unwrap_or(-1));
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(20));
    }
}

fn text(out: &[u8]) -> String {
    String::from_utf8_lossy(out).into_owned()
}

/// A free branch and folder for a worktree of the repository `folder` is in. Changes nothing.
pub fn plan_worktree(folder: &Path, name: &str) -> Result<Worktree, String> {
    let top = trust::root(folder).ok_or("this folder is not in a git repository")?;
    let runs = trust::look(&top);
    let own = trust::own_folders(&top).unwrap_or_default();
    let shared = own.last().ok_or("git keeps this repository elsewhere")?;
    // The user hasn't agreed to anything yet. If that is needed, git tells them later what is
    // wrong.
    let branches = if runs.programs {
        names(&shared.join("refs/heads"))
    } else {
        let ask = |args: &[&str]| {
            let mut c = git(&top);
            c.args(args);
            run(c, Some(READ_TIME)).map(|out| text(&out))
        };
        ask(&["rev-parse", "--verify", "HEAD"]).map_err(|_| "the repository has no commit yet")?;
        ask(&["for-each-ref", "--format=%(refname:short)", "refs/heads"])?
    };
    // The repository's first folder, also when `folder` is in another worktree of it.
    let first = shared.parent().filter(|_| shared.ends_with(".git"));
    let first = first.unwrap_or(&top);
    let (Some(parent), Some(project)) = (first.parent(), first.file_name()) else {
        return Err("there is no folder to put a worktree in".into());
    };
    let name: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let name = match name.trim_matches('-').to_ascii_lowercase() {
        name if name.is_empty() => "agent".to_string(),
        name => name,
    };
    let free = (1..1000).find_map(|n| {
        let branch = format!("{name}-{n}");
        let place = parent.join(format!("{}-{branch}", project.to_string_lossy()));
        // Names differing only in case are one file to Windows and macOS.
        let taken = branches.lines().any(|b| b.eq_ignore_ascii_case(&branch));
        (!taken && !place.exists()).then_some((branch, place))
    });
    let (branch, place) = free.ok_or("there are too many worktrees already")?;
    let start = folder
        .strip_prefix(&top)
        .map_or_else(|_| place.clone(), |rest| place.join(rest));
    Ok(Worktree {
        own_programs: runs.programs || runs.hooks,
        from: top,
        branch,
        place,
        start,
    })
}

/// The names in `folder`, one on each line.
fn names(folder: &Path) -> String {
    let all = std::fs::read_dir(folder).into_iter().flatten().flatten();
    all.map(|e| format!("{}\n", e.file_name().to_string_lossy()))
        .collect()
}

/// Make what was planned.
pub fn make_worktree(mut w: Worktree) -> Result<Worktree, String> {
    crate::session::may_change(&w.place)?;
    let mut c = git(&w.from);
    // The user has agreed to this, and objects may have to be fetched for it.
    c.env_remove("GIT_NO_LAZY_FETCH");
    c.args(["worktree", "add", "-b", &w.branch]).arg(&w.place);
    run(c, None)?;
    if !w.start.is_dir() {
        w.start.clone_from(&w.place);
    }
    Ok(w)
}

impl Worktree {
    pub fn describe(&self) -> String {
        let name = self.place.file_name().unwrap_or_default().to_string_lossy();
        let parent = self.place.parent().unwrap_or(&self.place).display();
        format!("branch  {}\nfolder  {name}\nin      {parent}", self.branch)
    }
}

/// Branch and changes.
pub fn status(root: &Path) -> Result<Status, String> {
    let mut c = git(root);
    c.args([
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        "--untracked-files=normal",
        OUTSIDE_ONLY,
    ]);
    run(c, Some(READ_TIME)).map(|out| parse_status(&text(&out)))
}

pub fn parse_status(out: &str) -> Status {
    let mut s = Status::default();
    let mut fields = out.split('\0');
    let mut commit = "";
    while let Some(line) = fields.next() {
        let (kind, rest) = line.split_at_checked(2).unwrap_or((line, ""));
        // The path is the last field, and may hold spaces.
        let path = |before: usize| rest.splitn(before + 1, ' ').nth(before).unwrap_or_default();
        let mut add = |part, kind, path: &str, from: Option<&str>| {
            // Git makes no others, but a repository can be put together by hand.
            if !trust::is_inside(path) || from.is_some_and(|f| !trust::is_inside(f)) {
                return;
            }
            let (path, from) = (path.to_string(), from.map(String::from));
            s.changes.push(Change {
                part,
                kind,
                path,
                from,
            });
        };
        match kind {
            "# " => {
                let (key, value) = rest.split_once(' ').unwrap_or((rest, ""));
                match key {
                    "branch.oid" => commit = value,
                    "branch.head" => s.branch.name = value.into(),
                    "branch.upstream" => s.branch.upstream = Some(value.into()),
                    "branch.ab" => {
                        let count = |n: &str| n.get(1..).and_then(|n| n.parse().ok());
                        let mut n = value.split(' ').map(|n| count(n).unwrap_or(0));
                        s.branch.ahead = n.next().unwrap_or(0);
                        s.branch.behind = n.next().unwrap_or(0);
                    }
                    _ => {}
                }
            }
            "1 " | "2 " => {
                let moved = kind == "2 ";
                let from = if moved { fields.next() } else { None };
                let path = path(if moved { 8 } else { 7 });
                let mut xy = rest.chars();
                let (x, y) = (xy.next().unwrap_or('.'), xy.next().unwrap_or('.'));
                if x != '.' {
                    add(
                        Part::Staged,
                        x,
                        path,
                        from.filter(|_| matches!(x, 'R' | 'C')),
                    );
                }
                if y != '.' {
                    add(
                        Part::Unstaged,
                        y,
                        path,
                        from.filter(|_| matches!(y, 'R' | 'C')),
                    );
                }
            }
            "u " => add(Part::Conflicts, 'U', path(9), None),
            "? " => add(Part::Untracked, '?', rest, None),
            _ => {}
        }
    }
    if s.branch.name == "(detached)" {
        s.branch.name = commit.chars().take(8).collect();
    }
    s.branch.changed = !s.changes.is_empty();
    s.changes
        .sort_by(|a, b| (a.part, &a.path).cmp(&(b.part, &b.path)));
    s
}

/// What a pane's header shows. Of a repository that git may not read by itself that is only the
/// name. This is asked without the user having done anything, so new files don't count as changes:
/// to find them git looks into every folder, and follows a `.git` file in it to other computers.
pub fn branch(root: &Path, time: Duration) -> Option<Branch> {
    if !trust::may_read(root) {
        let name = trust::branch_name(root)?;
        return Some(Branch {
            name,
            ..Branch::default()
        });
    }
    let mut c = git(root);
    c.args(["status", "--porcelain=v2", "-z", "--branch"])
        .args(["--untracked-files=no", OUTSIDE_ONLY]);
    run(c, Some(time))
        .ok()
        .map(|out| parse_status(&text(&out)).branch)
}

/// Not what is changed inside submodules: git would look into them with their own settings.
const OUTSIDE_ONLY: &str = "--ignore-submodules=dirty";

/// The diff options that keep a repository's settings from starting programs or changing the
/// format.
const DIFF: [&str; 8] = [
    OUTSIDE_ONLY,
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--submodule=short",
    "-U3",
];

pub fn diff(root: &Path, change: &Change) -> Result<Diff, String> {
    let mut c = git(root);
    if change.part == Part::Untracked && change.path.ends_with('/') {
        c.args(["--literal-pathspecs", "ls-files", "-z", "--others"]);
        c.args(["--exclude-standard", "--", &change.path]);
        let n = run(c, Some(READ_TIME))?.split(|b| *b == 0).count() - 1;
        let s = if n == 1 { "" } else { "s" };
        return Err(format!("a new folder with {n} file{s} in it"));
    }
    // A warning about line ends isn't part of the answer.
    c.args(["-c", "core.safecrlf=false", "--literal-pathspecs", "diff"]);
    c.args(DIFF);
    match change.part {
        Part::Untracked => c.args(["--no-index", "--", "/dev/null", &change.path]),
        Part::Staged => c
            .args(["-M", "--cached", "--"])
            .args(&change.from)
            .arg(&change.path),
        _ => c.arg("--").arg(&change.path),
    };
    run(c, Some(READ_TIME)).map(|out| split_diff(&out))
}

pub fn split_diff(out: &[u8]) -> Diff {
    let mut d = Diff::default();
    for line in out.split_inclusive(|b| *b == b'\n') {
        // Inside a hunk every line starts with a space, a sign or a backslash.
        if line.starts_with(b"@@") {
            d.hunks.push(Vec::new());
        }
        d.hunks
            .last_mut()
            .unwrap_or(&mut d.head)
            .extend_from_slice(line);
    }
    d
}

impl Diff {
    /// What git takes to stage or unstage one hunk.
    pub fn patch(&self, hunk: usize) -> Option<Vec<u8>> {
        Some([self.head.as_slice(), self.hunks.get(hunk)?].concat())
    }

    /// The first line of the new file a hunk is about.
    pub fn line(&self, hunk: usize) -> usize {
        let head = self.hunks.get(hunk).map(|h| text(h)).unwrap_or_default();
        let new = head.split(" +").nth(1).unwrap_or_default();
        let digits: String = new.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().unwrap_or(1)
    }

    pub fn is_binary(&self) -> bool {
        self.hunks.is_empty() && text(&self.head).contains("\nBinary files ")
    }
}

/// The newest commits.
pub fn log(root: &Path) -> Vec<Commit> {
    let mut c = git(root);
    c.args([
        "log",
        "-z",
        "--no-color",
        "--no-show-signature",
        "--date=short",
    ]);
    c.arg("--format=%h%x1f%ad%x1f%an%x1f%s")
        .arg(format!("-n{COMMITS}"));
    let out = run(c, Some(READ_TIME)).unwrap_or_default();
    let commit = |line: &str| {
        let mut f = line.split('\x1f').map(String::from);
        Some(Commit {
            id: f.next()?,
            when: f.next()?,
            who: f.next()?,
            title: f.next()?,
        })
    };
    text(&out).split('\0').filter_map(commit).collect()
}

/// A commit's message and changes, as lines.
pub fn show(root: &Path, id: &str) -> Result<Vec<String>, String> {
    let mut c = git(root);
    c.args([
        "show",
        "--no-show-signature",
        "--format=%an <%ae>, %ad%n%n%B",
        "--stat",
        "-p",
    ]);
    c.args(DIFF).arg(id).arg("--");
    run(c, Some(READ_TIME)).map(|out| text(&out).lines().map(String::from).collect())
}

/// Paths on the standard input: thousands of them don't fit on a command line.
const FROM_INPUT: [&str; 2] = ["--pathspec-from-file=-", "--pathspec-file-nul"];

/// Do something in the repository. What git had to say comes back either way.
pub fn act(root: &Path, task: &Task) -> Result<String, String> {
    crate::session::may_change(root)?;
    let mut c = git(root);
    c.env_remove("GIT_OPTIONAL_LOCKS");
    if !matches!(task, Task::Commit(_)) {
        // Hardly any repository has hooks for these, and nobody expects them.
        c.args(["-c", "core.hooksPath=/dev/null"]);
    }
    c.arg("--literal-pathspecs");
    let input = match task {
        Task::Stage(paths) => {
            c.args(["add", "-A"]).args(FROM_INPUT);
            paths.join("\0").into_bytes()
        }
        Task::Unstage(paths) => {
            c.args(["reset", "-q"]).args(FROM_INPUT);
            paths.join("\0").into_bytes()
        }
        Task::Apply { patch, reverse } => {
            c.args(["apply", "--cached", "--whitespace=nowarn"]);
            c.args(reverse.then_some("--reverse")).arg("-");
            patch.clone()
        }
        Task::Commit(message) => {
            c.args(["commit", "-F", "-"]);
            message.clone().into_bytes()
        }
    };
    // From a file: git may start hooks before it has read everything.
    let file = Input::new(&input).map_err(|e| e.to_string())?;
    c.stdin(file.open().map_err(|e| e.to_string())?);
    run(c, None).map(|out| text(&out))
}

/// What a program reads from its standard input, in a temporary file.
struct Input(PathBuf);

impl Input {
    fn new(bytes: &[u8]) -> std::io::Result<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("halo-git-{}-{n}", std::process::id()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let input = Self(path);
        file.write_all(bytes)?;
        Ok(input)
    }

    fn open(&self) -> std::io::Result<std::fs::File> {
        std::fs::File::open(&self.0)
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
pub mod tests {
    use super::super::project::tests::Sample;
    use super::*;

    /// A sample project with one commit.
    pub fn committed(name: &str) -> Sample {
        let p = Sample::new(name).with_git();
        for args in [
            ["config", "user.name", "Sam"],
            ["config", "user.email", "sam@example.com"],
            ["config", "commit.gpgsign", "false"],
            ["config", "core.autocrlf", "false"],
            ["config", "core.hooksPath", ".git/hooks"],
            ["checkout", "-q", "-b"],
        ] {
            let mut c = git(&p.0);
            c.args(args);
            if args[0] == "checkout" {
                c.arg("trunk");
            }
            assert!(c.status().unwrap().success(), "{args:?}");
        }
        act(&p.0, &Task::Stage(vec![".".into()])).unwrap();
        act(&p.0, &Task::Commit("First\n\nWith a body.".into())).unwrap();
        p
    }

    pub fn list(root: &Path) -> Vec<(Part, char, String)> {
        let s = status(root).unwrap();
        s.changes
            .into_iter()
            .map(|c| (c.part, c.kind, c.path))
            .collect()
    }

    #[test]
    fn status_reads_names_with_spaces_renames_and_the_branch() {
        let s = parse_status(
            "# branch.oid 0123456789\0# branch.head main\0# branch.upstream origin/main\0\
             # branch.ab +2 -1\0\
             1 MM N... 100644 100644 100644 aa bb my file.rs\0\
             2 R. N... 100644 100644 100644 aa bb R100 new name\0old name\0\
             u UU N... 1 2 3 4 a b c both.rs\0? un tracked\0",
        );
        let b = &s.branch;
        assert_eq!(
            (b.name.as_str(), b.ahead, b.behind, b.changed),
            ("main", 2, 1, true)
        );
        let all: Vec<_> = s
            .changes
            .iter()
            .map(|c| (c.part, c.kind, c.path.as_str()))
            .collect();
        assert_eq!(
            all,
            [
                (Part::Conflicts, 'U', "both.rs"),
                (Part::Untracked, '?', "un tracked"),
                (Part::Unstaged, 'M', "my file.rs"),
                (Part::Staged, 'M', "my file.rs"),
                (Part::Staged, 'R', "new name"),
            ]
        );
        assert_eq!(s.changes[4].from.as_deref(), Some("old name"));
        let s = parse_status("# branch.oid 0123456789\0# branch.head (detached)\0");
        assert_eq!(
            (s.branch.name.as_str(), s.branch.changed),
            ("01234567", false)
        );
        assert_eq!(parse_status("?"), Status::default());
    }

    #[test]
    fn one_hunk_is_staged_and_taken_back() {
        let p = committed("hunk");
        let file = p.0.join("long.txt");
        let lines = |a: &str, b: &str| {
            let middle: String = (0..20).map(|i| format!("{i}\n")).collect();
            format!("{a}\r\n{middle}{b}")
        };
        std::fs::write(&file, lines("one", "two")).unwrap();
        act(&p.0, &Task::Stage(vec!["long.txt".into()])).unwrap();
        act(&p.0, &Task::Commit("Long".into())).unwrap();
        // Line ends and a missing last one are kept as they are.
        std::fs::write(&file, lines("ONE", "TWO")).unwrap();
        let change = |part| Change {
            part,
            kind: 'M',
            path: "long.txt".into(),
            from: None,
        };
        let d = diff(&p.0, &change(Part::Unstaged)).unwrap();
        assert_eq!((d.hunks.len(), d.line(0), d.line(1)), (2, 1, 19));
        act(
            &p.0,
            &Task::Apply {
                patch: d.patch(1).unwrap(),
                reverse: false,
            },
        )
        .unwrap();
        let staged = diff(&p.0, &change(Part::Staged)).unwrap();
        assert_eq!(staged.hunks.len(), 1);
        assert!(text(&staged.hunks[0]).contains("+TWO"));
        let left = diff(&p.0, &change(Part::Unstaged)).unwrap();
        assert!(left.hunks.len() == 1 && text(&left.hunks[0]).contains("+ONE"));
        act(
            &p.0,
            &Task::Apply {
                patch: staged.patch(0).unwrap(),
                reverse: true,
            },
        )
        .unwrap();
        assert_eq!(list(&p.0), [(Part::Unstaged, 'M', "long.txt".into())]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), lines("ONE", "TWO"));
    }

    #[test]
    fn staging_works_before_the_first_commit_and_with_odd_names() {
        let p = Sample::new("unborn").with_git();
        std::fs::write(p.0.join("-a [b].txt"), "x\n").unwrap();
        let odd = || vec!["-a [b].txt".to_string()];
        act(&p.0, &Task::Stage(odd())).unwrap();
        assert!(list(&p.0).contains(&(Part::Staged, 'A', odd().remove(0))));
        act(&p.0, &Task::Unstage(odd())).unwrap();
        assert!(list(&p.0).contains(&(Part::Untracked, '?', odd().remove(0))));
        assert!(log(&p.0).is_empty());
    }

    #[test]
    fn untracked_files_have_a_diff_and_commits_a_history() {
        let p = committed("history");
        std::fs::write(p.0.join("new.txt"), "a\nb\n").unwrap();
        let new = Change {
            part: Part::Untracked,
            kind: '?',
            path: "new.txt".into(),
            from: None,
        };
        assert!(text(&diff(&p.0, &new).unwrap().hunks[0]).contains("+a\n+b"));
        let all = log(&p.0);
        assert_eq!(
            (all.len(), all[0].title.as_str(), all[0].who.as_str()),
            (1, "First", "Sam")
        );
        let shown = show(&p.0, &all[0].id).unwrap();
        assert!(
            shown.iter().any(|l| l == "With a body.") && shown.iter().any(|l| l == "+# Sample")
        );
        assert_eq!(trust::root(&p.0.join("src")), Some(p.0.clone()));
    }

    #[test]
    fn a_hook_that_refuses_is_quoted() {
        let p = committed("hook");
        std::fs::write(
            p.0.join(".git/hooks/pre-commit"),
            "#!/bin/sh\necho tests failed\nexit 1\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(p.0.join(".git/hooks/pre-commit"), mode).unwrap();
        }
        std::fs::write(p.0.join("README.md"), "new\n").unwrap();
        act(&p.0, &Task::Stage(vec!["README.md".into()])).unwrap();
        let refused = act(&p.0, &Task::Commit("Second".into())).unwrap_err();
        assert!(refused.contains("tests failed"), "{refused}");
        assert_eq!(log(&p.0).len(), 1);
    }

    #[test]
    fn a_new_file_has_a_diff_where_git_warns_about_line_ends() {
        let p = committed("crlf");
        for (key, value) in [("core.autocrlf", "true"), ("core.safecrlf", "warn")] {
            assert!(
                git(&p.0)
                    .args(["config", key, value])
                    .status()
                    .unwrap()
                    .success()
            );
        }
        std::fs::write(p.0.join("new.txt"), "a\nb\n").unwrap();
        std::fs::create_dir(p.0.join("more")).unwrap();
        std::fs::write(p.0.join("more/x"), "x").unwrap();
        let new = |path: &str| Change {
            part: Part::Untracked,
            kind: '?',
            path: path.into(),
            from: None,
        };
        assert_eq!(diff(&p.0, &new("new.txt")).unwrap().hunks.len(), 1);
        let folder = diff(&p.0, &new("more/")).unwrap_err();
        assert_eq!(folder, "a new folder with 1 file in it");
    }

    #[test]
    fn thousands_of_files_are_staged_at_once() {
        let p = committed("many");
        let names: Vec<String> = (0..1500)
            .map(|i| format!("a rather long name for a file, so that it adds up {i}.txt"))
            .collect();
        for name in &names {
            std::fs::write(p.0.join(name), "x").unwrap();
        }
        act(&p.0, &Task::Stage(names.clone())).unwrap();
        assert_eq!(
            list(&p.0).iter().filter(|c| c.0 == Part::Staged).count(),
            1500
        );
        act(&p.0, &Task::Unstage(names)).unwrap();
        assert!(list(&p.0).iter().all(|c| c.0 != Part::Staged));
    }

    #[test]
    fn a_worktree_says_where_its_own_files_are() {
        let p = committed("wt-own");
        assert_eq!(trust::own_folders(&p.0), Some(vec![p.0.join(".git")]));
        let place = p.0.join("side");
        let made = git(&p.0)
            .args(["worktree", "add", "-q", "-b", "side"])
            .arg(&place)
            .status();
        assert!(made.unwrap().success());
        let own = trust::own_folders(&place).unwrap();
        assert_eq!(own.len(), 2, "{own:?}");
        assert!(own[0].join("HEAD").is_file() && own[1].join("refs").is_dir());
    }
}
