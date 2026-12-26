//! Halo's own icons, for what the theme's set has no drawing for or draws with round corners.
//! All are square-cut, one pixel wide and on the pixel grid of a 16 point box.

use rune::Icon;

macro_rules! icon {
    ($name:ident, $lines:literal) => {
        pub static $name: Icon = Icon {
            name: concat!("halo-", stringify!($name)),
            view: 16.0,
            body: concat!(
                "<path d=\"",
                $lines,
                "\" stroke=\"currentColor\" stroke-linecap=\"square\"/>"
            ),
        };
    };
    // What to stroke, and what to fill.
    ($name:ident, $lines:literal, $fill:literal) => {
        pub static $name: Icon = Icon {
            name: concat!("halo-", stringify!($name)),
            view: 16.0,
            body: concat!(
                "<path d=\"",
                $lines,
                "\" stroke=\"currentColor\" stroke-linecap=\"square\"/><path d=\"",
                $fill,
                "\" fill=\"currentColor\"/>"
            ),
        };
    };
    ($name:ident, fill $fill:literal) => {
        pub static $name: Icon = Icon {
            name: concat!("halo-", stringify!($name)),
            view: 16.0,
            body: concat!("<path d=\"", $fill, "\" fill=\"currentColor\"/>"),
        };
    };
}

// Halo's mark: a cursor with a ring around it, as around the pane that has the keys. `build.rs`
// draws the same one for the icon of the program.
icon!(MARK, "M1.5 1.5H14.5V14.5H1.5Z", "M5 4H11V12H5Z");

// Sections of the settings.
icon!(TEXT, "M3.5 5.5V2.5H12.5V5.5M8 3V13M6.5 13.5H9.5");
icon!(
    WINDOW,
    "M1.5 2.5H14.5V13.5H1.5ZM2 6.5H14",
    "M3 4H4V5H3ZM5 4H6V5H5Z"
);
icon!(
    WORKSPACES,
    "M2.5 2.5H6.5V6.5H2.5ZM9.5 2.5H13.5V6.5H9.5ZM2.5 9.5H6.5V13.5H2.5Z",
    "M9 9H14V14H9Z"
);
icon!(
    SESSION,
    "M13.5 7.5V13.5H2.5V4.5H10M8.5 2.5L10.5 4.5L8.5 6.5"
);
icon!(
    TERMINAL,
    "M1.5 2.5H14.5V13.5H1.5ZM4.5 5.5L7 8L4.5 10.5M8.5 10.5H11.5"
);
icon!(
    CLIPBOARD,
    "M5 3.5H3.5V14.5H12.5V3.5H11M5.5 1.5H10.5V5.5H5.5Z"
);
icon!(
    BELL,
    "M4.5 11V5.5L6.5 3.5H9.5L11.5 5.5V11M2.5 11.5H13.5M7 13.5H9"
);
icon!(
    KEYBOARD,
    "M1.5 3.5H14.5V12.5H1.5Z",
    "M4 6H5V7H4ZM6 6H7V7H6ZM9 6H10V7H9ZM11 6H12V7H11ZM4 9H12V10H4Z"
);

