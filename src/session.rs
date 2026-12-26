//! Session persistence: workspace list, tile topologies (directions + ratios), active/zoomed
//! pane and per-pane working directories, saved to a small line-based text file.
//!
//! Format (`halo-session 1`):
//!
//! ```text
//! halo-session 1
//! active_ws 0
//! workspace "core" layout tiled active 3 zoomed 0
//! pane 3 "C:\\Users\\dev\\halo"
//! tree (split right 0.4000 (leaf 3) (split down 0.5000 (leaf 5) (leaf 7)))
//! ```
//!
//! A pane line may end in the pane's name, and then, for a pane that isn't a terminal, in its
//! kind and what brings it back. A terminal that needs more than a folder has the kind `shell`,
//! and then its pane id and the background host's name for it. `parked "cwd"` and
//! `floating x y w h "cwd"` lines, after the workspaces, hold the panes that aren't in one, and
//! a `console` line the quake console when it goes on in the host.
//!
//! A `workspace` line starts a workspace; its `pane` lines, one `tree` line and, if it has a
//! note, a `note` line with the file's name follow. So does a `preset` line with the name of the
//! preset it was made from. Strings
//! are double-quoted with `\\ \" \n \r \t` escapes; `active 0` / `zoomed 0` mean none (pane ids
//! start at 1). Missing, unreadable or malformed files load as `None` so callers fall back to a
//! fresh default session.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::tiling::{MAX_RATIO, MIN_RATIO, PaneId, Preset, Shape, SplitDir};

pub const HEADER: &str = "halo-session 1";

#[derive(Clone, Debug, PartialEq)]
pub struct SessionPane {
    pub id: PaneId,
    /// Working directory to spawn this pane in (empty = default).
    pub cwd: String,
    /// The name the user gave it.
    pub name: Option<String>,
    /// What it shows when it isn't a terminal: the kind, and what brings it back.
    pub block: Option<(String, String)>,
    /// The background host's name for its shell, which goes on there.
    pub host: Option<String>,
}

/// The kind of a terminal in the file.
const SHELL: &str = "shell";

#[derive(Clone, Debug, PartialEq)]
pub struct SessionWorkspace {
    pub name: String,
    pub layout: Preset,
    pub active: Option<PaneId>,
    pub zoomed: Option<PaneId>,
    /// The file name of its note.
    pub note: Option<String>,
    /// The preset it was made from.
    pub preset: Option<String>,
    pub panes: Vec<SessionPane>,
    pub tree: Shape,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub active_ws: usize,
    pub workspaces: Vec<SessionWorkspace>,
    pub parked: Vec<SessionPane>,
    /// The floating pane, and its `[x, y, w, h]` in the stage.
    pub floating: Option<(SessionPane, [f32; 4])>,
    pub console: Option<SessionPane>,
}

