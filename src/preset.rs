//! Workspace presets: the panes of a workspace, how they are laid out, where they start and what
//! runs in them. Each is a small file of its own, meant to be read and changed by hand:
//!
//! ```text
//! name = "web"
//! folder = "C:/code/web"
//! auto = true
//! layout = "1 60% | (2 / 3)"
//!
//! [1]
//! run = "npm run dev"
//!
//! [3]
//! show = "git"
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::block::note::safe_name;
use crate::block::paths::clean;
use crate::config::{Line, Value, parse_value, quoted};
use crate::tiling::{MAX_RATIO, MIN_RATIO, Number, Shape, SplitDir};

/// Panes of a preset. A file that asks for more is refused.
const PANES_MAX: u64 = 32;
/// Letters of a preset's name.
pub const NAME_MAX: usize = 40;

#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: String,
    /// Where it opens. Empty for the folder the user is in.
    pub folder: String,
    /// A new workspace in its folder is made from it.
    pub auto: bool,
    /// The leaves are the numbers of the panes, from 1.
    pub layout: Shape<Number>,
    /// The panes that are more than a shell in the preset's folder, by number.
    pub panes: BTreeMap<Number, PresetPane>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PresetPane {
    pub name: String,
    /// Where it starts, seen from the preset's folder.
    pub folder: String,
    /// The command it starts with.
    pub run: String,
    /// The kind of block it shows instead of a shell.
    pub show: String,
    /// The file or folder that block shows, seen from the preset's folder.
    pub path: String,
}

/// A preset's file, and what is in it or what is wrong with it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub file: PathBuf,
    pub preset: Result<Preset, String>,
}

impl Preset {
    /// The panes in reading order.
    pub fn numbers(&self) -> Vec<Number> {
        self.layout.leaves()
    }

    pub fn pane(&self, number: Number) -> PresetPane {
        self.panes.get(&number).cloned().unwrap_or_default()
    }

    /// What it starts, for a list.
    pub fn summary(&self) -> String {
        let all = self.numbers();
        let runs: Vec<String> = all
            .iter()
            .filter_map(|n| self.panes.get(n))
            .filter_map(|p| match (p.run.is_empty(), p.show.is_empty()) {
                (false, _) => Some(p.run.clone()),
                (true, false) => Some(p.show.clone()),
                _ => None,
            })
            .collect();
        let count = match all.len() {
            1 => "1 pane".to_string(),
            n => format!("{n} panes"),
        };
        if runs.is_empty() {
            count
        } else {
            format!("{count}: {}", runs.join(", "))
        }
    }

    /// Whether a new workspace in `folder` should be made from it.
    pub fn is_for(&self, folder: &str) -> bool {
        self.auto && !self.folder.trim().is_empty() && same_folder(&self.folder, folder)
    }

    pub fn to_text(&self) -> String {
        let mut out = String::from("# A workspace preset of Halo. Change it here or in Halo.\n\n");
        let mut pair = |key: &str, value: String, about: &str| {
            out.push_str(&format!("# {about}\n{key} = {value}\n"));
        };
        pair("name", quoted(&self.name), "Opens it: halo preset NAME");
        pair(
            "folder",
            quoted(&self.folder),
            "Where it opens. Empty for the folder you are in",
        );
        pair(
            "auto",
            self.auto.to_string(),
            "Whether a new workspace in that folder is made from it",
        );
        pair(
            "layout",
            quoted(&layout_text(&self.layout)),
            "The panes: `1 | 2` side by side, `1 / 2` one above the other, `1 60% | 2` by share",
        );
        for n in self.numbers() {
            let Some(p) = self.panes.get(&n).filter(|p| **p != PresetPane::default()) else {
                continue;
            };
            out.push_str(&format!("\n[{n}]\n"));
            for (key, value) in [
                ("name", &p.name),
                ("folder", &p.folder),
                ("run", &p.run),
                ("show", &p.show),
                ("path", &p.path),
            ] {
                if !value.is_empty() {
                    out.push_str(&format!("{key} = {}\n", quoted(value)));
                }
            }
        }
        out
    }