// Single settings.
icon!(
    TEXT_SIZE,
    "M1.5 4.5V2.5H9.5V4.5M5.5 3V13.5M10.5 9.5V8.5H14.5V9.5M12.5 9V13.5"
);
icon!(
    LINE_HEIGHT,
    "M3.5 2.5V13.5M1.5 4.5L3.5 2.5L5.5 4.5M1.5 11.5L3.5 13.5L5.5 11.5M8.5 4.5H14.5M8.5 8.5H14.5M8.5 12.5H14.5"
);
icon!(CARET, "M5.5 2.5H9.5M7.5 3V13M5.5 13.5H9.5");
icon!(
    ROWS,
    "M2.5 2.5H13.5V5.5H2.5ZM2.5 10.5H13.5V13.5H2.5Z",
    "M2 7H14V9H2Z"
);
icon!(STATUS_BAR, "M1.5 2.5H14.5V13.5H1.5Z", "M3 10H13V12H3Z");
icon!(
    BRANCH,
    "M4.5 5.5V10.5M11.5 7.5V8.5H5",
    "M3 2H6V5H3ZM3 11H6V14H3ZM10 4H13V7H10Z"
);
icon!(PULSE, "M1.5 8.5H4.5L6.5 3.5L9.5 12.5L11.5 8.5H14.5");
icon!(MOTION, "M3.5 4L7.5 8L3.5 12M8.5 4L12.5 8L8.5 12");
icon!(TABS, "M1.5 13.5V2.5H6.5V5.5H14.5V13.5ZM9 2.5H14.5V3");
icon!(TABS_TOP, "M1.5 2.5H14.5V13.5H1.5Z", "M3 4H13V6H3Z");
icon!(TABS_SIDE, "M1.5 2.5H14.5V13.5H1.5Z", "M3 4H6V12H3Z");
icon!(
    LIST,
    "M7.5 3.5H13.5M7.5 8.5H13.5M7.5 12.5H13.5",
    "M2 2H5V5H2ZM2 7H5V10H2ZM2 11.5H5V14H2Z"
);
icon!(
    WIDTH,
    "M2 7.5H14M4.5 4.5L1.5 7.5L4.5 10.5M11.5 4.5L14.5 7.5L11.5 10.5"
);
icon!(PLAY, "M2.5 2.5H13.5V13.5H2.5Z", "M6 5L11 8L6 11Z");
icon!(
    SAVE,
    "M2.5 2.5H11.5L13.5 4.5V13.5H2.5ZM5.5 3V5.5H10.5V3M5.5 13V9.5H10.5V13"
);
icon!(CLOSE_BOX, "M2.5 2.5H13.5V13.5H2.5ZM6 6L10 10M10 6L6 10");
icon!(
    LINKED,
    "M1.5 5.5H5.5V9.5H1.5ZM10.5 5.5H14.5V9.5H10.5ZM6 7.5H10"
);
icon!(
    SCROLL,
    "M2.5 3.5H8.5M2.5 7.5H8.5M2.5 11.5H8.5M12.5 13.5V3M10.5 4.5L12.5 2.5L14.5 4.5"
);
icon!(
    FOLD,
    "M1.5 7.5H13.5M5.5 2.5L7.5 4.5L9.5 2.5M5.5 12.5L7.5 10.5L9.5 12.5"
);
icon!(
    PENCIL,
    "M10.5 2.5L13.5 5.5L5.5 13.5H2.5V10.5ZM8.5 4.5L11.5 7.5"
);
icon!(
    CODE,
    "M4.5 4.5L1.5 7.5L4.5 10.5M11.5 4.5L14.5 7.5L11.5 10.5M9 3.5L7 11.5"
);
icon!(COPY, "M5.5 5.5H13.5V13.5H5.5ZM10.5 5V2.5H2.5V10.5H5");
icon!(
    WARNING,
    "M8 2.5L14.5 13.5H1.5ZM8 7V9.5",
    "M7.5 11H8.5V12H7.5Z"
);
icon!(
    CLIPBOARD_TEXT,
    "M5 3.5H3.5V14.5H12.5V3.5H11M5.5 1.5H10.5V4.5H5.5ZM6 8.5H10M6 11.5H10"
);
icon!(
    INBOX,
    "M1.5 9.5L3.5 2.5H12.5L14.5 9.5V13.5H1.5ZM2 9.5H5.5V11.5H10.5V9.5H14"
);
icon!(
    PALETTE,
    "M2.5 2.5H13.5V13.5H2.5ZM2.5 8H13.5M8 2.5V13.5",
    "M8 2.5H13.5V8H8ZM2.5 8H8V13.5H2.5Z"
);
icon!(PROMPT, "M3 4L7 8L3 12M8.5 12H13.5");
icon!(CHECK, "M3 8.5L6.5 12L13 4.5");
icon!(CLOCK, "M2.5 2.5H13.5V13.5H2.5ZM7.5 5.5V8.5H10.5");
icon!(
    CHIP,
    "M3.5 3.5H12.5V12.5H3.5ZM6 1.5V3.5M10 1.5V3.5M6 12.5V14.5M10 12.5V14.5M1.5 6H3.5M1.5 10H3.5M12.5 6H14.5M12.5 10H14.5",
    "M6.5 6.5H9.5V9.5H6.5Z"
);
icon!(
    MONITOR,
    "M1.5 2.5H14.5V10.5H1.5ZM5.5 13.5H10.5",
    "M7 11H9V13H7Z"
);
icon!(
    SOUND,
    "M2.5 6.5H4.5L8.5 3.5V12.5L4.5 9.5H2.5ZM11.5 6.5V9.5M13.5 4.5V11.5"
);
icon!(
    SLIDERS,
    "M1.5 4.5H14.5M1.5 11.5H14.5",
    "M9 3H12V6H9ZM4 10H7V13H4Z"
);
icon!(KEY_CAP, "M2.5 2.5H13.5V13.5H2.5ZM6.5 5.5V10.5H9.5");
icon!(BOLT, "M9.5 1.5L3.5 9.5H7.5L6.5 14.5L12.5 6.5H8.5Z");
icon!(DROP_DOWN, "M1.5 2.5H14.5M8 5.5V13M4.5 10L8 13.5L11.5 10");
icon!(
    HIDE,
    "M1.5 8L5.5 4.5H10.5L14.5 8L10.5 11.5H5.5ZM3.5 13.5L12.5 2.5"
);

