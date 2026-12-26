//! Whether git may look at a repository without the user asking for it. A repository out of an
//! archive or on a shared folder brings settings of its own, and those can name programs that even
//! `git status` starts. So Halo reads the settings first, and lets git at the rest only when every
//! one of them is known to be harmless.

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use super::paths::{clean, is_away, is_remote, leads_away};
use super::project::git;

/// How long looking at the settings may take.
const TIME: Duration = Duration::from_secs(10);
/// More than this in a file of git's own isn't read. Then the answer is no.
const FILE_MAX: u64 = 1024 * 1024;
/// Repositories remembered.
const KNOWN_MAX: usize = 256;

/// Alternates of alternates that git follows.
const BORROWED: usize = 5;
/// Files and folders of git's own that are looked at for links.
const OWN_MAX: usize = 50_000;

/// The top folder of the repository `folder` is in. Found without starting git.
pub fn root(folder: &Path) -> Option<PathBuf> {
    let top = folder
        .ancestors()
        .find(|f| exists(&f.join(".git")))
        .map(Path::to_path_buf)?;
    // Git would look at this one first too, so if it can't be used, none above it is meant.
    let own = top.join(".git");
    (!leads_away(&own) && own.exists()).then_some(top)
}

/// Whether there is something by this name. A link isn't followed.
fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// A small file of git's own, unless it is somewhere else.
fn small(file: &Path) -> Option<Vec<u8>> {
    if leads_away(file) {
        return None;
    }
    let mut out = Vec::new();
    let file = std::fs::File::open(file).ok()?;
    file.take(FILE_MAX + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= FILE_MAX).then_some(out)
}

/// The one line in a file of git's own. Git reads everything in it but its end, so a space too
/// many leads it somewhere else. Lines that git wouldn't write itself count as unreadable.
fn line(file: &Path) -> Option<String> {
    let text = String::from_utf8(small(file)?).ok()?;
    let line = text.trim_end_matches(['\n', '\r']);
    (line.trim() == line && !line.contains(char::is_control)).then(|| line.to_string())
}

/// Where git keeps what it knows about the repository at `root`: its folder, and for a worktree
/// also the one it shares. `None` when that is on another computer, or isn't as git makes it.
pub fn own_folders(root: &Path) -> Option<Vec<PathBuf>> {
    let own = root.join(".git");
    if own.is_dir() {
        // Git would use the folder named there instead, but never writes such a file here.
        return (!exists(&own.join("commondir")) && links_stay(&own)).then(|| vec![own]);
    }
    let text = line(&own)?;
    let at = text.strip_prefix("gitdir: ")?;
    let near = |at: PathBuf| (!is_remote(&at.to_string_lossy()) && !leads_away(&at)).then_some(at);
    // A project on a share or in WSL has its folder there too, and was opened there by the user.
    let same = |to: &str| !is_remote(to) || is_remote(&root.to_string_lossy());
    if !same(at) {
        return None;
    }
    let at = root.join(at);
    let at = if is_remote(&root.to_string_lossy()) {
        clean(&at)
    } else {
        near(clean(&at))?
    };
    let mut out = vec![at.clone()];
    if exists(&at.join("commondir")) {
        let to = line(&at.join("commondir"))?;
        if !same(&to) {
            return None;
        }
        let shared = clean(&at.join(to));
        if exists(&shared.join("commondir")) {
            return None;
        }
        out.push(shared);
    }
    out.iter().all(|f| links_stay(f)).then_some(out)
}

/// Whether no link right in `folder` leads to another computer.
fn links_stay(folder: &Path) -> bool {
    std::fs::read_dir(folder).is_ok_and(|all| {
        all.flatten()
            .all(|e| !e.file_type().is_ok_and(|t| t.is_symlink()) || !leads_away(&e.path()))
    })
}

/// The same for everything in `folder`, if there is such a folder.
fn all_links_stay(folder: PathBuf) -> bool {
    let mut folders = vec![folder];
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            seen += 1;
            let Ok(kind) = e.file_type() else {
                return false;
            };
            if seen > OWN_MAX || (kind.is_symlink() && leads_away(&e.path())) {
                return false;
            }
            if kind.is_dir() {
                folders.push(e.path());
            }
        }
    }
    true
}

