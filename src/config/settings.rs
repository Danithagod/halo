//! The list of settings: what each is called, what it may hold and when it applies. The parser,
//! the settings page and the check of the README all go by it.

use super::{Config, DEFAULT_LEADER, DEFAULT_QUAKE_HOTKEY, Value};
use crate::keymap::{Chord, PRESETS};

/// How to get at a field.
pub struct Field<T: 'static> {
    pub get: fn(&Config) -> &T,
    put: fn(&mut Config) -> &mut T,
}

macro_rules! field {
    ($name:ident) => {
        Field {
            get: |c| &c.$name,
            put: |c| &mut c.$name,
        }
    };
}

pub enum Kind {
    Switch(Field<bool>),
    Size {
        field: Field<f32>,
        min: f32,
        max: f32,
        step: f32,
    },
    Count {
        field: Field<usize>,
        min: usize,
        max: usize,
        step: usize,
        unit: &'static str,
    },
    Choice {
        field: Field<String>,
        of: &'static [&'static str],
    },
    Text {
        field: Field<String>,
        check: fn(&str) -> Result<String, String>,
        empty: &'static str,
    },
}

/// When a change takes effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Now,
    NewPanes,
    Restart,
}

pub struct Setting {
    pub key: &'static str,
    pub label: &'static str,
    pub about: &'static str,
    pub kind: Kind,
    pub when: When,
}

fn plain(text: &str) -> Result<String, String> {
    Ok(text.trim().to_string())
}

fn leader(text: &str) -> Result<String, String> {
    match Chord::parse(text)? {
        chord if chord.leader || chord.types() => Err(format!("needs a key like {DEFAULT_LEADER}")),
        chord => Ok(chord.to_string()),
    }
}

pub(super) fn hotkey(text: &str) -> Result<String, String> {
    match text.trim() {
        "" => Err("must not be empty".into()),
        text => match text.parse::<rune::Shortcut>() {
            Ok(keys) if keys.require_modifier().is_ok() => Ok(text.to_string()),
            _ => Err(format!("needs keys like {DEFAULT_QUAKE_HOTKEY}")),
        },
    }
}

const fn switch(
    key: &'static str,
    label: &'static str,
    about: &'static str,
    field: Field<bool>,
) -> Setting {
    Setting {
        key,
        label,
        about,
        kind: Kind::Switch(field),
        when: When::Now,
    }
}

/// The least and the greatest width of the vertical tabs.
pub const TABS_WIDTH: [usize; 2] = [120, 480];

/// The setting with a page of its own.
pub const THEME: &str = "theme";
pub const PROMPT: &str = "prompt";

/// Every setting there is a control for, by group.
/// The section with a way to the keys of every action.
pub const KEYS: &str = "Keys";