impl Session {
    /// Serialise to the line-based text format.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str(HEADER);
        out.push('\n');
        out.push_str(&format!("active_ws {}\n", self.active_ws));
        for ws in &self.workspaces {
            out.push_str(&format!(
                "workspace {} layout {} active {} zoomed {}\n",
                quote(&ws.name),
                ws.layout.name(),
                ws.active.unwrap_or(NONE),
                ws.zoomed.unwrap_or(NONE)
            ));
            if let Some(note) = &ws.note {
                out.push_str(&format!("note {}\n", quote(note)));
            }
            if let Some(preset) = &ws.preset {
                out.push_str(&format!("preset {}\n", quote(preset)));
            }
            for p in &ws.panes {
                out.push_str(&format!("pane {} {}\n", p.id, place(p, false)));
            }
            out.push_str(&format!("tree {}\n", shape_to_text(&ws.tree)));
        }
        for p in &self.parked {
            out.push_str(&format!("parked {}\n", place(p, true)));
        }
        if let Some((p, [x, y, w, h])) = &self.floating {
            out.push_str(&format!(
                "floating {x:.0} {y:.0} {w:.0} {h:.0} {}\n",
                place(p, true)
            ));
        }
        if let Some(p) = &self.console {
            out.push_str(&format!("console {}\n", place(p, true)));
        }
        out
    }

    /// Parse the text format. Returns `None` for any structural or syntax error (wrong header,
    /// unknown preset/direction, tree referencing unknown or duplicate panes, out-of-range
    /// `active_ws`, bad escapes, trailing tokens, …).
    pub fn from_text(text: &str) -> Option<Session> {
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
        if lines.next()? != HEADER {
            return None;
        }
        let mut active_ws: Option<usize> = None;
        let mut workspaces: Vec<SessionWorkspace> = Vec::new();
        let mut draft: Option<WsDraft> = None;
        let mut parked = Vec::new();
        let mut floating = None;
        let mut console = None;
        for line in lines {
            if let Some(rest) = line.strip_prefix("active_ws ") {
                if active_ws.is_some() {
                    return None;
                }
                active_ws = Some(rest.trim().parse().ok()?);
                continue;
            }
            if let Some(rest) = line.strip_prefix("tree ") {
                let d = draft.as_mut()?;
                if d.tree.is_some() {
                    return None;
                }
                d.tree = Some(parse_tree(rest.trim()).ok()?);
                continue;
            }
            let toks = tokenize(line).ok()?;
            match toks.first().map(String::as_str) {
                Some("workspace") => {
                    if toks.len() != 8
                        || toks[2] != "layout"
                        || toks[4] != "active"
                        || toks[6] != "zoomed"
                    {
                        return None;
                    }
                    if let Some(prev) = draft.take() {
                        workspaces_push(&mut workspaces, prev)?;
                    }
                    draft = Some(WsDraft {
                        name: toks[1].clone(),
                        layout: Preset::from_name(&toks[3])?,
                        active: parse_id(&toks[5])?,
                        zoomed: parse_id(&toks[7])?,
                        note: None,
                        preset: None,
                        panes: Vec::new(),
                        tree: None,
                    });
                }
                // A name only: a path could lead anywhere.
                Some("note") if toks.len() == 2 && !toks[1].contains(['/', '\\', ':']) => {
                    draft.as_mut()?.note = Some(toks[1].clone());
                }
                Some("preset") if toks.len() == 2 => {
                    draft.as_mut()?.preset = Some(toks[1].clone());
                }
                Some("pane") => {
                    let d = draft.as_mut()?;
                    let id: PaneId = toks.get(1)?.parse().ok()?;
                    if id == NONE {
                        return None;
                    }
                    d.panes.push(parse_place(id, &toks[2..])?);
                }
                Some("parked") => parked.push(parse_place(NONE, &toks[1..])?),
                Some("console") if console.is_none() => {
                    console = Some(parse_place(NONE, &toks[1..])?);
                }
                Some("floating") if floating.is_none() && toks.len() > 5 => {
                    let mut rect = [0.0f32; 4];
                    for (n, tok) in rect.iter_mut().zip(&toks[1..5]) {
                        *n = tok.parse().ok().filter(|n: &f32| n.is_finite())?;
                    }
                    floating = Some((parse_place(NONE, &toks[5..])?, rect));
                }
                _ => return None,
            }
        }
        if let Some(prev) = draft.take() {
            workspaces_push(&mut workspaces, prev)?;
        }
        let active_ws = active_ws?;
        if workspaces.is_empty() || active_ws >= workspaces.len() {
            return None;
        }
        Some(Session {
            active_ws,
            workspaces,
            parked,
            floating,
            console,
        })
    }
}