/// Whether what a repository keeps in `shared` is all on this computer: its branches, its objects,
/// those it borrows from other repositories, and its worktrees.
fn stays_here(root: &Path, shared: &Path) -> bool {
    let worktrees = std::fs::read_dir(shared.join("worktrees"));
    let mut worktrees = worktrees.into_iter().flatten().flatten();
    let near = |to: String| !is_remote(&to) || is_remote(&root.to_string_lossy());
    all_links_stay(shared.join("refs"))
        && objects_stay(&shared.join("objects"), 0)
        && worktrees.all(|w| {
            let file = w.path().join("gitdir");
            !leads_away(&w.path()) && (!exists(&file) || line(&file).is_some_and(near))
        })
}

fn objects_stay(objects: &Path, depth: usize) -> bool {
    let info = objects.join("info");
    let list = info.join("alternates");
    if !links_stay(objects) || (exists(&info) && !links_stay(&info)) {
        return false;
    }
    if exists(&objects.join("pack")) && !links_stay(&objects.join("pack")) {
        return false;
    }
    if !exists(&list) {
        return true;
    }
    let Some(text) = small(&list).and_then(|t| String::from_utf8(t).ok()) else {
        return false;
    };
    text.split('\n')
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .all(|l| {
            let to = clean(&objects.join(l));
            // One in quotes is taken apart by git in a way of its own.
            let plain = l.trim() == l && !l.starts_with('"') && !l.contains(char::is_control);
            plain && !is_remote(l) && !is_away(&to) && depth < BORROWED && {
                !exists(&to) || objects_stay(&to, depth + 1)
            }
        })
}

/// Whether git takes the same folders for the repository at `root` as Halo, which has looked at
/// no others. `None` when it doesn't say.
fn is_as_git_has_it(root: &Path, own: &Path, shared: &Path) -> Option<bool> {
    let mut c = git(root);
    c.args(["rev-parse", "--show-cdup", "--git-dir", "--git-common-dir"]);
    let out = String::from_utf8(super::repo::output(c.spawn().ok()?, TIME)?).ok()?;
    let same = |theirs: &str, ours: &Path| {
        let theirs = root.join(theirs);
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| clean(p));
        theirs == ours || real(&theirs) == real(ours)
    };
    let lines: Vec<&str> = out.lines().collect();
    Some(match lines[..] {
        // Nothing to go up to: this is the top.
        ["", a, b] => same(a, own) && same(b, shared),
        _ => false,
    })
}

/// What a repository would have git run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Runs {
    /// Reading it could start programs, or reach other computers.
    pub programs: bool,
    /// It has hooks, which run when something is changed.
    pub hooks: bool,
}

const UNKNOWN: Runs = Runs {
    programs: true,
    hooks: true,
};

/// What an answer was about. While this is the same, so is the answer.
#[derive(PartialEq)]
struct Seen {
    folders: Vec<PathBuf>,
    settings: Vec<u8>,
    index: Option<(u64, Option<SystemTime>)>,
}

/// What git had to say about a repository.
#[derive(Clone)]
struct Said {
    harmless: bool,
    /// The folders of its submodules, which git looks into too.
    modules: Arc<[PathBuf]>,
}

static KNOWN: Mutex<Option<HashMap<PathBuf, (Seen, Said)>>> = Mutex::new(None);

/// The settings of a repository, as text. `None` when they can't be read, or came with a
/// download.
fn settings(own: &Path, shared: &Path) -> Option<Vec<u8>> {
    let config = shared.join("config");
    let mut settings = small(&config).filter(|_| !downloaded(&config))?;
    let more = own.join("config.worktree");
    if exists(&more) {
        settings.push(b'\n');
        settings.extend(small(&more)?);
    }
    Some(settings)
}

