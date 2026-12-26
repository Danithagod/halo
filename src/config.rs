//! Halo configuration: a small, dependency-free TOML subset plus typed defaults.
//!
//! File location: `$HALO_CONFIG` when set, else the platform config dir
//! (`%APPDATA%\halo\halo.toml` on Windows, `$XDG_CONFIG_HOME/halo/halo.toml` or
//! `~/.config/halo/halo.toml` elsewhere). A missing file means defaults; malformed lines are
//! reported as messages and the default for that key is kept, so a bad config never blocks
//! launch.
//!
//! Supported syntax: `#` comments, `key = value` with basic strings (`\" \\ \n \t \r` escapes),
//! integers (with `_` separators), floats, booleans, string arrays and `[table]` headers.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::keymap::Chord;
use crate::terminal::CursorShape;

pub mod edit;
pub mod settings;
pub mod store;

pub const DEFAULT_SCROLLBACK: usize = 4000;
pub const DEFAULT_FONT_SIZE: f32 = 13.5;
pub const DEFAULT_LINE_HEIGHT: f32 = 19.0;
pub const DEFAULT_LEADER: &str = "ctrl+b";
/// Default system-wide accelerator that toggles the quake console (Rune accelerator syntax).
pub const DEFAULT_QUAKE_HOTKEY: &str = "ctrl+alt+backquote";