/// A pane's folder, and its name when it has one. The line of a `loose` pane has no id of its own.
fn place(p: &SessionPane, loose: bool) -> String {
    let name = p.name.as_deref();
    match &p.block {
        Some((kind, saved)) => {
            let name = quote(name.unwrap_or_default());
            format!("{} {name} {kind} {}", quote(&p.cwd), quote(saved))
        }
        None if p.host.is_some() || (loose && p.id != NONE) => {
            let name = quote(name.unwrap_or_default());
            let host = p.host.as_deref().unwrap_or_default();
            let shell = quote(&format!("{} {host}", p.id));
            format!("{} {name} {SHELL} {shell}", quote(&p.cwd))
        }
        None => name.map_or(quote(&p.cwd), |name| {
            format!("{} {}", quote(&p.cwd), quote(name))
        }),
    }
}

fn parse_place(id: PaneId, toks: &[String]) -> Option<SessionPane> {
    if let [cwd, name, kind, saved] = toks
        && kind == SHELL
    {
        let (own, host) = saved.split_once(' ')?;
        return Some(SessionPane {
            id: if id == NONE { own.parse().ok()? } else { id },
            cwd: cwd.clone(),
            name: Some(name.clone()).filter(|n| !n.is_empty()),
            block: None,
            host: Some(host.to_string()).filter(|h| !h.is_empty()),
        });
    }
    let (cwd, name, block) = match toks {
        [cwd] => (cwd, None, None),
        [cwd, name] => (cwd, Some(name.clone()), None),
        [cwd, name, kind, saved] => (
            cwd,
            Some(name.clone()).filter(|n| !n.is_empty()),
            Some((kind.clone(), saved.clone())),
        ),
        _ => return None,
    };
    Some(SessionPane {
        id,
        cwd: cwd.clone(),
        name,
        block,
        host: None,
    })
}

struct WsDraft {
    name: String,
    layout: Preset,
    active: Option<PaneId>,
    zoomed: Option<PaneId>,
    note: Option<String>,
    preset: Option<String>,
    panes: Vec<SessionPane>,
    tree: Option<Shape>,
}

fn workspaces_push(out: &mut Vec<SessionWorkspace>, d: WsDraft) -> Option<()> {
    let tree = d.tree?;
    if d.panes.is_empty() {
        return None;
    }
    let ids: BTreeSet<PaneId> = d.panes.iter().map(|p| p.id).collect();
    if ids.len() != d.panes.len() {
        return None; // duplicate pane id
    }
    let leaves = tree.leaves();
    let leaf_set: BTreeSet<PaneId> = leaves.iter().copied().collect();
    if leaf_set.len() != leaves.len() || leaf_set != ids {
        return None; // duplicate leaf, or tree/panes mismatch
    }
    if let Some(a) = d.active
        && !ids.contains(&a)
    {
        return None;
    }
    if let Some(z) = d.zoomed
        && !ids.contains(&z)
    {
        return None;
    }
    out.push(SessionWorkspace {
        name: d.name,
        layout: d.layout,
        active: d.active,
        zoomed: d.zoomed,
        note: d.note,
        preset: d.preset,
        panes: d.panes,
        tree,
    });
    Some(())
}

/// Pane ids start at 1.
const NONE: PaneId = PaneId(0);

fn parse_id(tok: &str) -> Option<Option<PaneId>> {
    let id = tok.parse().ok()?;
    Some(Some(id).filter(|id| *id != NONE))
}

/// Serialise a tree shape as `(leaf <pane>)` / `(split <right|down> <ratio> <first> <second>)`.
pub fn shape_to_text(shape: &Shape) -> String {
    match shape {
        Shape::Leaf(p) => format!("(leaf {p})"),
        Shape::Split {
            dir,
            ratio,
            first,
            second,
        } => format!(
            "(split {} {:.4} {} {})",
            match dir {
                SplitDir::Right => "right",
                SplitDir::Down => "down",
            },
            ratio,
            shape_to_text(first),
            shape_to_text(second)
        ),
    }
}