/// Look at what the repository at `root` brings along.
pub fn look(root: &Path) -> Runs {
    let Some(folders) = own_folders(root) else {
        return UNKNOWN;
    };
    let (Some(own), Some(shared)) = (folders.first(), folders.last()) else {
        return UNKNOWN;
    };
    let Some(settings) = settings(own, shared).filter(|_| stays_here(root, shared)) else {
        return UNKNOWN;
    };
    let index = std::fs::metadata(own.join("index")).ok();
    let seen = Seen {
        settings,
        index: index.map(|m| (m.len(), m.modified().ok())),
        folders: folders.clone(),
    };
    let hooks = has_hooks(shared) || contains(&seen.settings, b"hookspath");
    let known = |k: &Option<HashMap<PathBuf, (Seen, Said)>>| {
        let (before, answer) = k.as_ref()?.get(root)?;
        let same = before.settings == seen.settings && before.folders == seen.folders;
        same.then(|| (before.index == seen.index, answer.clone()))
    };
    let known = KNOWN.lock().ok().and_then(|k| known(&k));
    let said = match known {
        Some((true, said)) => said,
        known => {
            // Staging a file changes neither the settings nor the folders.
            let fine = known.is_some_and(|(_, said)| said.harmless);
            let fine = if fine {
                Some(true)
            } else {
                // The second is asked only when the first makes it safe.
                harmless_settings(&seen.settings).and_then(|h| {
                    if h {
                        is_as_git_has_it(root, own, shared)
                    } else {
                        Some(h)
                    }
                })
            };
            let Some(said) = fine.and_then(|fine| ask_for_modules(root, fine)) else {
                // Not remembered: it may have been busy.
                return Runs { hooks, ..UNKNOWN };
            };
            if let Ok(mut k) = KNOWN.lock() {
                let k = k.get_or_insert_default();
                if k.len() >= KNOWN_MAX {
                    k.clear();
                }
                k.insert(root.to_path_buf(), (seen, said.clone()));
            }
            said
        }
    };
    let programs = !said.harmless || !said.modules.iter().all(|m| module_stays(m));
    Runs { programs, hooks }
}

/// The rest of what there is to know about a repository whose settings are `harmless`.
fn ask_for_modules(root: &Path, harmless: bool) -> Option<Said> {
    let modules = if harmless { modules(root)? } else { None };
    Some(Said {
        harmless: modules.is_some(),
        modules: modules.unwrap_or_default().into(),
    })
}

/// Whether git stays on this computer when it asks for the commit a submodule is at. It reads
/// nothing else in there.
fn module_stays(folder: &Path) -> bool {
    if is_away(folder) {
        return false;
    }
    if !exists(&folder.join(".git")) {
        return true;
    }
    let Some(folders) = own_folders(folder) else {
        return false;
    };
    let (Some(own), Some(shared)) = (folders.first(), folders.last()) else {
        return false;
    };
    let may = |s: Vec<u8>| !contains(&s, b"refstorage") || harmless_settings(&s) == Some(true);
    all_links_stay(shared.join("refs")) && settings(own, shared).is_some_and(may)
}

/// Whether git may read the repository at `root` by itself.
pub fn may_read(root: &Path) -> bool {
    !look(root).programs
}

fn contains(text: &[u8], word: &[u8]) -> bool {
    text.windows(word.len())
        .any(|w| w.eq_ignore_ascii_case(word))
}

fn has_hooks(shared: &Path) -> bool {
    let folder = shared.join("hooks");
    !leads_away(&folder)
        && std::fs::read_dir(folder).is_ok_and(|all| {
            all.flatten().any(|e| {
                Path::new(&e.file_name())
                    .extension()
                    .is_none_or(|x| x != "sample")
            })
        })
}

/// Windows notes where a file came from. A repository whose settings came out of a downloaded
/// archive was put together by someone else.
fn downloaded(file: &Path) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let mut mark = file.as_os_str().to_os_string();
    mark.push(":Zone.Identifier");
    small(Path::new(&mark)).is_some_and(|m| {
        let m = String::from_utf8_lossy(&m);
        m.contains("ZoneId=3") || m.contains("ZoneId=4")
    })
}

/// Git takes the text apart, as it would later, but sees only the text: not the repository, and
/// none of the files that it includes.
/// `None` when git can't be asked.
fn harmless_settings(settings: &[u8]) -> Option<bool> {
    let mut c = git(&std::env::temp_dir());
    c.env("GIT_DIR", "halo-no-repository").stdin(Stdio::piped());
    c.args(["--no-pager", "config", "--file", "-", "--no-includes"]);
    c.args(["-z", "--list"]);
    let mut child = c.spawn().ok()?;
    let input = child.stdin.take();
    let settings = settings.to_vec();
    let write = std::thread::spawn(move || input.map(|mut i| i.write_all(&settings)));
    let out = super::repo::output(child, TIME);
    let written = matches!(write.join(), Ok(Some(Ok(()))));
    let Some(Ok(out)) = out.filter(|_| written).map(String::from_utf8) else {
        return Some(false);
    };
    Some(out.split_terminator('\0').all(|entry| {
        let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
        harmless(key, value)
    }))
}