    pub fn from_text(text: &str) -> Result<Preset, String> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut preset = Preset {
            name: String::new(),
            folder: String::new(),
            auto: false,
            layout: Shape::Leaf(Number(1)),
            panes: BTreeMap::new(),
        };
        let mut pane = None;
        for (i, raw) in text.lines().enumerate() {
            let at = |why: String| format!("line {}: {why}", i + 1);
            match Line::read(raw) {
                Line::Empty => {}
                Line::Bad(why) => return Err(at(why)),
                Line::Table(name) => {
                    let n = name
                        .parse()
                        .map(Number)
                        .map_err(|_| at(format!("`[{name}]` isn't the number of a pane")))?;
                    if preset.panes.insert(n, PresetPane::default()).is_some() {
                        return Err(at(format!("pane {n} is there twice")));
                    }
                    pane = Some(n);
                }
                Line::Pair { key, value } => {
                    let value = parse_value(&raw[value]).map_err(at)?;
                    let of = pane.and_then(|n| preset.panes.get_mut(&n));
                    let text = match (value, of.is_none() && key == "auto") {
                        (Value::Bool(on), true) => {
                            preset.auto = on;
                            continue;
                        }
                        (Value::Str(text), false) => text,
                        (_, true) => return Err(at("`auto` is true or false".into())),
                        _ => return Err(at(format!("`{key}` needs a text in quotes"))),
                    };
                    // It is typed into a shell or shown on a line.
                    if text.contains(char::is_control) {
                        return Err(at(format!("`{key}` has a line break or control character")));
                    }
                    let place = match (of, key.as_str()) {
                        (None, "name") => &mut preset.name,
                        (None, "folder") => &mut preset.folder,
                        (None, "layout") => {
                            preset.layout = read_layout(&text).map_err(at)?;
                            continue;
                        }
                        (Some(p), "name") => &mut p.name,
                        (Some(p), "folder") => &mut p.folder,
                        (Some(p), "run") => &mut p.run,
                        (Some(p), "show") => &mut p.show,
                        (Some(p), "path") => &mut p.path,
                        _ => return Err(at(format!("no setting `{key}`"))),
                    };
                    *place = text.trim().to_string();
                }
            }
        }
        if preset.name.is_empty() {
            return Err("it has no name".into());
        }
        let numbers = preset.numbers();
        if let Some(n) = preset.panes.keys().find(|n| !numbers.contains(n)) {
            return Err(format!("pane {n} isn't in the layout"));
        }
        for p in preset.panes.values() {
            if !p.show.is_empty() && !crate::block::KINDS.contains(&p.show.as_str()) {
                return Err(format!("there is nothing called `{}` to show", p.show));
            }
        }
        Ok(preset)
    }
}

/// The folder of the presets, for a session file.
pub fn folder(session: &Path) -> PathBuf {
    session.with_file_name("presets")
}

/// Every preset in `folder`, by name.
pub fn list(folder: &Path) -> Vec<Entry> {
    let Ok(files) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut out: Vec<Entry> = files
        .flatten()
        .map(|f| f.path())
        .filter(|p| {
            p.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
        })
        .map(|file| Entry {
            preset: std::fs::read_to_string(&file)
                .map_err(|e| e.to_string())
                .and_then(|text| Preset::from_text(&text)),
            file,
        })
        .collect();
    out.sort_by_key(|e| e.name().to_lowercase());
    out
}