/// Split a tree expression into `(`, `)` and word atoms.
fn tree_atoms(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in s.char_indices() {
        if c == '(' || c == ')' {
            if let Some(st) = start.take() {
                out.push(&s[st..i]);
            }
            out.push(&s[i..i + 1]);
        } else if c.is_whitespace() {
            if let Some(st) = start.take() {
                out.push(&s[st..i]);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    out
}

fn parse_tree(s: &str) -> Result<Shape, String> {
    let atoms = tree_atoms(s);
    let mut pos = 0usize;
    let shape = parse_tree_node(&atoms, &mut pos, 0)?;
    if pos != atoms.len() {
        return Err("trailing tokens after tree".to_string());
    }
    Ok(shape)
}

/// Splits in splits. A window has room for far fewer, and each takes some of the stack.
const DEPTH_MAX: usize = 128;

fn parse_tree_node(atoms: &[&str], pos: &mut usize, depth: usize) -> Result<Shape, String> {
    if depth > DEPTH_MAX {
        return Err("too many splits in each other".to_string());
    }
    if atoms.get(*pos) != Some(&"(") {
        return Err("expected `(`".to_string());
    }
    *pos += 1;
    let kind = *atoms.get(*pos).ok_or("unexpected end of tree")?;
    *pos += 1;
    match kind {
        "leaf" => {
            let id: PaneId = atoms
                .get(*pos)
                .ok_or("missing pane id")?
                .parse()
                .map_err(|_| "bad pane id".to_string())?;
            *pos += 1;
            if id == NONE {
                return Err("pane id 0".to_string());
            }
            if atoms.get(*pos) != Some(&")") {
                return Err("expected `)`".to_string());
            }
            *pos += 1;
            Ok(Shape::Leaf(id))
        }
        "split" => {
            let dir = match *atoms.get(*pos).ok_or("missing direction")? {
                "right" => SplitDir::Right,
                "down" => SplitDir::Down,
                _ => return Err("bad direction".to_string()),
            };
            *pos += 1;
            let ratio: f32 = atoms
                .get(*pos)
                .ok_or("missing ratio")?
                .parse()
                .map_err(|_| "bad ratio".to_string())?;
            if !ratio.is_finite() {
                return Err("non-finite ratio".to_string());
            }
            *pos += 1;
            let first = parse_tree_node(atoms, pos, depth + 1)?;
            let second = parse_tree_node(atoms, pos, depth + 1)?;
            if atoms.get(*pos) != Some(&")") {
                return Err("expected `)`".to_string());
            }
            *pos += 1;
            Ok(Shape::Split {
                dir,
                ratio: ratio.clamp(MIN_RATIO, MAX_RATIO),
                first: Box::new(first),
                second: Box::new(second),
            })
        }
        _ => Err("unknown tree node".to_string()),
    }
}

fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Split a line into whitespace-separated tokens; double-quoted tokens may contain spaces and
/// `\\ \" \n \r \t` escapes and are returned unquoted.
fn tokenize(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let Some(&c) = chars.peek() else { break };
        if c == '"' {
            chars.next();
            let mut s = String::new();
            loop {
                match chars.next() {
                    Some('"') => break,
                    Some('\\') => match chars.next() {
                        Some('\\') => s.push('\\'),
                        Some('"') => s.push('"'),
                        Some('n') => s.push('\n'),
                        Some('r') => s.push('\r'),
                        Some('t') => s.push('\t'),
                        Some(other) => return Err(format!("bad escape \\{other}")),
                        None => return Err("unterminated string".to_string()),
                    },
                    Some(c) => s.push(c),
                    None => return Err("unterminated string".to_string()),
                }
            }
            if chars.peek().is_some_and(|c| !c.is_whitespace()) {
                return Err("text after quoted string".to_string());
            }
            out.push(s);
        } else {
            let mut s = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                if c == '"' {
                    return Err("unexpected quote".to_string());
                }
                s.push(c);
                chars.next();
            }
            out.push(s);
        }
    }
    Ok(out)
}

/// The folder that only Halo uses, unless the user has put the session somewhere else.
pub fn own_folder() -> Option<PathBuf> {
    if std::env::var_os("HALO_STATE").is_some() {
        return None;
    }
    Some(default_path()?.parent()?.to_path_buf())
}

/// State file path: `$HALO_STATE` when set, else `%APPDATA%\halo\session` on Windows or
/// `$XDG_STATE_HOME/halo/session` / `~/.local/state/halo/session` elsewhere.
pub fn default_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("HALO_STATE") {
        let p = p.trim();
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("halo").join("session"))
    }
    #[cfg(not(windows))]
    {
        if let Some(x) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(x).join("halo").join("session"));
        }
        std::env::var_os("HOME").map(|h| {
            PathBuf::from(h)
                .join(".local")
                .join("state")
                .join("halo")
                .join("session")
        })
    }
}