pub const FONT_SIZE_MIN: f32 = 8.0;
pub const FONT_SIZE_MAX: f32 = 32.0;
/// Longest initial workspace-name list accepted from config.
pub const MAX_WORKSPACE_NAMES: usize = 16;
const MAX_AGENTS: usize = 16;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Shell program override (empty = auto-detect; `HALO_SHELL` still wins).
    pub shell: String,
    /// Scrollback capacity per pane in lines.
    pub scrollback: usize,
    /// Terminal cell font size.
    pub font_size: f32,
    /// Terminal line height (px at scale 1, matching `theme::TERM_LINE_H`).
    pub line_height: f32,
    /// Show the unseen-bell chip when an application rings the bell.
    pub bell: bool,
    /// Colors, by their name in [`crate::theme::LOOKS`].
    pub theme: String,
    /// How prompts look, by their name in [`crate::prompt::STYLES`].
    pub prompt: String,
    /// Chrome density: `comfortable` (default) or `slim`.
    pub density: String,
    /// What draws the window: `processor`, or `graphics` for the graphics card.
    pub renderer: String,
    /// Show the top command bar (workspace tabs).
    pub show_command_bar: bool,
    /// Where the workspace tabs are: `horizontal`, in the titlebar, or `vertical`, down the side.
    pub tabs: String,
    /// What vertical tabs show of a workspace: `names`, `details` or `panes`.
    pub tabs_show: String,
    /// Width of the vertical tabs, in points.
    pub tabs_width: usize,
    /// Show the bottom status rail (mode, hints, readout).
    pub show_status_rail: bool,
    /// Save the workspace/tile-tree/cwd session on graceful quit and restore it on launch.
    pub persist_sessions: bool,
    /// Let what runs in terminals go on in the background when the window closes.
    pub keep_running: bool,
    /// Lines of every terminal's output to save with the session (0 = none).
    pub save_output: usize,
    /// Disable motion transitions (panes, overlays, the quake console) for calm / accessible use.
    pub reduced_motion: bool,
    /// Ask before pasting text that would run line by line, and before large pastes.
    pub paste_warning: bool,
    /// Set shells up to report their folder and commands (see `terminal::integration`).
    pub shell_integration: bool,
    /// Fold the output of finished commands longer than this many lines (0 = never).
    pub fold_output: usize,
    /// Let shells inside Halo control it with `halo ls`, `halo run` and so on.
    pub control: bool,
    /// Show the git branch in the headers of terminals.
    pub git_branch: bool,
    /// Show the processor's load and the memory in use in the status bar.
    pub meters: bool,
    /// Tell what happened in panes out of sight: messages, bells and finished commands.
    pub notify: bool,
    /// Seconds a command has to take for its end to be worth telling.
    pub notify_after: usize,
    /// Tell it through the desktop too while Halo isn't in front.
    pub desktop_notifications: bool,
    /// Ask before closing a pane, a workspace or Halo while a command runs in it.
    pub confirm_close: bool,
    /// Copy text as soon as it is selected with the mouse.
    pub copy_on_select: bool,
    /// What happens when a program sets the clipboard (OSC 52): `allow`, `ask` or `deny`.
    pub program_clipboard: String,
    /// Cursor shape until a program picks its own: `block`, `bar` or `underline`.
    pub cursor: String,
    /// Command that opens a file, with `{file}` and `{line}` in it (empty = system default).
    pub editor: String,
    /// Tidy up the Markdown of any file that was written in, as of notes.
    pub tidy_files: bool,
    /// Keys to start from: `halo`, `tmux` or `windows-terminal`.
    pub key_preset: String,
    /// Leader chord in `mod+key` form (e.g. `ctrl+b`).
    pub leader: String,
    /// System-wide quake-console toggle accelerator (Rune accelerator syntax, e.g.
    /// `ctrl+alt+backquote`). In-app `Ctrl+\`` always works too.
    pub quake_hotkey: String,
    /// Show the console in a window of its own, over other programs.
    pub quake_window: bool,
    /// Hide that window when another gets the keyboard.
    pub quake_autohide: bool,
    /// Names for the initial workspaces (the first names the startup workspace).
    pub workspace_names: Vec<String>,
    /// Commands that start coding agents.
    pub agents: Vec<String>,
    /// Chords → action name, or `none` (from `[keys]`).
    pub keys: BTreeMap<String, String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            shell: String::new(),
            scrollback: DEFAULT_SCROLLBACK,
            font_size: DEFAULT_FONT_SIZE,
            line_height: DEFAULT_LINE_HEIGHT,
            bell: true,
            density: "comfortable".to_string(),
            theme: "halo".to_string(),
            prompt: "own".to_string(),
            renderer: "processor".to_string(),
            show_command_bar: true,
            tabs: "horizontal".to_string(),
            tabs_show: "details".to_string(),
            tabs_width: 208,
            show_status_rail: true,
            persist_sessions: true,
            keep_running: true,
            save_output: 0,
            reduced_motion: false,
            paste_warning: true,
            control: true,
            git_branch: true,
            meters: false,
            notify: true,
            notify_after: 10,
            desktop_notifications: true,
            confirm_close: true,
            shell_integration: true,
            fold_output: 0,
            copy_on_select: false,
            program_clipboard: "allow".to_string(),
            cursor: "block".to_string(),
            editor: String::new(),
            tidy_files: false,
            key_preset: "halo".to_string(),
            leader: DEFAULT_LEADER.to_string(),
            quake_hotkey: DEFAULT_QUAKE_HOTKEY.to_string(),
            quake_window: false,
            quake_autohide: true,
            workspace_names: Vec::new(),
            agents: vec!["claude".into(), "codex".into()],
            keys: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn cursor_shape(&self) -> CursorShape {
        match self.cursor.as_str() {
            "bar" => CursorShape::Bar,
            "underline" => CursorShape::Underline,
            _ => CursorShape::Block,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Array(Vec<String>),
}

type Read = (String, String, Value, usize);

/// Top-level settings of the old look. Halo has one flat theme, so they do nothing; they are
/// still accepted, so a config written for an earlier version opens without errors.
const RETIRED_KEYS: &[&str] = &[
    "splash",
    "splash_ms",
    "corner",
    "scanlines",
    "scanline_opacity",
];

/// Whether a `[keys]` binding ran an action of the old look.
fn is_retired_binding(value: &Value) -> bool {
    let Value::Str(action) = value else {
        return false;
    };
    let action = action.trim().to_ascii_lowercase();
    matches!(
        action.as_str(),
        "cycle-theme" | "toggle-corners" | "toggle-scanlines"
    ) || action.starts_with("theme ") && crate::palette::Action::from_name(&action).is_none()
}

/// Parse config text into a typed [`Config`] plus human-readable messages (warnings and
/// errors, prefixed with the line number). Never fails: invalid keys keep their defaults.
pub fn parse(text: &str) -> (Config, Vec<String>) {
    parse_over(text, &Config::default())
}

/// [`parse`], in which settings that can't be read stay as they are in `old`.
pub fn parse_over(text: &str, old: &Config) -> (Config, Vec<String>) {
    let mut bad = Vec::new();
    let (entries, mut messages) = parse_entries(text, &mut bad);
    let mut cfg = Config::default();
    let mut retired: Vec<String> = Vec::new();
    for (section, key, value, line) in entries {
        match section.as_str() {
            "" if RETIRED_KEYS.contains(&key.as_str()) => retired.push(key),
            "keys" if is_retired_binding(&value) => retired.push(key),
            "theme" => {
                let table = "[theme]".to_string();
                if !retired.contains(&table) {
                    retired.push(table);
                }
            }
            "" => match apply_top_level(&mut cfg, &key, value) {
                Ok(None) => {}
                Ok(Some(remark)) => messages.push(format!("line {line}: {remark}")),
                Err(why) => {
                    messages.push(format!("line {line}: {why}"));
                    bad.push(key);
                }
            },
            "keys" => apply_key_binding(&mut cfg, old, &key, value, line, &mut messages),
            // Unknown tables were already reported at their header line.
            _ => {}
        }
    }
    for setting in bad.iter().filter_map(|key| settings::find(key)) {
        setting.copy(old, &mut cfg);
    }
    if bad.iter().any(|key| key == "agents") {
        cfg.agents.clone_from(&old.agents);
    }
    if bad.iter().any(|key| key == "workspace_names") {
        cfg.workspace_names.clone_from(&old.workspace_names);
    }
    if let Ok(leader) = Chord::parse(&cfg.leader).map(|c| c.to_string())
        && cfg.keys.contains_key(&leader)
    {
        messages.push(format!(
            "`[keys]`: `{leader}` is the leader, so it does nothing else"
        ));
    }
    if !retired.is_empty() {
        let names = retired.join(", ");
        messages.push(format!("ignored settings that no longer exist: {names}"));
    }
    (cfg, messages)
}

fn apply_top_level(cfg: &mut Config, key: &str, value: Value) -> Result<Option<String>, String> {
    if let Some(setting) = settings::find(key) {
        return setting.put(cfg, &value);
    }
    match (key, value) {
        ("workspace_names", Value::Array(items)) => {
            cfg.workspace_names = items
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(MAX_WORKSPACE_NAMES)
                .collect();
            Ok(None)
        }
        ("agents", Value::Array(items)) => {
            let items = items.into_iter().map(|s| s.trim().to_string());
            cfg.agents = items.filter(|s| !s.is_empty()).take(MAX_AGENTS).collect();
            Ok(None)
        }
        ("agents", _) => Err("`agents` must be an array of strings".into()),
        ("workspace_names", _) => Err("`workspace_names` must be an array of strings".into()),
        _ => Err(format!("unknown key `{key}`")),
    }
}

fn apply_key_binding(
    cfg: &mut Config,
    old: &Config,
    key: &str,
    value: Value,
    line: usize,
    msgs: &mut Vec<String>,
) {
    let chord = match Chord::parse(key) {
        Ok(chord) => chord.to_string(),
        Err(e) => return msgs.push(format!("line {line}: `[keys]`: {e}")),
    };
    let action = match value {
        Value::Str(action) => action.trim().to_ascii_lowercase(),
        _ => String::new(),
    };
    let known = action == "none" || crate::palette::Action::from_name(&action).is_some();
    if !known {
        msgs.push(if action.is_empty() {
            format!("line {line}: key binding `{key}` needs an action name string")
        } else {
            format!("line {line}: unknown action `{action}`")
        });
        // Until it is right, they do what they did.
        if let Some(action) = old.keys.get(&chord) {
            cfg.keys.entry(chord).or_insert_with(|| action.clone());
        }
    } else {
        match cfg.keys.entry(chord) {
            Entry::Occupied(_) => msgs.push(format!("line {line}: duplicate key `{key}`")),
            Entry::Vacant(free) => drop(free.insert(action)),
        }
    }
}

/// What a line of the file is.
pub enum Line {
    Empty,
    /// The header of a table, in lower case.
    Table(String),
    /// A key and where on the line its value is.
    Pair {
        key: String,
        value: Range<usize>,
    },
    Bad(String),
}

impl Line {
    pub fn read(raw: &str) -> Line {
        let line = strip_comment(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Line::Empty;
        }
        if let Some(inner) = trimmed.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let name = inner.trim();
            let bare = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
            return if name.is_empty() || !name.chars().all(bare) {
                Line::Bad(format!("invalid table header `{trimmed}`"))
            } else {
                Line::Table(name.to_ascii_lowercase())
            };
        }
        let Some(eq) = outside_strings(line, '=') else {
            return Line::Bad("expected `key = value`".into());
        };
        match parse_key(line[..eq].trim()) {
            Ok(key) if key.is_empty() => Line::Bad("empty key".into()),
            Ok(key) => {
                let after = &line[eq + 1..];
                let end = eq + 1 + after.trim_end().len();
                let start = line.len() - after.trim_start().len();
                Line::Pair {
                    key,
                    value: start.min(end)..end,
                }
            }
            Err(e) => Line::Bad(e),
        }
    }
}