/// Whether a setting neither names a program nor leads git out of the repository. Anything that
/// isn't known to be harmless isn't.
fn harmless(key: &str, value: &str) -> bool {
    let (Some((section, _)), Some((_, name))) = (key.split_once('.'), key.rsplit_once('.')) else {
        return false;
    };
    match section {
        "core" => match name {
            "hookspath" => !is_remote(value),
            // Submodules have this.
            "worktree" => Path::new(value)
                .components()
                .all(|c| matches!(c, Component::Normal(_) | Component::ParentDir)),
            _ => matches!(
                name,
                "repositoryformatversion"
                    | "filemode"
                    | "bare"
                    | "logallrefupdates"
                    | "ignorecase"
                    | "symlinks"
                    | "autocrlf"
                    | "eol"
                    | "safecrlf"
                    | "whitespace"
                    | "longpaths"
                    | "quotepath"
                    | "abbrev"
                    | "untrackedcache"
                    // Halo turns it off for every command.
                    | "fsmonitor"
                    | "fscache"
                    | "preloadindex"
                    | "splitindex"
                    | "commitgraph"
                    | "precomposeunicode"
                    | "sparsecheckout"
                    | "sparsecheckoutcone"
                    | "sharedrepository"
                    | "hidedotfiles"
                    | "compression"
                    | "trustctime"
                    | "checkstat"
            ),
        },
        "user" | "author" | "committer" => matches!(name, "name" | "email" | "signingkey"),
        "remote" => matches!(
            name,
            "url"
                | "pushurl"
                | "fetch"
                | "push"
                | "tagopt"
                | "prune"
                | "prunetags"
                | "mirror"
                | "gh-resolved"
                | "promisor"
                | "partialclonefilter"
        ),
        "submodule" => matches!(name, "url" | "active" | "branch" | "recurse" | "ignore"),
        "extensions" => {
            matches!(
                name,
                "worktreeconfig" | "objectformat" | "partialclone" | "relativeworktrees"
            ) || (name == "refstorage" && matches!(value, "files" | "reftable"))
        }
        "maintenance" => true,
        "gc" => name != "recentobjectshook",
        "lfs" => matches!(
            name,
            "repositoryformatversion" | "access" | "locksverify" | "url"
        ),
        "commit" => name == "gpgsign",
        "diff" => matches!(
            name,
            "renames" | "renamelimit" | "algorithm" | "colormoved" | "indentheuristic"
        ),
        "merge" => matches!(name, "conflictstyle" | "ff" | "renames"),
        "branch" | "pull" | "push" | "fetch" | "rebase" | "rerere" | "init" | "color"
        | "column" | "advice" | "status" | "log" | "index" | "feature" | "gui" => true,
        _ => false,
    }
}

/// The submodules of a repository, if every file that it says it has would be inside it. Git makes
/// no others, but reads what it is given, and would look for them on another computer.
fn modules(root: &Path) -> Option<Option<Vec<PathBuf>>> {
    let mut c = git(root);
    c.args(["ls-files", "-z", "--cached", "--stage"]);
    let out = super::repo::output(c.spawn().ok()?, TIME)?;
    let mut modules = Vec::new();
    for entry in out.split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let entry = String::from_utf8_lossy(entry);
        // Mode, id and stage are in front.
        let Some((about, name)) = entry.split_once('\t').filter(|(_, n)| is_inside(n)) else {
            return Some(None);
        };
        if about.starts_with("160000 ") {
            modules.push(root.join(name));
        }
    }
    Some(Some(modules))
}

