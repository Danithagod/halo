//! What the directory explorer does on the disk. All of it can take a while, so it runs on
//! [`crate::block::Work`]'s threads. Nothing here ever writes over a file that exists.

use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use crate::block::paths::leads_away;
use crate::session::may_change;

/// Entries read of one folder.
pub const ENTRIES_MAX: usize = 100_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub name: String,
    pub folder: bool,
    /// Leads somewhere else.
    pub link: bool,
    pub hidden: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// A folder worth a shortcut.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub name: String,
    pub path: PathBuf,
    pub drive: bool,
}

/// What came of a change.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Done {
    /// The names to select afterwards.
    pub made: Vec<String>,
    pub say: String,
}

#[cfg(windows)]
fn hidden(_: &str, meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 2;
    meta.file_attributes() & HIDDEN != 0
}

#[cfg(not(windows))]
fn hidden(name: &str, _: &fs::Metadata) -> bool {
    name.starts_with('.')
}

pub fn read(folder: &Path) -> Result<Vec<Item>, String> {
    let entries = fs::read_dir(folder).map_err(|e| why(&e))?;
    let item = |entry: fs::DirEntry| {
        // Of the link itself, where there is one.
        let meta = entry.metadata().ok()?;
        let link = meta.file_type().is_symlink();
        // A link to another computer is shown, not followed.
        let near = link && !leads_away(&entry.path());
        let there = near.then(|| fs::metadata(entry.path()).ok()).flatten();
        let name = entry.file_name().to_string_lossy().into_owned();
        let hidden = hidden(&name, &meta);
        let meta = there.as_ref().unwrap_or(&meta);
        Some(Item {
            folder: meta.is_dir(),
            link,
            hidden,
            size: meta.len(),
            modified: meta.modified().ok(),
            name,
        })
    };
    Ok(entries
        .flatten()
        .filter_map(item)
        .take(ENTRIES_MAX)
        .collect())
}

/// What went wrong, in a few words.
fn why(e: &io::Error) -> String {
    match e.kind() {
        ErrorKind::PermissionDenied => "access is denied".into(),
        ErrorKind::NotFound => "it isn't there any more".into(),
        ErrorKind::AlreadyExists => "there is something with that name already".into(),
        ErrorKind::StorageFull => "the disk is full".into(),
        _ => e.to_string(),
    }
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Whether anything is there, a link that leads nowhere included.
fn there(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// Windows drops a dot or a space at the end of a name, and would take `a` for `a.`, which other
/// systems can make there.
fn exact(path: &Path) -> Result<(), String> {
    let name = name_of(path);
    if name.is_empty() {
        return Err(format!("{} is a whole drive", path.display()));
    }
    if cfg!(windows) && name.ends_with(['.', ' ']) {
        return Err(format!("{name:?} ends in a way Windows can't handle"));
    }
    Ok(())
}

/// Whether a file or folder can be called this.
pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("it needs a name".into());
    }
    let bad = |c: char| {
        matches!(c, '/' | '\\') || c.is_control() || (cfg!(windows) && r#"<>:"|?*"#.contains(c))
    };
    if let Some(c) = name.chars().find(|c| bad(*c)) {
        return Err(format!("a name can't have {c:?} in it"));
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_uppercase();
    let port = |p: &str| {
        let n = stem.strip_prefix(p).unwrap_or_default();
        n.len() == 1 && n.bytes().all(|b| b.is_ascii_digit())
    };
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL");
    let taken = cfg!(windows) && (device || port("COM") || port("LPT"));
    if taken || matches!(name, "." | "..") || (cfg!(windows) && name.ends_with(['.', ' '])) {
        return Err(format!("nothing can be called {name}"));
    }
    Ok(())
}

pub fn make(folder: &Path, name: &str, is_folder: bool) -> Result<Done, String> {
    check_name(name)?;
    may_change(folder)?;
    let path = folder.join(name);
    let made = if is_folder {
        fs::create_dir(&path)
    } else {
        let new = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path);
        new.map(drop)
    };
    made.map_err(|e| format!("{name}: {}", why(&e)))?;
    Ok(Done {
        made: vec![name.into()],
        say: format!("made {name}"),
    })
}

pub fn rename(path: &Path, name: &str) -> Result<Done, String> {
    check_name(name)?;
    may_change(path)?;
    exact(path)?;
    let old = name_of(path);
    let to = path.with_file_name(name);
    // Only in capitals it is the same file where the disk doesn't tell them apart.
    let same = old.to_lowercase() == name.to_lowercase()
        && fs::canonicalize(path).ok() == fs::canonicalize(&to).ok();
    if there(&to) && !same {
        return Err(format!("there is a {name} already"));
    }
    fs::rename(path, &to).map_err(|e| format!("{old}: {}", why(&e)))?;
    Ok(Done {
        made: vec![name.into()],
        say: format!("renamed {old} to {name}"),
    })
}

/// `name` or `name (2)`, whichever nothing in `folder` has yet.
fn free_name(folder: &Path, name: &str, is_folder: bool) -> String {
    if !there(&folder.join(name)) {
        return name.into();
    }
    // `a.tar.gz` stays one in all but its last ending. A name may start with a dot.
    let (stem, end) = match name.rfind('.').filter(|i| *i > 0 && !is_folder) {
        Some(i) => name.split_at(i),
        None => (name, ""),
    };
    (2..)
        .map(|n| format!("{stem} ({n}){end}"))
        .find(|n| !there(&folder.join(n)))
        .unwrap_or_default()
}

/// Folders in folders that are copied. Each takes some of the stack.
const DEPTH_MAX: usize = 256;

/// Copy a file or a folder with all that is in it to a place where nothing is. The links in it are
/// left out and counted: following one could copy a whole disk, never end, or put a file into the
/// copy that nobody meant to pass on.
fn copy_tree(from: &Path, to: &Path, depth: usize, left_out: &mut usize) -> io::Result<()> {
    let kind = from.symlink_metadata()?.file_type();
    if kind.is_symlink() && (depth > 0 || leads_away(from) || !from.is_file()) {
        *left_out += 1;
        return Ok(());
    }
    if depth > DEPTH_MAX {
        return Err(io::Error::other("its folders are nested too deep"));
    }
    if !kind.is_dir() {
        return fs::copy(from, to).map(drop);
    }
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        copy_tree(&entry.path(), &to, depth + 1, left_out)?;
    }
    Ok(())
}