impl Entry {
    pub fn name(&self) -> String {
        match &self.preset {
            Ok(p) => p.name.clone(),
            Err(_) => (self.file.file_stem())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }

    pub fn is(&self, name: &str) -> bool {
        self.name().to_lowercase() == name.trim().to_lowercase()
    }
}

/// The file for a new preset, beside the ones there are.
pub fn new_file(folder: &Path, name: &str, there: &[Entry]) -> PathBuf {
    let name = safe_name(name, "preset");
    let taken = |file: &PathBuf| {
        there.iter().any(|e| {
            e.file.file_name().map(|n| n.to_ascii_lowercase())
                == file.file_name().map(|n| n.to_ascii_lowercase())
        })
    };
    let numbered = |n: u32| match n {
        1 => folder.join(format!("{name}.toml")),
        n => folder.join(format!("{name}-{n}.toml")),
    };
    (1..)
        .map(numbered)
        .find(|f| !taken(f))
        .unwrap_or_else(|| folder.join("preset.toml"))
}

// ── Folders ─────────────────────────────────────────────────────────────────

/// A folder as the user or a file gives it, seen from `base`. `~` is the home folder.
pub fn seen_from(base: &Path, folder: &str) -> PathBuf {
    let folder = folder.trim();
    if let Some(rest) = folder.strip_prefix('~')
        && (rest.is_empty() || rest.starts_with(['/', '\\']))
        && let Some(home) = crate::block::paths::home()
    {
        return clean(&home.join(rest.trim_start_matches(['/', '\\'])));
    }
    clean(&base.join(folder))
}

/// Whether two folders are the same. The disk isn't asked.
pub fn same_folder(a: &str, b: &str) -> bool {
    let plain = |f: &str| {
        let path = seen_from(Path::new(""), f).to_string_lossy().into_owned();
        if cfg!(windows) {
            path.to_lowercase()
        } else {
            path
        }
    };
    plain(a) == plain(b)
}

/// `path` as a file writes it: seen from `base` when it is in there, and with `/`.
pub fn written(path: &Path, base: &Path) -> String {
    let path = clean(path);
    let short = path.strip_prefix(clean(base)).unwrap_or(&path);
    let text = short.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

// ── The layout ──────────────────────────────────────────────────────────────

fn sign(dir: SplitDir) -> char {
    match dir {
        SplitDir::Right => '|',
        SplitDir::Down => '/',
    }
}

/// What lies along `dir`, with the share of the whole each takes.
fn along<'a>(
    shape: &'a Shape<Number>,
    dir: SplitDir,
    share: f32,
    out: &mut Vec<(&'a Shape<Number>, f32)>,
) {
    match shape {
        Shape::Split {
            dir: d,
            ratio,
            first,
            second,
        } if *d == dir => {
            along(first, dir, share * ratio, out);
            along(second, dir, share * (1.0 - ratio), out);
        }
        shape => out.push((shape, share)),
    }
}

/// `1 60% | (2 / 3)`.
pub fn layout_text(shape: &Shape<Number>) -> String {
    let Shape::Split { dir, .. } = shape else {
        return match shape {
            Shape::Leaf(n) => n.to_string(),
            Shape::Split { .. } => String::new(),
        };
    };
    let mut parts = Vec::new();
    along(shape, *dir, 1.0, &mut parts);
    let even = 1.0 / parts.len() as f32;
    let same = parts.iter().all(|(_, s)| (s - even).abs() < 0.01);
    let last = parts.len() - 1;
    let parts: Vec<String> = parts
        .iter()
        .enumerate()
        .map(|(i, (part, share))| {
            let text = match part {
                Shape::Leaf(n) => n.to_string(),
                part => format!("({})", layout_text(part)),
            };
            // The last one takes what is left.
            if same || i == last {
                text
            } else {
                format!("{text} {}%", (share * 100.0).round().max(1.0))
            }
        })
        .collect();
    parts.join(&format!(" {} ", sign(*dir)))
}

/// Read what [`layout_text`] writes.
pub fn read_layout(text: &str) -> Result<Shape<Number>, String> {
    let mut chars = text.chars().peekable();
    let shape = read_group(&mut chars, 0)?;
    if chars.next().is_some() {
        return Err("the layout has a `)` too many".into());
    }
    let mut leaves = shape.leaves();
    let count = leaves.len();
    leaves.sort_unstable();
    leaves.dedup();
    if leaves.len() != count {
        return Err("the layout has a pane twice".into());
    }
    if count as u64 > PANES_MAX {
        return Err(format!("a preset has at most {PANES_MAX} panes"));
    }
    Ok(shape)
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

fn skip_space(chars: &mut Chars) {
    while chars.next_if(|c| c.is_whitespace()).is_some() {}
}

fn read_number(chars: &mut Chars) -> Option<u64> {
    let mut digits = String::new();
    while let Some(c) = chars.next_if(char::is_ascii_digit) {
        digits.push(c);
    }
    digits.parse().ok()
}

fn read_group(chars: &mut Chars, depth: usize) -> Result<Shape<Number>, String> {
    if depth > PANES_MAX as usize {
        return Err("the layout goes too deep".into());
    }
    let mut parts: Vec<(Shape<Number>, Option<f32>)> = Vec::new();
    let mut dir = None;
    loop {
        skip_space(chars);
        let part = if chars.next_if_eq(&'(').is_some() {
            let inner = read_group(chars, depth + 1)?;
            if chars.next() != Some(')') {
                return Err("the layout lacks a `)`".into());
            }
            inner
        } else {
            match read_number(chars).filter(|n| *n > 0) {
                Some(n) => Shape::Leaf(Number(n)),
                None => return Err("the layout lacks the number of a pane".into()),
            }
        };
        skip_space(chars);
        let share = match read_number(chars) {
            Some(n) if chars.next_if_eq(&'%').is_some() && (1..100).contains(&n) => {
                Some(n as f32 / 100.0)
            }
            Some(_) => return Err("a share in the layout is written `60%`".into()),
            None => None,
        };
        parts.push((part, share));
        skip_space(chars);
        let next = match chars.peek() {
            Some('|') => SplitDir::Right,
            Some('/') => SplitDir::Down,
            Some(')') | None => break,
            Some(c) => return Err(format!("the layout has `{c}` where `|` or `/` goes")),
        };
        chars.next();
        if dir.is_some_and(|d| d != next) {
            return Err("put `(` and `)` around panes when `|` and `/` are mixed".into());
        }
        dir = Some(next);
    }
    Ok(join(parts, dir.unwrap_or(SplitDir::Right)))
}

/// Panes along `dir`. Those without a share get as much of what is left as each other.
fn join(parts: Vec<(Shape<Number>, Option<f32>)>, dir: SplitDir) -> Shape<Number> {
    let given: f32 = parts.iter().filter_map(|p| p.1).sum();
    let open = parts.iter().filter(|p| p.1.is_none()).count();
    let rest = (1.0 - given).max(0.05 * open as f32) / open.max(1) as f32;
    let mut whole = 0.0;
    let mut out: Option<Shape<Number>> = None;
    for (shape, share) in parts.into_iter().rev() {
        let share = share.unwrap_or(rest);
        whole += share;
        out = Some(match out {
            None => shape,
            Some(second) => Shape::Split {
                dir,
                ratio: (share / whole).clamp(MIN_RATIO, MAX_RATIO),
                first: Box::new(shape),
                second: Box::new(second),
            },
        });
    }
    out.unwrap_or(Shape::Leaf(Number(1)))
}

/// `shape` with every leaf that `number` has no number for left out.
pub fn renumbered<P: Copy>(
    shape: &Shape<P>,
    number: &impl Fn(P) -> Option<Number>,
) -> Option<Shape<Number>> {
    match shape {
        Shape::Leaf(id) => number(*id).map(Shape::Leaf),
        Shape::Split {
            dir,
            ratio,
            first,
            second,
        } => match (renumbered(first, number), renumbered(second, number)) {
            (Some(first), Some(second)) => Some(Shape::Split {
                dir: *dir,
                ratio: *ratio,
                first: Box::new(first),
                second: Box::new(second),
            }),
            (one, other) => one.or(other),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Preset, String> {
        Preset::from_text(text)
    }

    #[test]
    fn layouts_are_written_as_they_are_read() {
        for text in [
            "1",
            "1 | 2",
            "1 / 2 / 3",
            "1 60% | (2 / 3)",
            "(1 / 2) 25% | 3 50% | (4 70% / 5)",
        ] {
            assert_eq!(layout_text(&read_layout(text).unwrap()), text);
        }
        // Three columns, whichever way they were split.
        let columns = |text: &str| layout_text(&read_layout(text).unwrap());
        assert_eq!(columns("(1 | 2) 67% | 3"), "1 | 2 | 3");
        assert_eq!(columns("1 20% | 2 | 3"), "1 20% | 2 40% | 3");
        for (bad, why) in [
            ("", "lacks the number"),
            ("1 |", "lacks the number"),
            ("0", "lacks the number"),
            ("1 | 1", "twice"),
            ("1 | 2 / 3", "around panes"),
            ("(1 | 2", "lacks a `)`"),
            ("1)", "too many"),
            ("1 2", "`60%`"),
            ("1 100% | 2", "`60%`"),
            ("1 + 2", "`+`"),
        ] {
            let e = read_layout(bad).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
        let many: Vec<String> = (1..=33).map(|n| n.to_string()).collect();
        assert!(read_layout(&many.join(" | ")).is_err());
        assert!(read_layout(&"(".repeat(5000)).is_err());
    }

    #[test]
    fn a_preset_is_written_and_read() {
        let mut p = read("name = \"web\"").unwrap();
        assert_eq!((p.numbers(), p.auto), (vec![Number(1)], false));
        assert_eq!(p.summary(), "1 pane");
        p.folder = "C:/code/my \"web\"".into();
        p.auto = true;
        p.layout = read_layout("1 60% | (2 / 3)").unwrap();
        p.panes.insert(
            Number(1),
            PresetPane {
                name: "server".into(),
                run: "npm run dev -- --port \"80\"".into(),
                folder: "api".into(),
                ..PresetPane::default()
            },
        );
        p.panes.insert(
            Number(3),
            PresetPane {
                show: "viewer".into(),
                path: "README.md".into(),
                ..PresetPane::default()
            },
        );
        assert_eq!(read(&p.to_text()).unwrap(), p);
        assert_eq!(p.summary(), "3 panes: npm run dev -- --port \"80\", viewer");
    }

    #[test]
    fn what_is_wrong_with_a_file_is_said() {
        for (text, why) in [
            ("folder = \"x\"", "no name"),
            ("name = 3", "line 1: `name` needs a text"),
            ("name = \"a\"\nauto = \"yes\"", "line 2: `auto`"),
            ("name = \"a\"\ncolor = \"red\"", "no setting `color`"),
            (
                "name = \"a\"\n[2]\nrun = \"x\"",
                "pane 2 isn't in the layout",
            ),
            ("name = \"a\"\n[one]", "isn't the number of a pane"),
            ("name = \"a\"\n[1]\n[1]", "twice"),
            ("name = \"a\"\n[1]\nshow = \"tv\"", "nothing called `tv`"),
            // One line is one command.
            ("name = \"a\"\n[1]\nrun = \"x\\nrm y\"", "line break"),
        ] {
            let e = read(text).unwrap_err();
            assert!(e.contains(why), "{text}: {e}");
        }
    }

    #[test]
    fn folders_are_compared_and_written_short() {
        let mut p = read("name = \"a\"\nauto = true").unwrap();
        assert!(!p.is_for(""));
        let here = std::env::current_dir().unwrap();
        p.folder = written(&here, Path::new(""));
        assert!(p.is_for(&here.to_string_lossy()));
        assert!(p.is_for(&here.join("x").join("..").to_string_lossy()));
        assert!(!p.is_for(&here.join("src").to_string_lossy()));
        p.auto = false;
        assert!(!p.is_for(&here.to_string_lossy()));
        assert_eq!(written(&here.join("src").join("ui"), &here), "src/ui");
        assert_eq!(written(&here, &here), "");
        assert_eq!(seen_from(&here, "src/ui"), here.join("src").join("ui"));
        assert_eq!(seen_from(&here, ""), here);
        assert_eq!(
            seen_from(&here, "~/x"),
            crate::block::paths::home().unwrap().join("x")
        );
    }

    #[test]
    fn files_get_names_of_their_own() {
        let folder = Path::new("p");
        let first = new_file(folder, "My web/app", &[]);
        assert_eq!(first, folder.join("My-web-app.toml"));
        let there = [Entry {
            file: folder.join("my-web-app.toml"),
            preset: Err("x".into()),
        }];
        assert_eq!(
            new_file(folder, "My web/app", &there),
            folder.join("My-web-app-2.toml")
        );
        assert_eq!(there[0].name(), "my-web-app");
    }

    #[test]
    fn panes_can_be_left_out_of_a_layout() {
        let shape = read_layout("5 | (6 / 7)").unwrap();
        let keep = |Number(id)| match id {
            5 => Some(Number(1)),
            7 => Some(Number(2)),
            _ => None,
        };
        let left = renumbered(&shape, &keep).unwrap();
        assert_eq!(layout_text(&left), "1 | 2");
        assert_eq!(renumbered(&shape, &|_| None), None);
    }
}