/// Whether a path from the top of a repository leads to something in it.
pub fn is_inside(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

/// The branch by the file that names it, without starting git.
pub fn branch_name(root: &Path) -> Option<String> {
    let own = own_folders(root)?;
    let head = line(&own.first()?.join("HEAD"))?;
    let name = match head.strip_prefix("ref: refs/heads/") {
        Some(name) => name.to_string(),
        None if head.len() >= 40 && head.bytes().all(|b| b.is_ascii_hexdigit()) => {
            head.chars().take(8).collect()
        }
        None => return None,
    };
    (name.len() < 256 && !name.starts_with('.') && !name.chars().any(char::is_control))
        .then_some(name)
}

#[cfg(test)]
mod tests {
    use super::super::project;
    use super::super::repo::tests::committed;
    use super::super::repo::{self, Task};
    use super::*;

    fn set(root: &Path, key: &str, value: &str) {
        let done = git(root).args(["config", key, value]).status().unwrap();
        assert!(done.success(), "{key}");
    }

    /// A program that leaves a file behind, and where that is. Git starts it with a shell.
    fn marker(root: &Path, name: &str) -> (String, PathBuf) {
        let file = root.with_extension(name);
        let _ = std::fs::remove_file(&file);
        let path = file.to_string_lossy().replace('\\', "/");
        (format!("touch '{path}'; cat"), file)
    }

    /// Everything Halo does with a folder without being asked.
    fn look_around(root: &Path) {
        let _ = repo::branch(root, Duration::from_secs(5));
        let _ = project::list(root);
        let mut entries = project::read_folder(root).unwrap();
        project::mark_ignored(root, &mut entries);
    }

    #[test]
    fn an_ordinary_repository_is_read() {
        let p = committed("trust-plain");
        set(&p.0, "remote.origin.url", "https://example.com/a.git");
        set(&p.0, "branch.trunk.vscode-merge-base", "origin/trunk");
        set(&p.0, "lfs.repositoryformatversion", "0");
        assert!(may_read(&p.0));
        // The second time from memory, and again after a change.
        assert!(may_read(&p.0));
        set(&p.0, "filter.x.clean", "cat");
        assert!(!may_read(&p.0));
        assert_eq!(branch_name(&p.0).as_deref(), Some("trunk"));
    }

    #[test]
    fn only_settings_known_to_be_harmless_count_as_harmless() {
        for (key, value) in [
            ("filter.x.clean", "cat"),
            ("lfs.extension.x.clean", "cat"),
            ("lfs.customtransfer.x.path", "cat"),
            ("core.sshcommand", "x"),
            ("core.worktree", "//host/share"),
            ("core.worktree", "/else"),
            ("core.hookspath", "//host/share"),
            ("core.excludesfile", "x"),
            ("core.attributesfile", "x"),
            ("core.gitproxy", "x"),
            ("remote.origin.uploadpack", "x"),
            ("include.path", "x"),
            ("includeif.gitdir:/.path", "x"),
            ("submodule.x.update", "!x"),
            ("diff.external", "x"),
            ("diff.x.textconv", "x"),
            ("merge.x.driver", "x"),
            ("credential.helper", "!x"),
            ("gc.recentobjectshook", "x"),
            ("protocol.ext.allow", "always"),
            ("alias.status", "!x"),
            ("extensions.refstorage", "files:////host/share"),
            ("extensions.refstorage", "files:C:/else"),
            ("nonsense", ""),
        ] {
            assert!(!harmless(key, value), "{key}");
        }
        for (key, value) in [
            ("core.bare", "false"),
            ("core.worktree", "../../../lib"),
            ("core.hookspath", ".husky/_"),
            ("submodule.active", "."),
            ("extensions.refstorage", "reftable"),
            ("maintenance.strategy", "incremental"),
            ("lfs.https://example.com/a.git/info/lfs.access", "basic"),
            ("branch.a.b.c.merge", "refs/heads/a.b.c"),
        ] {
            assert!(harmless(key, value), "{key}");
        }
    }

    #[test]
    fn settings_that_cannot_be_read_are_not_trusted() {
        for (settings, harmless) in [
            (&b""[..], true),
            (b"[core]\n\tbare = false\n", true),
            (b"[broken", false),
            (b"[include]\n\tpath = x\n", false),
            (b"[FILTER \"x\"] clean = cat\n", false),
            (b"[x]\n\ty = \xff\xfe\n", false),
        ] {
            assert_eq!(harmless_settings(settings), Some(harmless));
        }
    }

    #[test]
    fn a_missing_object_does_not_start_what_the_repository_names() {
        let p = committed("trust-lazy");
        let (program, mark) = marker(&p.0, "lazy");
        let tree = git(&p.0)
            .args(["rev-parse", "HEAD^{tree}"])
            .output()
            .unwrap();
        let tree = String::from_utf8(tree.stdout).unwrap();
        let (a, b) = tree.trim().split_at(2);
        let object = p.0.join(".git/objects").join(a).join(b);
        // Git makes its objects read only.
        let mut rights = std::fs::metadata(&object).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        rights.set_readonly(false);
        std::fs::set_permissions(&object, rights).unwrap();
        std::fs::remove_file(object).unwrap();
        set(&p.0, "extensions.partialClone", "origin");
        set(&p.0, "remote.origin.promisor", "true");
        set(&p.0, "remote.origin.url", ".");
        // Without the program there is nothing to run, so it may be read.
        assert!(!look(&p.0).programs);
        set(&p.0, "remote.origin.uploadpack", &program);
        look_around(&p.0);
        assert!(!mark.exists());
        assert!(!may_read(&p.0));
        // Not even when the user has it read.
        let _ = repo::status(&p.0);
        repo::log(&p.0);
        assert!(!mark.exists());
    }

    #[test]
    fn filters_run_only_when_asked_for_also_those_of_lfs() {
        let p = committed("trust-filter");
        let (program, mark) = marker(&p.0, "filter");
        std::fs::write(p.0.join(".gitattributes"), "* filter=x\n").unwrap();
        std::fs::write(p.0.join("README.md"), "changed\n").unwrap();
        set(&p.0, "filter.x.clean", &program);
        look_around(&p.0);
        assert!(!mark.exists());
        // This is what it would do.
        let _ = repo::diff(&p.0, &repo::status(&p.0).unwrap().changes[0]);
        let _ = repo::act(&p.0, &Task::Stage(vec!["README.md".into()]));
        assert!(mark.exists());
        std::fs::remove_file(mark).unwrap();
    }

    #[test]
    fn a_repository_in_a_repository_runs_nothing() {
        let p = committed("trust-nested");
        let inner = p.0.join("mod");
        std::fs::create_dir(&inner).unwrap();
        for args in [
            &["init", "-q", "-b", "trunk"][..],
            &["config", "user.name", "Sam"],
            &["config", "user.email", "sam@example.com"],
            &["config", "commit.gpgsign", "false"],
        ] {
            assert!(git(&inner).args(args).status().unwrap().success());
        }
        std::fs::write(inner.join("a"), "one\n").unwrap();
        repo::act(&inner, &Task::Stage(vec!["a".into()])).unwrap();
        repo::act(&inner, &Task::Commit("a".into())).unwrap();
        repo::act(&p.0, &Task::Stage(vec!["mod".into()])).unwrap();
        repo::act(&p.0, &Task::Commit("with mod".into())).unwrap();
        let (program, mark) = marker(&p.0, "nested");
        std::fs::write(inner.join(".gitattributes"), "* filter=x\n").unwrap();
        std::fs::write(inner.join("a"), "two\n").unwrap();
        set(&inner, "filter.x.clean", &program);
        assert!(may_read(&p.0));
        look_around(&p.0);
        let _ = repo::status(&p.0);
        let change = repo::Change {
            part: repo::Part::Unstaged,
            kind: 'M',
            path: "mod".into(),
            from: None,
        };
        let _ = repo::diff(&p.0, &change);
        assert!(!mark.exists());
    }

    #[test]
    fn a_folder_that_looks_like_a_repository_is_only_a_folder() {
        let p = committed("trust-bare");
        let data = p.0.join("data");
        let made = git(&p.0).args(["init", "-q", "--bare"]).arg(&data).status();
        assert!(made.unwrap().success());
        let asked = git(&data).args(["rev-parse", "--git-dir"]).output();
        assert!(!asked.unwrap().status.success());
        assert_eq!(root(&data), Some(p.0.clone()));
        look_around(&data);
    }

    /// Settings that run `program` on every file.
    fn filter(program: &str) -> String {
        format!("[filter \"x\"]\n\tclean = \"{program}\"\n")
    }

    fn append(file: &Path, text: &str) {
        let mut file = std::fs::File::options().append(true).open(file).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    /// A repository with a file to run a filter on.
    fn with_changes(name: &str) -> Sample {
        let p = committed(name);
        std::fs::write(p.0.join(".gitattributes"), "* filter=x\n").unwrap();
        // As long as before, or git would know without looking inside.
        let file = p.0.join("README.md");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(file, text.to_uppercase()).unwrap();
        p
    }

    #[test]
    fn a_shared_folder_that_only_git_would_use_is_noticed() {
        let p = with_changes("trust-shared");
        let (program, mark) = marker(&p.0, "shared");
        let own = p.0.join(".git");
        let shared = own.join("shared");
        std::fs::create_dir(&shared).unwrap();
        for name in ["objects", "refs"] {
            std::fs::rename(own.join(name), shared.join(name)).unwrap();
            std::fs::create_dir(own.join(name)).unwrap();
        }
        std::fs::copy(own.join("config"), shared.join("config")).unwrap();
        append(&shared.join("config"), &filter(&program));
        std::fs::write(own.join("commondir"), "shared\n").unwrap();
        look_around(&p.0);
        assert!(!mark.exists() && !may_read(&p.0));
        // This is what it would do.
        let _ = repo::status(&p.0);
        assert!(mark.exists());
        std::fs::remove_file(mark).unwrap();
    }

    #[test]
    fn a_space_in_front_of_a_folder_is_part_of_its_name() {
        let p = with_changes("trust-space");
        let (program, mark) = marker(&p.0, "space");
        let own = p.0.join(" own");
        std::fs::rename(p.0.join(".git"), &own).unwrap();
        std::fs::create_dir(p.0.join("own")).unwrap();
        std::fs::copy(own.join("config"), p.0.join("own/config")).unwrap();
        append(&own.join("config"), &filter(&program));
        for (text, at) in [
            ("gitdir: \town", None),
            ("gitdir:own", None),
            ("gitdir: own ", None),
            ("gitdir:  own\n", Some(vec![own])),
        ] {
            std::fs::write(p.0.join(".git"), text).unwrap();
            assert_eq!(own_folders(&p.0), at, "{text}");
            look_around(&p.0);
            assert!(!mark.exists() && !may_read(&p.0), "{text}");
        }
        // This is what it would do.
        let _ = repo::status(&p.0);
        assert!(mark.exists());
        std::fs::remove_file(mark).unwrap();
    }

    #[test]
    fn a_broken_repository_does_not_lead_git_to_the_one_around_it() {
        let p = with_changes("trust-broken");
        let (program, mark) = marker(&p.0, "broken");
        append(&p.0.join(".git/config"), &filter(&program));
        let inner = p.0.join("inner");
        std::fs::create_dir_all(inner.join(".git")).unwrap();
        std::fs::write(inner.join(".git/config"), "").unwrap();
        assert_eq!(root(&inner), Some(inner.clone()));
        look_around(&inner);
        assert!(!mark.exists() && !may_read(&inner));
        // Git itself doesn't go up either.
        assert!(repo::status(&inner).is_err() && !mark.exists());
        // And a link that leads nowhere is no reason to.
        std::fs::remove_dir_all(inner.join(".git")).unwrap();
        std::fs::write(inner.join(".git"), "gitdir: nowhere\n").unwrap();
        look_around(&inner);
        assert!(!mark.exists());
        // This is what it would do.
        std::fs::remove_file(inner.join(".git")).unwrap();
        std::fs::create_dir(inner.join(".git")).unwrap();
        let mut c = git(&inner);
        c.env_remove("GIT_CEILING_DIRECTORIES").arg("status");
        assert!(c.status().unwrap().success() && mark.exists());
        std::fs::remove_file(mark).unwrap();
    }

    #[test]
    fn a_folder_around_the_project_is_not_the_project() {
        let p = committed("trust-around");
        let inner = p.0.join("src/inner");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::rename(p.0.join(".git"), inner.join(".git")).unwrap();
        assert!(may_read(&inner));
        set(&inner, "core.worktree", "../../..");
        assert!(!may_read(&inner));
    }

    #[test]
    fn objects_and_worktrees_on_another_computer_are_noticed() {
        let p = committed("trust-borrow");
        let list = p.0.join(".git/objects/info/alternates");
        std::fs::create_dir_all(p.0.join(".git/objects/info")).unwrap();
        for (text, fine) in [
            ("//host.invalid/x\n", false),
            ("# from\n//host.invalid/x", false),
            (" //host.invalid/x\n", false),
            ("\"//host.invalid/x\"\n", false),
            ("../more/a/../../more\n", true),
            // One that borrows for ever.
            ("../objects\n", false),
        ] {
            std::fs::write(&list, text).unwrap();
            assert_eq!(may_read(&p.0), fine, "{text}");
        }
        // From another computer by way of this one.
        let more = p.0.join(".git/more/info");
        std::fs::create_dir_all(&more).unwrap();
        std::fs::write(&list, "../more\n").unwrap();
        assert!(may_read(&p.0));
        std::fs::write(more.join("alternates"), "//host.invalid/x\n").unwrap();
        assert!(!may_read(&p.0));
        std::fs::remove_file(list).unwrap();
        assert!(may_read(&p.0));
        let place = p.0.join(".git/worktrees/a");
        std::fs::create_dir_all(&place).unwrap();
        std::fs::write(place.join("gitdir"), "//host.invalid/x/.git\n").unwrap();
        assert!(!may_read(&p.0));
    }

    #[test]
    fn a_submodule_on_another_computer_is_noticed() {
        let p = committed("trust-module");
        let id = "1".repeat(40);
        let entry = format!("160000,{id},src/mod");
        let add = ["update-index", "--add", "--cacheinfo", &entry];
        let mut c = git(&p.0);
        c.env_remove("GIT_OPTIONAL_LOCKS");
        assert!(c.args(add).status().unwrap().success());
        let module = p.0.join("src/mod");
        assert!(may_read(&p.0), "it isn't there");
        std::fs::create_dir_all(&module).unwrap();
        assert!(may_read(&p.0), "it is empty");
        let own = p.0.join(".git/modules/mod");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("config"), "[core]\n\tbare = false\n").unwrap();
        let text = "gitdir: ../../.git/modules/mod\n";
        std::fs::write(module.join(".git"), text).unwrap();
        assert!(may_read(&p.0));
        let away = "[extensions]\n\trefStorage = files:////host.invalid/x\n";
        std::fs::write(own.join("config"), away).unwrap();
        assert!(!may_read(&p.0));
        std::fs::write(module.join(".git"), "gitdir: //host.invalid/x\n").unwrap();
        assert!(!may_read(&p.0));
    }

    #[test]
    fn hooks_are_told_about() {
        let p = committed("trust-hooks");
        // The sample project names the usual folder itself.
        let unset = ["config", "--unset", "core.hooksPath"];
        assert!(git(&p.0).args(unset).status().unwrap().success());
        let hooks = p.0.join(".git/hooks");
        let _ = std::fs::create_dir(&hooks);
        std::fs::write(hooks.join("pre-commit.sample"), "").unwrap();
        assert!(!look(&p.0).hooks);
        std::fs::write(hooks.join("post-checkout"), "").unwrap();
        assert!(look(&p.0).hooks && !look(&p.0).programs);
        assert!(repo::plan_worktree(&p.0, "a").unwrap().own_programs);
    }

    #[test]
    fn staging_runs_no_hooks() {
        let p = committed("trust-stage");
        let (program, mark) = marker(&p.0, "stage");
        // The sample project names this folder itself.
        let hook = p.0.join(".git/hooks/post-index-change");
        std::fs::create_dir_all(p.0.join(".git/hooks")).unwrap();
        std::fs::write(&hook, format!("#!/bin/sh\n{program} </dev/null\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(p.0.join("README.md"), "changed\n").unwrap();
        let paths = vec!["README.md".to_string()];
        repo::act(&p.0, &Task::Stage(paths.clone())).unwrap();
        repo::act(&p.0, &Task::Unstage(paths)).unwrap();
        assert!(!mark.exists());
        // This is what it would do.
        let mut c = git(&p.0);
        c.env_remove("GIT_OPTIONAL_LOCKS").args(["add", "-A"]);
        assert!(c.status().unwrap().success() && mark.exists());
        std::fs::remove_file(mark).unwrap();
    }

    #[test]
    fn git_is_not_sent_to_another_computer() {
        let p = Sample::new("trust-away");
        for to in ["//host.invalid/x", r"\\host.invalid\x"] {
            std::fs::write(p.0.join(".git"), format!("gitdir: {to}\n")).unwrap();
            assert_eq!(own_folders(&p.0), None);
            assert_eq!(look(&p.0), UNKNOWN);
            assert_eq!(repo::branch(&p.0, Duration::from_secs(5)), None);
        }
        std::fs::create_dir(p.0.join("own")).unwrap();
        std::fs::write(p.0.join(".git"), "gitdir: own\n").unwrap();
        std::fs::write(p.0.join("own/HEAD"), "ref: refs/heads/a/b\n").unwrap();
        assert_eq!(branch_name(&p.0).as_deref(), Some("a/b"));
        std::fs::write(p.0.join("own/commondir"), "//host.invalid/x\n").unwrap();
        assert_eq!(own_folders(&p.0), None);
    }

    #[test]
    fn files_outside_the_repository_are_noticed() {
        let p = committed("trust-index");
        assert!(may_read(&p.0));
        let index = p.0.join(".git/index");
        let mut bytes = std::fs::read(&index).unwrap();
        let name = b"README.md";
        let at = bytes.windows(name.len()).position(|w| w == name).unwrap();
        bytes[at..at + 2].copy_from_slice(b"//");
        std::fs::write(&index, bytes).unwrap();
        assert!(!may_read(&p.0));
        for bad in ["", "/a", "../a", "a/../../b", "//host/a"] {
            assert!(!is_inside(bad), "{bad}");
        }
        assert!(is_inside("src/a b.rs"));
        if cfg!(windows) {
            assert!(!is_inside("C:/a") && !is_inside(r"\\host\a"));
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_repository_out_of_a_downloaded_archive_is_not_trusted() {
        let p = committed("trust-zone");
        let mark = p.0.join(".git/config:Zone.Identifier");
        std::fs::write(&mark, "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        assert!(!may_read(&p.0));
        std::fs::write(&mark, "[ZoneTransfer]\r\nZoneId=0\r\n").unwrap();
        assert!(may_read(&p.0));
    }

    use super::super::project::tests::Sample;
}