/// The last line of a list that starts on the line `at` and goes on below it.
pub fn list_end(lines: &[impl AsRef<str>], at: usize) -> Option<usize> {
    let line = lines[at].as_ref();
    let Line::Pair { value, .. } = Line::read(line) else {
        return None;
    };
    if !line[value.clone()].starts_with('[') || outside_strings(&line[value], ']').is_some() {
        return None;
    }
    for (i, line) in lines.iter().enumerate().skip(at + 1) {
        // Something else begins: the list was never closed.
        if matches!(
            Line::read(line.as_ref()),
            Line::Table(_) | Line::Pair { .. }
        ) {
            return None;
        }
        if outside_strings(strip_comment(line.as_ref()), ']').is_some() {
            return Some(i);
        }
    }
    None
}

/// Parse the TOML subset into `(section, key, value, line)` entries plus error messages. Settings
/// whose value can't be read go to `bad`.
fn parse_entries(text: &str, bad: &mut Vec<String>) -> (Vec<Read>, Vec<String>) {
    let mut entries: Vec<Read> = Vec::new();
    let mut errors = Vec::new();
    let mut section = String::new();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = text.lines().collect();
    let mut next = 0;
    while let Some(raw) = lines.get(next).copied() {
        let (at, line_no) = (next, next + 1);
        next += 1;
        match Line::read(raw) {
            Line::Empty => {}
            Line::Bad(why) => errors.push(format!("line {line_no}: {why}")),
            Line::Table(name) => {
                if !matches!(name.as_str(), "keys" | "theme") {
                    errors.push(format!("line {line_no}: unknown table `[{name}]`"));
                }
                section = name;
            }
            Line::Pair { key, value } => match parse_value(&match list_end(&lines, at) {
                Some(end) => {
                    next = end + 1;
                    let more = lines[at + 1..=end].iter().map(|l| strip_comment(l).trim());
                    more.fold(raw[value].to_string(), |all, l| all + " " + l)
                }
                None => raw[value].to_string(),
            }) {
                Err(e) => {
                    errors.push(format!("line {line_no}: {e}"));
                    if section.is_empty() {
                        bad.push(key);
                    }
                }
                Ok(_) if entries.iter().any(|(s, k, ..)| *s == section && *k == key) => {
                    errors.push(format!("line {line_no}: duplicate key `{key}`"));
                }
                Ok(value) => entries.push((section.clone(), key, value, line_no)),
            },
        }
    }
    // A later line that can be read counts.
    bad.retain(|key| !entries.iter().any(|(s, k, ..)| s.is_empty() && k == key));
    (entries, errors)
}

