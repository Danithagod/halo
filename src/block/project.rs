//! What a project holds, read from the disk and from git. Everything here can take a while, so
//! it runs on [`super::Work`]'s threads.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Entries shown of one folder, and files listed of one project.
const FOLDER_MAX: usize = 5_000;
const FILES_MAX: usize = 100_000;
/// How long git may take to list them.
const TIME: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub folder: bool,
    pub ignored: bool,
}

/// What git takes from its surroundings instead of looking for it. Halo may have been started by a
/// program that git started, and these would be about another repository.
const ELSEWHERE: [&str; 8] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];

/// git in `folder`, without most of the programs a repository's settings could make it start. For
/// the others see [`super::trust`].
pub fn git(folder: &Path) -> Command {
    let mut c = crate::terminal::pty::on_path(if cfg!(windows) { "git.exe" } else { "git" });
    c.arg("-C")
        .arg(folder)
        .args(["-c", "core.fsmonitor=false", "-c", "core.quotepath=false"])
        // A folder in a project can look like a repository, with settings of its own.
        .args(["-c", "safe.bareRepository=explicit"]);
    c.env("GIT_OPTIONAL_LOCKS", "0")
        // A missing object would be asked for with a program that the repository names.
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    for name in ELSEWHERE {
        c.env_remove(name);
    }
    // When the repository there is broken, git would take one from a folder above it, which Halo
    // hasn't looked at.
    let top = super::trust::root(folder);
    if let Some(above) = top.as_deref().unwrap_or(folder).parent() {
        c.env("GIT_CEILING_DIRECTORIES", above);
    }
    c.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::app::hide_console(&mut c);
    c
}

/// The entries of a folder, folders first.
pub fn read_folder(folder: &Path) -> std::io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(folder)?.flatten().take(FOLDER_MAX) {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let folder = kind.is_dir() || (kind.is_symlink() && links_to_folder(&entry.path()));
        let name = entry.file_name().to_string_lossy().into_owned();
        if !(folder && name == ".git") {
            out.push(Entry {
                name,
                folder,
                ignored: false,
            });
        }
    }
    out.sort_by_cached_key(|e| (!e.folder, e.name.to_lowercase()));
    Ok(out)
}

/// Whether a link leads to a folder. One on another computer isn't looked at.
pub fn links_to_folder(link: &Path) -> bool {
    !super::paths::leads_away(link) && link.is_dir()
}

/// Mark what git ignores. `false` when nothing is.
pub fn mark_ignored(folder: &Path, entries: &mut [Entry]) -> bool {
    if !super::trust::root(folder).is_some_and(|r| super::trust::may_read(&r)) {
        return false;
    }
    let mut check = git(folder);
    check
        .args(["check-ignore", "-z", "--stdin"])
        .stdin(Stdio::piped());
    let Ok(mut child) = check.spawn() else {
        return false;
    };
    let names: String = entries.iter().map(|e| format!("{}\0", e.name)).collect();
    let input = child.stdin.take();
    let write = std::thread::spawn(move || input.map(|mut i| i.write_all(names.as_bytes())));
    // It ends with 1 when there is nothing to say.
    let done = super::repo::output(child, TIME);
    let _ = write.join();
    let Some(done) = done else {
        return false;
    };
    let text = String::from_utf8_lossy(&done);
    let ignored: HashSet<&str> = text.split('\0').filter(|n| !n.is_empty()).collect();
    for e in entries {
        e.ignored = ignored.contains(e.name.as_str());
    }
    !ignored.is_empty()
}

/// The files of a project and the folder they are in, by paths with `/` in them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub root: PathBuf,
    pub files: Vec<String>,
}

/// The project `folder` is in, or just the folder when there is no repository.
pub fn list(folder: &Path) -> Listing {
    if let Some(root) = super::trust::root(folder).filter(|r| super::trust::may_read(r)) {
        let args = [
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--deduplicate",
        ];
        let asked = git(&root).args(args).spawn().ok();
        if let Some(out) = asked.and_then(|child| super::repo::output(child, TIME)) {
            let text = String::from_utf8_lossy(&out);
            let names = text.split('\0').filter(|n| !n.is_empty());
            return Listing {
                root,
                files: names.take(FILES_MAX).map(String::from).collect(),
            };
        }
    }
    Listing {
        root: folder.to_path_buf(),
        files: walk(folder),
    }
}