/// [`copy_tree`] under a name that says it isn't whole, until it is.
fn copy_whole(from: &Path, to: &Path, left_out: &mut usize) -> io::Result<()> {
    let part = to.with_file_name(format!("{}.{}.part", name_of(to), std::process::id()));
    if there(&part) {
        return Err(ErrorKind::AlreadyExists.into());
    }
    let copied = copy_tree(from, &part, 0, left_out).and_then(|()| {
        if !there(&part) {
            return Ok(());
        }
        if there(to) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        fs::rename(&part, to)
    });
    if copied.is_err() {
        // Made just now, and only a part of what is still at `from`.
        let _ = match part.symlink_metadata() {
            Ok(m) if m.is_dir() => fs::remove_dir_all(&part),
            _ => fs::remove_file(&part),
        };
    }
    copied
}

/// Copy or move `paths` into `folder`. A copy gets a free name; a move stops at a name that is
/// taken.
pub fn put(paths: &[PathBuf], folder: &Path, moves: bool) -> Result<Done, String> {
    let mut done = Done::default();
    let mut left_out = 0;
    may_change(folder)?;
    for from in paths {
        may_change(from)?;
        let name = name_of(from);
        let fail = |e: &str| {
            let so_far = match done.made.len() {
                0 => String::new(),
                n => format!(" ({n} done before it)"),
            };
            format!("{name}: {e}{so_far}")
        };
        exact(from).map_err(|e| fail(&e))?;
        let meta = from.symlink_metadata().map_err(|e| fail(&why(&e)))?;
        if meta.is_dir() && inside(folder, from) {
            return Err(fail("a folder can't go into itself"));
        }
        if moves && from.parent().is_some_and(|p| same_place(p, folder)) {
            continue;
        }
        if moves {
            let to = folder.join(&name);
            if there(&to) {
                return Err(fail("there is something with that name already"));
            }
            match fs::rename(from, &to) {
                Err(e) if e.kind() == ErrorKind::CrossesDevices => {
                    let before = left_out;
                    copy_whole(from, &to, &mut left_out).map_err(|e| fail(&why(&e)))?;
                    // Only what arrived whole may go from where it was.
                    if left_out > before {
                        return Err(fail("copied, but it has links in it and stays here too"));
                    }
                    let gone = if meta.is_dir() {
                        fs::remove_dir_all(from)
                    } else {
                        fs::remove_file(from)
                    };
                    gone.map_err(|e| fail(&why(&e)))?;
                }
                moved => moved.map_err(|e| fail(&why(&e)))?,
            }
            done.made.push(name);
        } else {
            let free = free_name(folder, &name, meta.is_dir());
            let before = left_out;
            copy_whole(from, &folder.join(&free), &mut left_out).map_err(|e| fail(&why(&e)))?;
            if left_out == before || there(&folder.join(&free)) {
                done.made.push(free);
            }
        }
    }
    let how = if moves { "moved" } else { "copied" };
    done.say = format!("{how} {}", count(done.made.len()));
    if left_out > 0 {
        done.say += &format!(", without {left_out} links");
    }
    Ok(done)
}

pub fn count(n: usize) -> String {
    match n {
        1 => "1 item".into(),
        n => format!("{n} items"),
    }
}