// Choices.
icon!(CURSOR_BLOCK, fill "M4 3H12V13H4Z");
icon!(CURSOR_BAR, fill "M7 3H9V13H7Z");
icon!(CURSOR_UNDERLINE, fill "M3 11H13V13H3Z");
icon!(
    LINES,
    "M2.5 3.5H13.5M5.5 6.5H13.5M5.5 9.5H13.5M2.5 12.5H10.5"
);
icon!(LOOSE, "M2.5 3.5H13.5M2.5 8.5H13.5M2.5 13.5H13.5");
icon!(TIGHT, "M2.5 5.5H13.5M2.5 8.5H13.5M2.5 11.5H13.5");

// Buttons.
icon!(RESET, "M5.5 2.5L2.5 5.5L5.5 8.5M3 5.5H13.5V12.5H6.5");
icon!(LEFT, "M10.5 3.5L5.5 8L10.5 12.5");
icon!(RIGHT, "M5.5 3.5L10.5 8L5.5 12.5");
icon!(UP, "M8 13V3.5M3.5 7.5L8 3L12.5 7.5");
icon!(
    NEW_FOLDER,
    "M8 12.5H1.5V3.5H6.5L8.5 5.5H14.5V7M12.5 9.5V14.5M10 12.5H15"
);
icon!(HOME, "M2.5 7.5L8 2.5L13.5 7.5V13.5H9.5V9.5H6.5V13.5H2.5Z");
icon!(
    DRIVE,
    "M1.5 4.5H14.5V11.5H1.5Z",
    "M11 7H12V9H11ZM4 7H8V9H4Z"
);
icon!(DOWNLOAD, "M8 2.5V9.5M4.5 6.5L8 10L11.5 6.5M2.5 13.5H13.5");
icon!(
    PICTURE,
    "M1.5 2.5H14.5V13.5H1.5ZM2 11.5L6 7.5L9 10.5L11 8.5L14 11.5",
    "M10 4H12V6H10Z"
);
icon!(FILE, "M3.5 1.5H9.5L12.5 4.5V14.5H3.5ZM9.5 2V4.5H12");

// What panes hold.
icon!(FOLDER, "M1.5 3.5H6.5L8.5 5.5H14.5V12.5H1.5Z");
icon!(
    FOLDER_OPEN,
    "M1.5 12.5V3.5H6.5L8.5 5.5H12.5V7.5M1.5 12.5L4 7.5H15L12.5 12.5Z"
);
icon!(
    CHECKS,
    "M2 4.5L3.5 6L6 3.5M9 4.5H14.5M2 11.5L3.5 13L6 10.5M9 11.5H14.5"
);
icon!(
    BOARD,
    "M1.5 2.5H4.5V13.5H1.5ZM6.5 2.5H9.5V9.5H6.5ZM11.5 2.5H14.5V6.5H11.5Z"
);
icon!(TABLE, "M1.5 2.5H14.5V13.5H1.5ZM2 6.5H14M6.5 7V13");