/// Truncate at the first `#` outside a double-quoted string.
fn strip_comment(line: &str) -> &str {
    outside_strings(line, '#').map_or(line, |i| &line[..i])
}

/// Where `sign` first is outside double quotes.
fn outside_strings(line: &str, sign: char) -> Option<usize> {
    let mut in_str = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
        } else if c == sign {
            return Some(i);
        }
    }
    None
}

/// A text as a string of the file.
pub fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A bare key (`[A-Za-z0-9_-]+`) or a quoted string (for `[keys]` chords).
fn parse_key(raw: &str) -> Result<String, String> {
    if raw.starts_with('"') {
        return parse_string(raw);
    }
    if raw.is_empty()
        || !raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!("invalid key `{raw}`"));
    }
    Ok(raw.to_string())
}

pub fn parse_value(raw: &str) -> Result<Value, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("missing value".to_string());
    }
    if raw.starts_with('"') {
        return parse_string(raw).map(Value::Str);
    }
    if raw == "true" {
        return Ok(Value::Bool(true));
    }
    if raw == "false" {
        return Ok(Value::Bool(false));
    }
    if raw.starts_with('[') {
        let inner = raw
            .strip_prefix('[')
            .and_then(|r| r.strip_suffix(']'))
            .ok_or_else(|| "unterminated array".to_string())?;
        let mut out = Vec::new();
        let inner = inner.trim();
        if !inner.is_empty() {
            for part in split_array(inner)? {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                out.push(parse_string(part)?);
            }
        }
        return Ok(Value::Array(out));
    }
    let cleaned: String = raw.chars().filter(|c| *c != '_').collect();
    if let Ok(i) = cleaned.parse::<i64>() {
        return Ok(Value::Int(i));
    }
    if cleaned.contains('.')
        && let Ok(f) = cleaned.parse::<f64>()
    {
        return Ok(Value::Float(f));
    }
    Err(format!("invalid value `{raw}`"))
}