fn same_place(a: &Path, b: &Path) -> bool {
    a == b || matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// Whether `folder` is `of` or somewhere in it.
fn inside(folder: &Path, of: &Path) -> bool {
    match (fs::canonicalize(folder), fs::canonicalize(of)) {
        (Ok(folder), Ok(of)) => folder.starts_with(of),
        _ => folder.starts_with(of),
    }
}

/// The program that moves files to the recycle bin. It reads the paths, each ended by a zero:
/// they are never part of a command.
#[cfg(windows)]
fn bin_command() -> Command {
    // The system asks by itself when a drive has no bin and the files would be gone for good.
    const SCRIPT: &str = "$ErrorActionPreference = 'Stop'; \
        Add-Type -AssemblyName Microsoft.VisualBasic; \
        $utf8 = New-Object Text.UTF8Encoding $false; \
        $in = New-Object IO.StreamReader ([Console]::OpenStandardInput()), $utf8; \
        $fs = [Microsoft.VisualBasic.FileIO.FileSystem]; \
        foreach ($p in $in.ReadToEnd().Split([char]0)) { \
            if ($p -eq '') { continue } \
            if ([IO.Directory]::Exists($p)) { \
                $fs::DeleteDirectory($p, 'AllDialogs', 'SendToRecycleBin', 'ThrowException') \
            } else { \
                $fs::DeleteFile($p, 'AllDialogs', 'SendToRecycleBin', 'ThrowException') \
            } \
        }";
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut c =
        Command::new(Path::new(&system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    c.args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT]);
    c
}

#[cfg(target_os = "macos")]
fn bin_command() -> Command {
    let mut c = Command::new("/bin/sh");
    let script = "xargs -0 /usr/bin/osascript -e 'on run argv' -e 'repeat with p in argv' \
        -e 'tell application \"Finder\" to delete (POSIX file (p as text) as alias)' \
        -e 'end repeat' -e 'end run'";
    c.args(["-c", script]);
    c
}

#[cfg(not(any(windows, target_os = "macos")))]
fn bin_command() -> Command {
    let mut c = Command::new("xargs");
    c.args(["-0", "gio", "trash", "--"]);
    c
}

/// Move `paths` to the recycle bin.
pub fn bin(paths: &[PathBuf]) -> Result<Done, String> {
    let mut input = Vec::new();
    for path in paths {
        may_change(path)?;
        exact(path)?;
        let path = path.to_str().ok_or("that name can't be given to the bin")?;
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    let mut command = bin_command();
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::app::hide_console(&mut command);
    let run = |mut c: Command| -> io::Result<()> {
        let mut child = c.spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(&input)?;
        }
        child.wait().map(drop)
    };
    run(command).map_err(|e| format!("the bin can't be reached: {}", why(&e)))?;
    // The disk says what happened.
    match paths.iter().filter(|p| there(p)).count() {
        0 => Ok(Done {
            made: Vec::new(),
            say: format!("{} in the recycle bin", count(paths.len())),
        }),
        left => Err(format!("{} not deleted", count(left))),
    }
}

/// The user's folders, and then the drives.
pub fn places() -> Vec<Place> {
    let Some(home) = crate::block::paths::home() else {
        return Vec::new();
    };
    let place = |name: &str, path: PathBuf| Place {
        name: name.into(),
        path,
        drive: false,
    };
    let own = ["Desktop", "Documents", "Downloads", "Pictures"];
    let own = own.iter().map(|n| place(n, home.join(n)));
    let own = own.filter(|p| p.path.is_dir()).collect::<Vec<_>>();
    std::iter::once(place("Home", home)).chain(own).collect()
}

/// The drives there are. One that sleeps or is far away can take seconds to answer.
pub fn drives() -> Vec<Place> {
    let drive = |name: String| Place {
        path: name.clone().into(),
        name,
        drive: true,
    };
    if cfg!(windows) {
        let all = (b'A'..=b'Z').map(|c| drive(format!("{}:\\", c as char)));
        all.filter(|d| d.path.is_dir()).collect()
    } else {
        vec![drive("/".into())]
    }
}

/// `1.2 MB`, in steps of 1024.
pub fn size_label(size: u64) -> String {
    let mut value = size as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB"] {
        if value < 1000.0 {
            break;
        }
        (value, unit) = (value / 1024.0, next);
    }
    if unit == "B" || value >= 10.0 {
        format!("{value:.0} {unit}")
    } else {
        format!("{value:.1} {unit}")
    }
}

/// `2026-12-22 09:05`, where the user is.
pub fn time_label(time: SystemTime) -> String {
    let ms = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).unwrap_or(0),
        Err(_) => return String::new(),
    };
    let t = rune::LocalTime::at(ms);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute
    )
}

pub fn is_picture(name: &str) -> bool {
    const ENDS: [&str; 11] = [
        "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "avif", "tif", "tiff", "svg",
    ];
    let end = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    end.is_some_and(|e| ENDS.contains(&e.as_str()))
}