pub static GROUPS: &[(&str, &[Setting])] = &[
    (
        "Theme",
        &[Setting {
            key: THEME,
            label: "Theme",
            about: "The colors of everything",
            kind: Kind::Choice {
                field: field!(theme),
                of: &crate::theme::NAMES,
            },
            when: When::Now,
        }],
    ),
    (
        "Prompt",
        &[Setting {
            key: PROMPT,
            label: "Prompt",
            about: "How terminals ask for a command",
            kind: Kind::Choice {
                field: field!(prompt),
                of: &crate::prompt::NAMES,
            },
            when: When::Now,
        }],
    ),
    (
        "Text",
        &[
            Setting {
                key: "font_size",
                label: "Text size",
                about: "Of terminals and files",
                kind: Kind::Size {
                    field: field!(font_size),
                    min: 8.0,
                    max: 32.0,
                    step: 0.5,
                },
                when: When::Now,
            },
            Setting {
                key: "line_height",
                label: "Line height",
                about: "Grows and shrinks with the zoom keys",
                kind: Kind::Size {
                    field: field!(line_height),
                    min: 12.0,
                    max: 48.0,
                    step: 0.5,
                },
                when: When::Now,
            },
            Setting {
                key: "cursor",
                label: "Cursor",
                about: "Until a program picks its own",
                kind: Kind::Choice {
                    field: field!(cursor),
                    of: &["block", "bar", "underline"],
                },
                when: When::Now,
            },
        ],
    ),
    (
        "Window",
        &[
            Setting {
                key: "density",
                label: "Density",
                about: "Height of the bars and headers",
                kind: Kind::Choice {
                    field: field!(density),
                    of: &["comfortable", "slim"],
                },
                when: When::Now,
            },
            Setting {
                key: "renderer",
                label: "Drawn by",
                about: "Graphics is smoother in 4K windows",
                kind: Kind::Choice {
                    field: field!(renderer),
                    of: &["processor", "graphics"],
                },
                when: When::Restart,
            },
            switch(
                "show_status_rail",
                "Status bar",
                "At the bottom",
                field!(show_status_rail),
            ),
            switch(
                "git_branch",
                "Git branch",
                "In the headers of terminals",
                field!(git_branch),
            ),
            switch(
                "meters",
                "Processor and memory",
                "In the status bar",
                field!(meters),
            ),
            switch(
                "reduced_motion",
                "Reduce motion",
                "Nothing slides or fades",
                field!(reduced_motion),
            ),
        ],
    ),
    (
        "Workspaces",
        &[
            switch(
                "show_command_bar",
                "Workspace tabs",
                "Off leaves only the workspace's name",
                field!(show_command_bar),
            ),
            Setting {
                key: "tabs",
                label: "Direction",
                about: "In the titlebar, or down the side",
                kind: Kind::Choice {
                    field: field!(tabs),
                    of: &["horizontal", "vertical"],
                },
                when: When::Now,
            },
            Setting {
                key: "tabs_show",
                label: "Vertical tabs show",
                about: "How much of each workspace",
                kind: Kind::Choice {
                    field: field!(tabs_show),
                    of: &["names", "details", "panes"],
                },
                when: When::Now,
            },
            Setting {
                key: "tabs_width",
                label: "Width of vertical tabs",
                about: "Dragging their edge changes it too",
                kind: Kind::Count {
                    field: field!(tabs_width),
                    min: TABS_WIDTH[0],
                    max: TABS_WIDTH[1],
                    step: 8,
                    unit: "pt",
                },
                when: When::Now,
            },
        ],
    ),
    (
        "Session",
        &[
            switch(
                "persist_sessions",
                "Reopen workspaces",
                "With their panes and folders, at the next start",
                field!(persist_sessions),
            ),
            Setting {
                key: "keep_running",
                label: "Keep programs running",
                about: "In the background, when the window closes",
                kind: Kind::Switch(field!(keep_running)),
                when: When::NewPanes,
            },
            Setting {
                key: "save_output",
                label: "Save output",
                about: "On disk, for the next start; it can hold secrets",
                kind: Kind::Count {
                    field: field!(save_output),
                    min: 0,
                    max: 10_000,
                    step: 500,
                    unit: "lines",
                },
                when: When::Now,
            },
            switch(
                "confirm_close",
                "Ask before closing",
                "While a command is running",
                field!(confirm_close),
            ),
        ],
    ),
    (
        "Shell",
        &[
            Setting {
                key: "shell",
                label: "Shell",
                about: "The program new terminals start",
                kind: Kind::Text {
                    field: field!(shell),
                    check: plain,
                    empty: "found by itself",
                },
                when: When::NewPanes,
            },
            Setting {
                key: "shell_integration",
                label: "Shell integration",
                about: "Shells report their folder and commands",
                kind: Kind::Switch(field!(shell_integration)),
                when: When::NewPanes,
            },
            Setting {
                key: "scrollback",
                label: "Scrollback",
                about: "Output each terminal keeps",
                kind: Kind::Count {
                    field: field!(scrollback),
                    min: 100,
                    max: 100_000,
                    step: 1000,
                    unit: "lines",
                },
                when: When::NewPanes,
            },
            Setting {
                key: "fold_output",
                label: "Fold long output",
                about: "Of finished commands. 0 never folds",
                kind: Kind::Count {
                    field: field!(fold_output),
                    min: 0,
                    max: 1_000_000,
                    step: 10,
                    unit: "lines",
                },
                when: When::Now,
            },
            Setting {
                key: "editor",
                label: "Editor",
                about: "Opens files. {file} and {line} are filled in",
                kind: Kind::Text {
                    field: field!(editor),
                    check: plain,
                    empty: "the system's own",
                },
                when: When::Now,
            },
            switch(
                "tidy_files",
                "Tidy up Markdown files",
                "Once you stop writing in one, as notes always are",
                field!(tidy_files),
            ),
            Setting {
                key: "control",
                label: "Command line control",
                about: "Lets programs inside use halo run, halo ls",
                kind: Kind::Switch(field!(control)),
                when: When::Restart,
            },
        ],
    ),
    (
        "Clipboard",
        &[
            switch(
                "copy_on_select",
                "Copy on select",
                "As soon as text is selected with the mouse",
                field!(copy_on_select),
            ),
            switch(
                "paste_warning",
                "Ask before pasting",
                "Text that would run line by line, or a lot of it",
                field!(paste_warning),
            ),
            Setting {
                key: "program_clipboard",
                label: "Programs may copy",
                about: "When one sets the clipboard by itself",
                kind: Kind::Choice {
                    field: field!(program_clipboard),
                    of: &["allow", "ask", "deny"],
                },
                when: When::Now,
            },
        ],
    ),
    (
        "Notices",
        &[
            switch(
                "notify",
                "Notices",
                "From panes that are out of sight",
                field!(notify),
            ),
            Setting {
                key: "notify_after",
                label: "Long commands",
                about: "Tell when one that took this long has ended",
                kind: Kind::Count {
                    field: field!(notify_after),
                    min: 0,
                    max: 86_400,
                    step: 5,
                    unit: "s",
                },
                when: When::Now,
            },
            switch(
                "desktop_notifications",
                "On the desktop too",
                "While Halo isn't in front",
                field!(desktop_notifications),
            ),
            switch("bell", "Bell", "Mark panes in which it rang", field!(bell)),
        ],
    ),
    (
        KEYS,
        &[
            Setting {
                key: "key_preset",
                label: "Preset",
                about: "Your keys win",
                kind: Kind::Choice {
                    field: field!(key_preset),
                    of: PRESETS,
                },
                when: When::Now,
            },
            Setting {
                key: "leader",
                label: "Leader",
                about: "Pressed before the short keys",
                kind: Kind::Text {
                    field: field!(leader),
                    check: leader,
                    empty: "",
                },
                when: When::Now,
            },
            Setting {
                key: "quake_hotkey",
                label: "Quake console",
                about: "Works from any program",
                kind: Kind::Text {
                    field: field!(quake_hotkey),
                    check: hotkey,
                    empty: "",
                },
                when: When::Restart,
            },
            switch(
                "quake_window",
                "Console in its own window",
                "Over any program, not inside Halo",
                field!(quake_window),
            ),
            switch(
                "quake_autohide",
                "Hide the console window",
                "When another window gets the keyboard",
                field!(quake_autohide),
            ),
        ],
    ),
];