/// Split an array body on commas that are outside string literals.
fn split_array(inner: &str) -> Result<Vec<&str>, String> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (i, c) in inner.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
        } else if c == ',' {
            parts.push(&inner[start..i]);
            start = i + 1;
        }
    }
    if in_str {
        return Err("unterminated string in array".to_string());
    }
    parts.push(&inner[start..]);
    Ok(parts)
}

fn parse_string(raw: &str) -> Result<String, String> {
    let Some(body) = raw.strip_prefix('"') else {
        return Err("expected a string".to_string());
    };
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if chars.next().is_some() {
                    return Err(format!("unexpected text after string `{raw}`"));
                }
                return Ok(out);
            }
            '\\' => match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(other) => return Err(format!("unknown escape `\\{other}`")),
                None => return Err("unterminated string".to_string()),
            },
            other => out.push(other),
        }
    }
    Err("unterminated string".to_string())
}

/// Platform default config path (`$HALO_CONFIG` wins when set).
pub fn default_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("HALO_CONFIG") {
        let p = p.trim();
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("halo").join("halo.toml"))
    }
    #[cfg(not(windows))]
    {
        if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(x).join("halo").join("halo.toml"));
        }
        std::env::var_os("HOME").map(|h| {
            PathBuf::from(h)
                .join(".config")
                .join("halo")
                .join("halo.toml")
        })
    }
}

/// The config this process started with, read once: the window needs its hotkey before the app's
/// state exists.
pub fn startup() -> &'static (Config, Vec<String>) {
    static STARTUP: std::sync::OnceLock<(Config, Vec<String>)> = std::sync::OnceLock::new();
    STARTUP.get_or_init(load)
}