/// Every file below `root`, nearest first, without the folders tools fill by themselves.
fn walk(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut next = std::collections::VecDeque::from([String::new()]);
    // A folder without a repository can be a whole disk.
    let mut left = 20_000;
    while let Some(folder) = next.pop_front() {
        left -= 1;
        if out.len() >= FILES_MAX || left == 0 {
            break;
        }
        let Ok(read) = std::fs::read_dir(root.join(&folder)) else {
            continue;
        };
        for entry in read.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if folder.is_empty() {
                name.clone()
            } else {
                format!("{folder}/{name}")
            };
            if kind.is_file() {
                out.push(path);
            } else if kind.is_dir()
                && !matches!(
                    name.as_str(),
                    ".git" | "node_modules" | "target" | "AppData"
                )
            {
                next.push_back(path);
            }
        }
    }
    out.truncate(FILES_MAX);
    out
}

/// How well `path` matches `query`, lower is better. The letters must be there in order;
/// a match in the file's name, or right after a separator, counts for more.
fn score(query: &[u8], path: &str) -> Option<u32> {
    let bytes = path.as_bytes();
    let name = path.rfind('/').map_or(0, |i| i + 1);
    let from = |start: usize| {
        let (mut at, mut last, mut score) = (start, None, 0u32);
        for &q in query {
            let i = bytes[at..]
                .iter()
                .position(|b| b.eq_ignore_ascii_case(&q))?
                + at;
            score += match last {
                Some(l) if l + 1 == i => 0,
                _ if i == start || matches!(bytes[i - 1], b'/' | b'_' | b'-' | b'.' | b' ') => 2,
                _ => 6 + (i - at).min(20) as u32,
            };
            last = Some(i);
            at = i + 1;
        }
        Some(score)
    };
    let score = from(name).or_else(|| from(0).map(|s| s + 40))?;
    Some(score * 64 + bytes.len().min(63) as u32)
}

/// The `max` files that match best.
pub fn rank<'a>(files: &'a [String], query: &str, max: usize) -> Vec<&'a str> {
    let query: Vec<u8> = query
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .map(|b| if b == b'\\' { b'/' } else { b })
        .collect();
    if query.is_empty() {
        return files.iter().take(max).map(String::as_str).collect();
    }
    let mut hits: Vec<(u32, &str)> = files
        .iter()
        .filter_map(|f| Some((score(&query, f)?, f.as_str())))
        .collect();
    if hits.len() > max {
        hits.select_nth_unstable(max);
        hits.truncate(max);
    }
    hits.sort_unstable();
    hits.into_iter().map(|(_, f)| f).collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A small project on the disk, removed when dropped.
    pub struct Sample(pub PathBuf);

    impl Sample {
        pub fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("halo-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            for (path, text) in [
                ("src/main.rs", "fn main() {\n    println!(\"hi\");\n}\n"),
                ("src/lib/deep.rs", "// deep\n"),
                (
                    "README.md",
                    "# Sample\n\nSome *text*, see [main](src/main.rs).\n",
                ),
                ("target/out.bin", "\0\0\0"),
                (".gitignore", "target\n"),
            ] {
                let path = root.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            Self(root)
        }

        pub fn with_git(self) -> Self {
            assert!(
                git(&self.0)
                    .args(["init", "-q"])
                    .status()
                    .unwrap()
                    .success()
            );
            self
        }
    }

    impl Drop for Sample {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_folder_lists_folders_first_and_marks_what_git_ignores() {
        let p = Sample::new("folder").with_git();
        let mut all = read_folder(&p.0).unwrap();
        let names: Vec<_> = all.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["src", "target", ".gitignore", "README.md"]);
        assert!(mark_ignored(&p.0, &mut all));
        let ignored: Vec<_> = all
            .iter()
            .filter(|e| e.ignored)
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(ignored, ["target"]);
        assert!(read_folder(&p.0.join("nope")).is_err());
    }

    #[test]
    fn a_project_lists_its_files_with_and_without_git() {
        let p = Sample::new("list");
        let mut plain = walk(&p.0);
        plain.sort();
        assert_eq!(
            plain,
            [".gitignore", "README.md", "src/lib/deep.rs", "src/main.rs"]
        );
        let p = Sample::new("list-git").with_git();
        let all = list(&p.0.join("src"));
        assert_eq!(all.root.file_name(), p.0.file_name());
        assert_eq!(all.files, plain);
    }

    #[test]
    fn the_best_match_is_in_the_name() {
        let files: Vec<String> = [
            "src/app/main_window.rs",
            "main/other.rs",
            "src/main.rs",
            "docs/remains.md",
        ]
        .map(String::from)
        .into();
        assert_eq!(rank(&files, "main", 9)[0], "src/main.rs");
        assert_eq!(rank(&files, "app mw", 9), ["src/app/main_window.rs"]);
        assert_eq!(rank(&files, "src\\ma", 9)[0], "src/main.rs");
        assert_eq!(rank(&files, "zzz", 9).len(), 0);
        assert_eq!(rank(&files, "", 2).len(), 2);
        assert_eq!(rank(&files, "m", 1).len(), 1);
    }
}