/// Load a session from `path`; missing, unreadable or malformed files yield `None`.
pub fn load_from(path: &Path) -> Option<Session> {
    let text = std::fs::read_to_string(path).ok()?;
    Session::from_text(&text)
}

/// Put a session file that can't be used beside itself, so that saving doesn't lose it. `None`
/// when there is nothing in it.
pub fn keep_unread(path: &Path) -> Option<PathBuf> {
    if std::fs::metadata(path).ok()?.len() == 0 {
        return None;
    }
    let aside = path.with_file_name(format!("{}.bad", path.file_name()?.to_string_lossy()));
    std::fs::copy(path, &aside).ok()?;
    Some(aside)
}

/// Save `session` to `path`: creates parent directories, writes a temp sibling and renames it
/// into place so a crash mid-write never leaves a half-written state file.
pub fn save_to(path: &Path, session: &Session) -> Result<(), String> {
    write(path, &session.to_text())
}

/// Some tests press keys at random. They may do what they like to temporary files, and nothing
/// to the user's.
pub fn may_change(path: &Path) -> Result<(), String> {
    if cfg!(test) && !path.starts_with(std::env::temp_dir()) {
        return Err(format!("{} isn't a test's to change", path.display()));
    }
    Ok(())
}

/// Write a file of Halo's own, whole or not at all.
pub fn write(path: &Path, text: &str) -> Result<(), String> {
    may_change(path)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        #[cfg(unix)]
        if let Some(own) = own_folder()
            && parent.starts_with(&own)
        {
            let _ = guard::make_private(&own);
            if parent != own {
                let _ = guard::make_private(parent);
            }
        }
    }
    let file_name = path
        .file_name()
        .ok_or_else(|| "state path has no file name".to_string())?;
    // Two windows, or two threads, can save at once. And it has to be a new file: one that is
    // there already could be a link to something else.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_file_name(format!(
        "{}.{}-{}.tmp",
        file_name.to_string_lossy(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    // Left behind by a program with the same number that was ended while it wrote.
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    // Nobody else needs to read it.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    (options.open(&tmp).and_then(|mut f| {
        f.write_all(text.as_bytes())?;
        // On the disk before it takes the old one's place, or a power cut leaves neither.
        f.sync_all()
    }))
    .map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("rename {}: {e}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Session {
        Session {
            active_ws: 1,
            workspaces: vec![
                SessionWorkspace {
                    name: "core".into(),
                    layout: Preset::MainVertical,
                    active: Some(PaneId(7)),
                    zoomed: Some(PaneId(7)),
                    note: Some("core.md".into()),
                    preset: Some("web".into()),
                    panes: vec![
                        SessionPane {
                            id: PaneId(7),
                            cwd: r"C:\Users\dev\halo".into(),
                            name: None,
                            block: None,
                            host: None,
                        },
                        SessionPane {
                            id: PaneId(9),
                            cwd: r#"C:\Program Files\my "shell"	tab"#.into(),
                            name: None,
                            block: None,
                            host: None,
                        },
                        SessionPane {
                            id: PaneId(11),
                            cwd: "/home/dev/project\nnext".into(),
                            name: None,
                            block: None,
                            host: None,
                        },
                    ],
                    tree: Shape::Split {
                        dir: SplitDir::Right,
                        ratio: 0.4,
                        first: Box::new(Shape::Leaf(PaneId(7))),
                        second: Box::new(Shape::Split {
                            dir: SplitDir::Down,
                            ratio: 0.5,
                            first: Box::new(Shape::Leaf(PaneId(9))),
                            second: Box::new(Shape::Leaf(PaneId(11))),
                        }),
                    },
                },
                SessionWorkspace {
                    name: "build & test".into(),
                    layout: Preset::Tiled,
                    active: Some(PaneId(12)),
                    zoomed: None,
                    note: None,
                    preset: None,
                    panes: vec![SessionPane {
                        id: PaneId(12),
                        cwd: String::new(),
                        name: None,
                        block: None,
                        host: None,
                    }],
                    tree: Shape::Leaf(PaneId(12)),
                },
            ],
            parked: vec![SessionPane {
                id: PaneId(0),
                cwd: "/srv".into(),
                name: Some("my server".into()),
                block: None,
                host: None,
            }],
            console: None,
            floating: None,
        }
    }

    #[test]
    fn text_roundtrip_preserves_workspaces_trees_and_cwds() {
        let s = sample();
        let text = s.to_text();
        assert!(text.starts_with("halo-session 1\n"));
        let back = Session::from_text(&text).expect("parses");
        assert_eq!(back, s);
        // Escapes survive: backslashes, quotes, tabs and newlines in cwds and names.
        assert!(text.contains(r#"pane 9 "C:\\Program Files\\my \"shell\"\ttab""#));
        assert!(text.contains(r#"pane 11 "/home/dev/project\nnext""#));
        assert!(text.contains(r#"workspace "build & test" layout tiled active 12 zoomed 0"#));
        // Parse -> serialise is stable.
        assert_eq!(back.to_text(), text);
    }

    #[test]
    fn malformed_sessions_are_rejected() {
        let good = sample().to_text();
        assert!(Session::from_text(&good).is_some());
        // Wrong / missing header.
        assert!(Session::from_text("").is_none());
        assert!(Session::from_text(&good.replace("halo-session 1", "halo-session 2")).is_none());
        // Missing active_ws or out-of-range.
        assert!(Session::from_text(&good.replace("active_ws 1\n", "")).is_none());
        assert!(Session::from_text(&good.replace("active_ws 1", "active_ws 9")).is_none());
        // Unknown layout / direction / node.
        assert!(
            Session::from_text(&good.replace("layout main-vertical", "layout spiral")).is_none()
        );
        assert!(Session::from_text(&good.replace("split down", "split sideways")).is_none());
        assert!(Session::from_text(&good.replace("(leaf 11)", "(branch 11)")).is_none());
        // Tree referencing an unknown pane, or a duplicate leaf.
        assert!(Session::from_text(&good.replace("(leaf 11)", "(leaf 99)")).is_none());
        assert!(Session::from_text(&good.replace("(leaf 11)", "(leaf 9)")).is_none());
        // Pane list missing a pane that the tree uses.
        let missing_pane = good
            .lines()
            .filter(|l| !l.starts_with("pane 11 "))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(Session::from_text(&missing_pane).is_none());
        // Active / zoomed referencing a pane that does not exist.
        assert!(
            Session::from_text(&good.replace("active 7 zoomed 7", "active 8 zoomed 7")).is_none()
        );
        assert!(
            Session::from_text(&good.replace("active 7 zoomed 7", "active 7 zoomed 8")).is_none()
        );
        // Bad numbers / escapes / structure.
        assert!(Session::from_text(&good.replace("(leaf 7)", "(leaf seven)")).is_none());
        assert!(Session::from_text(&good.replace("0.4000", "NaN")).is_none());
        assert!(Session::from_text(&good.replace("0.4000", "abc")).is_none());
        assert!(Session::from_text(&good.replace("(leaf 7)", "(leaf 7")).is_none());
        assert!(Session::from_text(&good.replace("(leaf 7)", "(leaf 7) extra")).is_none());
        assert!(
            Session::from_text(&good.replace("(split right", "(split right (leaf 7)")).is_none()
        );
        assert!(Session::from_text(&good.replace(r#""core""#, "\"core")).is_none());
        assert!(Session::from_text(&good.replace(r#"C:\\Users"#, r#"C:\Users"#)).is_none());
        assert!(Session::from_text(&format!("{good}garbage line\n")).is_none());
        // Duplicate workspace trees / duplicate active_ws.
        assert!(
            Session::from_text(&good.replace("active_ws 1", "active_ws 0\nactive_ws 1")).is_none()
        );
    }

    #[test]
    fn ratios_clamp_when_parsed() {
        let text = "halo-session 1\nactive_ws 0\nworkspace \"w\" layout tiled active 1 zoomed 0\npane 1 \"\"\ntree (split right 5.0 (leaf 1) (split down -2.0 (leaf 2) (leaf 3)))\npane 2 \"\"\npane 3 \"\"\n";
        // Panes after the tree are still collected before the workspace is closed.
        let s = Session::from_text(text).expect("parses");
        let Shape::Split { ratio, second, .. } = &s.workspaces[0].tree else {
            panic!("expected split");
        };
        assert_eq!(*ratio, MAX_RATIO);
        let Shape::Split { ratio: inner, .. } = second.as_ref() else {
            panic!("expected inner split");
        };
        assert_eq!(*inner, MIN_RATIO);
    }

    #[test]
    fn running_shells_are_written_with_their_panes() {
        let mut s = sample();
        let pane = |id, host: Option<&str>| SessionPane {
            id,
            cwd: "C:\\a b".into(),
            name: None,
            block: None,
            host: host.map(Into::into),
        };
        s.workspaces[0].panes[0].host = Some("ab12".into());
        s.parked = vec![pane(PaneId(31), Some("cd34")), pane(PaneId(32), None)];
        s.floating = Some((pane(PaneId(33), Some("ef56")), [1.0, 2.0, 300.0, 200.0]));
        s.console = Some(pane(PaneId(0), Some("0178")));
        assert_eq!(Session::from_text(&s.to_text()).unwrap(), s);
        // Without a host a pane's line is what older versions wrote.
        s.workspaces[0].panes[0].host = None;
        let panes = s.to_text();
        let panes = panes.split("parked").next().unwrap();
        assert!(!panes.contains(&format!(" {SHELL} \"")), "{panes}");
        assert!(Session::from_text(&s.to_text().replace("31 cd34", "x cd34")).is_none());
    }

    #[test]
    fn save_and_load_roundtrip_creates_directories() {
        let dir = std::env::temp_dir().join(format!("halo-session-test-{}", std::process::id()));
        let path = dir.join("nested").join("session");
        let _ = std::fs::remove_dir_all(&dir);
        let s = sample();
        save_to(&path, &s).expect("save");
        assert!(path.exists());
        let files = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(files, 1, "temp file renamed away");
        assert_eq!(load_from(&path), Some(s));
        // Missing and corrupt files load as None.
        assert_eq!(load_from(&dir.join("nope")), None);
        std::fs::write(&path, "not a session").expect("write corrupt");
        assert_eq!(load_from(&path), None);
        // What couldn't be read is still there after the next save.
        let aside = keep_unread(&path).expect("a copy");
        save_to(&path, &sample()).expect("save");
        assert_eq!(std::fs::read_to_string(aside).unwrap(), "not a session");
        assert_eq!(keep_unread(&dir.join("nope")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tree_can_be_only_so_deep() {
        let deep = |n: usize| {
            let open = "(split right 0.5 (leaf 1) ".repeat(n);
            format!("{open}(leaf 2){}", ")".repeat(n))
        };
        assert!(parse_tree(&deep(DEPTH_MAX)).is_ok());
        assert!(parse_tree(&deep(DEPTH_MAX + 1)).is_err());
        assert!(parse_tree(&deep(200_000)).is_err());
    }
}