/// Load the config file at the default path (defaults when missing).
fn load() -> (Config, Vec<String>) {
    match default_path() {
        Some(path) => load_from(&path),
        None => (Config::default(), Vec::new()),
    }
}

/// Load a specific config file; a missing file yields defaults with no messages.
pub fn load_from(path: &Path) -> (Config, Vec<String>) {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Config::default(), Vec::new()),
        Err(e) => (Config::default(), vec![format!("config: {e}")]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_text_is_all_defaults() {
        let (cfg, msgs) = parse("");
        assert_eq!(cfg, Config::default());
        assert!(msgs.is_empty());
        assert_eq!(cfg.scrollback, 4000);
        assert_eq!(cfg.font_size, 13.5);
        assert_eq!(cfg.line_height, 19.0);
        assert!(cfg.bell);
        assert_eq!(cfg.leader, "ctrl+b");
    }

    #[test]
    fn full_document_parses_every_key() {
        let text = r##"
# Halo config
shell = "pwsh"            # trailing comment
scrollback = 10_000
font_size = 14.5
line_height = 21
bell = false
leader = "Ctrl+A"
workspace_names = ["core", "build", "git"]

[keys]
"ctrl+shift+p" = "find"
"alt+1" = "layout tiled"
"##;
        let (cfg, msgs) = parse(text);
        assert!(msgs.is_empty(), "{msgs:?}");
        assert_eq!(cfg.shell, "pwsh");
        assert_eq!(cfg.scrollback, 10_000);
        assert_eq!(cfg.font_size, 14.5);
        assert_eq!(cfg.line_height, 21.0);
        assert!(!cfg.bell);
        assert_eq!(cfg.leader, "ctrl+a");
        assert_eq!(cfg.workspace_names, vec!["core", "build", "git"]);
        assert_eq!(
            cfg.keys.get("ctrl+shift+p").map(String::as_str),
            Some("find")
        );
        assert_eq!(
            cfg.keys.get("alt+1").map(String::as_str),
            Some("layout tiled")
        );
    }

    #[test]
    fn strings_keep_escapes_and_hashes() {
        let (cfg, msgs) = parse(r#"shell = "C:\\Program Files\\pwsh # not a comment""#);
        assert!(msgs_ok(&msgs));
        assert_eq!(cfg.shell, r"C:\Program Files\pwsh # not a comment");
        let (cfg, msgs) = parse(r#"workspace_names = ["a, b", "c\"d"]"#);
        assert!(msgs.is_empty(), "{msgs:?}");
        assert_eq!(cfg.workspace_names, vec!["a, b", "c\"d"]);
    }

    fn msgs_ok(msgs: &[String]) -> bool {
        msgs.is_empty()
    }

    #[test]
    fn values_clamp_and_bad_types_are_reported() {
        let text = "scrollback = 5\nfont_size = 99\nline_height = 2\npersist_sessions = 1\nbell = \"yes\"\nshell = 7\n";
        let (cfg, msgs) = parse(text);
        assert_eq!(cfg.scrollback, 100);
        assert_eq!(cfg.font_size, FONT_SIZE_MAX);
        assert_eq!(cfg.line_height, 12.0);
        assert!(cfg.bell); // invalid value keeps the default
        assert_eq!(cfg.shell, "");
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 1") && m.contains("clamped"))
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 2") && m.contains("clamped"))
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 5") && m.contains("true or false"))
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 6") && m.contains("must be a string"))
        );
    }

    #[test]
    fn syntax_errors_and_unknown_keys_are_reported_per_line() {
        let text = "not a pair\nunknown = 1\nleader = \"b\"\n[keys]\n\"bogus+x\" = \"zoom\"\n[nope]\nx = 1\n";
        let (cfg, msgs) = parse(text);
        assert_eq!(cfg, Config::default());
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 1") && m.contains("key = value")),
            "{msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 2") && m.contains("unknown key"))
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 3") && m.contains("modifier")),
            "{msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 5") && m.contains("bogus")),
            "{msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 6") && m.contains("unknown table"))
        );
    }

    #[test]
    fn malformed_values_and_duplicates_are_errors() {
        let text = "shell = \"unterminated\nfont_size = abc\nworkspace_names = [\"a\", \"b\"\nbell = true\nbell = false\nfont_size = 1.2.3\n";
        let (_cfg, msgs) = parse(text);
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 1") && m.contains("unterminated")),
            "{msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 2") && m.contains("invalid value"))
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 3") && m.contains("unterminated array"))
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 5") && m.contains("duplicate key"))
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 6") && m.contains("invalid value"))
        );
    }

    #[test]
    fn density_and_chrome_toggles_validate() {
        let (cfg, msgs) =
            parse("density = \"Slim\"\nshow_command_bar = false\nshow_status_rail = false\n");
        assert!(msgs.is_empty(), "{msgs:?}");
        assert_eq!(cfg.density, "slim");
        assert!(!cfg.show_command_bar);
        assert!(!cfg.show_status_rail);

        let (cfg, msgs) = parse("density = \"tiny\"\ndensity = 5\nshow_command_bar = \"no\"\n");
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 1") && m.contains("comfortable") && m.contains("slim")),
            "{msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 2") && m.contains("duplicate")),
            "{msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 3") && m.contains("true or false")),
            "{msgs:?}"
        );
        assert_eq!(cfg.density, "comfortable");
        assert!(cfg.show_command_bar);
        assert!(cfg.show_status_rail);

        let (_cfg, msgs) = parse("density = 5\n");
        assert!(msgs.iter().any(|m| m.contains("must be a string")));
    }

    #[test]
    fn persist_sessions_toggle_validates() {
        let (cfg, msgs) = parse("");
        assert!(msgs.is_empty());
        assert!(cfg.persist_sessions);
        let (cfg, msgs) = parse("persist_sessions = false\n");
        assert!(msgs.is_empty(), "{msgs:?}");
        assert!(!cfg.persist_sessions);
        let (cfg, msgs) = parse("persist_sessions = \"yes\"\n");
        assert!(msgs.iter().any(|m| m.contains("true or false")), "{msgs:?}");
        assert!(cfg.persist_sessions);
    }

    #[test]
    fn settings_of_the_old_look_are_ignored_with_one_message() {
        let (cfg, msgs) = parse(
            "splash = false\ncorner = \"chamfer\"\nfont_size = 15\n[keys]\n\"alt+t\" = \"cycle-theme\"\n\"alt+z\" = \"zoom\"\n[theme]\nname = \"cyan\"\nprimary = 7\n",
        );
        assert_eq!(
            msgs,
            ["ignored settings that no longer exist: splash, corner, alt+t, [theme]"],
        );
        // Everything else in the file still applies.
        assert_eq!(cfg.font_size, 15.0);
        assert_eq!(cfg.keys.len(), 1);
    }

    #[test]
    fn reduced_motion_parses_and_validates() {
        let (cfg, msgs) = parse("reduced_motion = true\n");
        assert!(msgs.is_empty(), "{msgs:?}");
        assert!(cfg.reduced_motion);
        assert!(!Config::default().reduced_motion);

        let (cfg, msgs) = parse("reduced_motion = \"yes\"\n");
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 1") && m.contains("true or false")),
            "{msgs:?}"
        );
        assert!(!cfg.reduced_motion);
    }

    #[test]
    fn quake_hotkey_defaults_parses_and_validates() {
        assert_eq!(Config::default().quake_hotkey, "ctrl+alt+backquote");
        let (cfg, msgs) = parse("quake_hotkey = \"  cmd+shift+space  \"\n");
        assert!(msgs.is_empty(), "{msgs:?}");
        assert_eq!(cfg.quake_hotkey, "cmd+shift+space");

        let (cfg, msgs) = parse("quake_hotkey = \"\"\n");
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 1") && m.contains("must not be empty")),
            "{msgs:?}"
        );
        assert_eq!(cfg.quake_hotkey, "ctrl+alt+backquote");

        let (_, msgs) = parse("quake_hotkey = 5\n");
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 1") && m.contains("must be a string")),
            "{msgs:?}"
        );
    }

    #[test]
    fn unknown_key_binding_actions_are_reported() {
        let (cfg, msgs) = parse("[keys]\n\"alt+1\" = \"workspace 0\"\n\"alt+2\" = \"zoom\"\n");
        assert!(
            msgs.iter()
                .any(|m| m.contains("line 2") && m.contains("unknown action")),
            "{msgs:?}"
        );
        assert!(!cfg.keys.contains_key("alt+1"));
        assert_eq!(cfg.keys.get("alt+2").map(String::as_str), Some("zoom"));
    }

    #[test]
    fn a_setting_that_cannot_be_read_stays_as_it_was() {
        let old = Config {
            font_size: 20.0,
            density: "slim".into(),
            ..Config::default()
        };
        let (cfg, msgs) = parse_over("font_size = oops\ndensity = 7\n", &old);
        assert_eq!(
            (cfg.font_size, cfg.density.as_str(), msgs.len()),
            (20.0, "slim", 2)
        );
        // What is no longer in the file goes back to its default.
        let (cfg, msgs) = parse_over("", &old);
        assert_eq!((cfg, msgs.len()), (Config::default(), 0));
    }

    #[test]
    fn load_from_missing_file_is_defaults() {
        let missing = std::env::temp_dir().join("halo-config-does-not-exist-xyz.toml");
        let (cfg, msgs) = load_from(&missing);
        assert_eq!(cfg, Config::default());
        assert!(msgs.is_empty());
    }

    #[test]
    fn load_from_reads_a_real_file() {
        let path =
            std::env::temp_dir().join(format!("halo-config-test-{}.toml", std::process::id()));
        std::fs::write(&path, "font_size = 16\nbell = false\n").expect("write temp config");
        let (cfg, msgs) = load_from(&path);
        let _ = std::fs::remove_file(&path);
        assert!(msgs.is_empty(), "{msgs:?}");
        assert_eq!(cfg.font_size, 16.0);
        assert!(!cfg.bell);
        assert_eq!(cfg.scrollback, 4000);
    }

    #[test]
    fn what_cannot_be_read_stays_as_it_was() {
        let good =
            "agents = [\"aider\"]\nworkspace_names = [\"x\"]\n[keys]\n\"alt+t\" = \"zoom\"\n";
        let (old, messages) = parse(good);
        assert!(messages.is_empty());
        let bad = "agents = 5\nworkspace_names = [\n[keys]\n\"alt+t\" = \"zomm\"\n";
        let (new, messages) = parse_over(bad, &old);
        assert_eq!(messages.len(), 3, "{messages:?}");
        assert!(new == old);
    }

    #[test]
    fn a_theme_can_have_keys_and_an_old_one_is_passed_over() {
        let text = "[keys]\n\"alt+t\" = \"theme nord\"\n\"alt+u\" = \"theme cyberpunk\"\n";
        let (config, messages) = parse(text);
        assert_eq!(config.keys.len(), 1);
        assert!(messages.len() == 1 && messages[0].contains("alt+u"));
    }

    #[test]
    fn a_list_can_go_over_several_lines() {
        let text = "agents = [ # mine\n  \"a ] b\", # one\n\n  \"c\",\n]\nbell = false\n";
        let (config, messages) = parse(text);
        assert!(messages.is_empty(), "{messages:?}");
        assert_eq!(config.agents, ["a ] b", "c"]);
        assert!(!config.bell);
    }

    #[test]
    fn a_hotkey_that_cannot_work_is_refused() {
        for good in [DEFAULT_QUAKE_HOTKEY, "cmd+shift+space", "f9"] {
            assert!(settings::hotkey(good).is_ok(), "{good}");
        }
        for bad in ["ctrl+foo", "q", "ctrl+", " "] {
            assert!(settings::hotkey(bad).is_err(), "{bad}");
        }
    }
}