/// The icon of a section of the settings.
pub fn section(title: &str) -> &'static Icon {
    match title {
        "Theme" => &PALETTE,
        "Prompt" => &PROMPT,
        "Text" => &TEXT,
        "Workspaces" => &WORKSPACES,
        "Session" => &SESSION,
        "Shell" => &TERMINAL,
        "Clipboard" => &CLIPBOARD,
        "Notices" => &BELL,
        "Keys" => &KEYBOARD,
        _ => &WINDOW,
    }
}

/// The icon of a setting. A test checks that each has one.
pub fn setting(key: &str) -> Option<&'static Icon> {
    Some(match key {
        "theme" => &PALETTE,
        "prompt" => &PROMPT,
        "font_size" => &TEXT_SIZE,
        "line_height" => &LINE_HEIGHT,
        "cursor" => &CARET,
        "density" => &ROWS,
        "renderer" => &CHIP,
        "show_status_rail" => &STATUS_BAR,
        "git_branch" => &BRANCH,
        "meters" => &PULSE,
        "reduced_motion" => &MOTION,
        "show_command_bar" => &TABS,
        "tabs" => &TABS_SIDE,
        "tabs_show" => &LIST,
        "tabs_width" => &WIDTH,
        "persist_sessions" => &SESSION,
        "keep_running" => &PLAY,
        "save_output" => &SAVE,
        "confirm_close" => &CLOSE_BOX,
        "shell" => &TERMINAL,
        "shell_integration" => &LINKED,
        "scrollback" => &SCROLL,
        "fold_output" => &FOLD,
        "editor" => &PENCIL,
        "tidy_files" => &LINES,
        "control" => &CODE,
        "copy_on_select" => &COPY,
        "paste_warning" => &WARNING,
        "program_clipboard" => &CLIPBOARD_TEXT,
        "notify" => &INBOX,
        "notify_after" => &CLOCK,
        "desktop_notifications" => &MONITOR,
        "bell" => &SOUND,
        "key_preset" => &SLIDERS,
        "leader" => &KEY_CAP,
        "quake_hotkey" => &BOLT,
        "quake_window" => &DROP_DOWN,
        "quake_autohide" => &HIDE,
        _ => return None,
    })
}

/// The icon of one choice of a setting, for those that can be drawn.
pub fn choice(key: &str, choice: &str) -> Option<&'static Icon> {
    Some(match (key, choice) {
        ("cursor", "block") => &CURSOR_BLOCK,
        ("cursor", "bar") => &CURSOR_BAR,
        ("cursor", "underline") => &CURSOR_UNDERLINE,
        ("density", "comfortable") => &LOOSE,
        ("density", "slim") => &TIGHT,
        ("tabs", "horizontal") => &TABS_TOP,
        ("tabs", "vertical") => &TABS_SIDE,
        _ => return None,
    })
}

/// The icon of what a pane holds, by [`crate::block::Block::kind`].
pub fn pane(kind: Option<&str>) -> &'static Icon {
    match kind {
        None => &TERMINAL,
        Some("files" | "browse") => &FOLDER,
        Some("git") => &BRANCH,
        Some("tasks") => &CHECKS,
        Some("board") => &BOARD,
        Some("output") => &TABLE,
        Some(_) => &FILE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::settings::GROUPS;

    #[test]
    fn every_setting_has_an_icon_of_its_own() {
        let mut names = Vec::new();
        for setting in GROUPS.iter().flat_map(|(_, list)| list.iter()) {
            let icon = super::setting(setting.key);
            let name = icon
                .unwrap_or_else(|| panic!("{} has no icon", setting.key))
                .name;
            assert!(!names.contains(&name), "{name} is used twice");
            names.push(name);
        }
        for (title, _) in GROUPS.iter().filter(|(title, _)| *title != "Window") {
            assert_ne!(section(title).name, WINDOW.name, "{title} has no icon");
        }
    }
}