pub fn find(key: &str) -> Option<&'static Setting> {
    GROUPS
        .iter()
        .flat_map(|(_, list)| list.iter())
        .find(|s| s.key == key)
}

impl Setting {
    /// Put a value in. Returns a remark when it had to be changed to fit, or why it can't be.
    pub fn put(&self, config: &mut Config, value: &Value) -> Result<Option<String>, String> {
        let key = self.key;
        let number = match value {
            Value::Int(n) => Some(*n as f64),
            Value::Float(n) => Some(*n),
            _ => None,
        };
        match &self.kind {
            Kind::Switch(field) => match value {
                Value::Bool(on) => *(field.put)(config) = *on,
                _ => return Err(format!("`{key}` must be true or false")),
            },
            Kind::Size {
                field, min, max, ..
            } => {
                let Some(n) = number else {
                    return Err(format!("`{key}` must be a number"));
                };
                let fits = (n as f32).clamp(*min, *max);
                *(field.put)(config) = fits;
                if (fits - n as f32).abs() > f32::EPSILON {
                    return Ok(Some(format!("`{key}` clamped to {fits}")));
                }
            }
            Kind::Count {
                field, min, max, ..
            } => {
                let Value::Int(n) = value else {
                    return Err(format!("`{key}` must be an integer"));
                };
                let fits = (*n).clamp(*min as i64, *max as i64);
                *(field.put)(config) = fits as usize;
                if fits != *n {
                    return Ok(Some(format!("`{key}` clamped to {fits}")));
                }
            }
            Kind::Choice { field, of } => {
                let Value::Str(text) = value else {
                    return Err(format!("`{key}` must be a string"));
                };
                let text = text.trim().to_ascii_lowercase();
                if !of.contains(&text.as_str()) {
                    let list = of
                        .iter()
                        .map(|c| format!("\"{c}\""))
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(format!("`{key}` must be one of {list}"));
                }
                *(field.put)(config) = text;
            }
            Kind::Text { field, check, .. } => {
                let Value::Str(text) = value else {
                    return Err(format!("`{key}` must be a string"));
                };
                *(field.put)(config) = check(text).map_err(|e| format!("`{key}`: {e}"))?;
            }
        }
        Ok(None)
    }

    /// Take the value of another config.
    pub fn copy(&self, from: &Config, to: &mut Config) {
        match &self.kind {
            Kind::Switch(f) => *(f.put)(to) = *(f.get)(from),
            Kind::Size { field, .. } => *(field.put)(to) = *(field.get)(from),
            Kind::Count { field, .. } => *(field.put)(to) = *(field.get)(from),
            Kind::Choice { field, .. } | Kind::Text { field, .. } => {
                (field.put)(to).clone_from((field.get)(from));
            }
        }
    }

    /// The value as it is written in the file.
    pub fn literal(&self, config: &Config) -> String {
        match &self.kind {
            Kind::Switch(f) => (f.get)(config).to_string(),
            Kind::Size { field, .. } => (field.get)(config).to_string(),
            Kind::Count { field, .. } => (field.get)(config).to_string(),
            Kind::Choice { field, .. } | Kind::Text { field, .. } => {
                super::quoted((field.get)(config))
            }
        }
    }

    pub fn same(&self, a: &Config, b: &Config) -> bool {
        self.literal(a) == self.literal(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_listed_once_and_take_back_their_own_values() {
        let mut seen = Vec::new();
        let defaults = Config::default();
        for setting in GROUPS.iter().flat_map(|(_, list)| list.iter()) {
            assert!(
                !seen.contains(&setting.key),
                "{} is there twice",
                setting.key
            );
            seen.push(setting.key);
            let line = format!("{} = {}\n", setting.key, setting.literal(&defaults));
            let (config, messages) = super::super::parse(&line);
            assert_eq!((config, messages), (defaults.clone(), Vec::new()), "{line}");
        }
    }

    #[test]
    fn the_readme_names_every_setting() {
        let readme = include_str!("../../README.md");
        for setting in GROUPS.iter().flat_map(|(_, list)| list.iter()) {
            assert!(
                readme.contains(setting.key),
                "{} isn't in the README",
                setting.key
            );
        }
    }
}
