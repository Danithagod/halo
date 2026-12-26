//! Command palette: the single action list shared by the palette, config `[keys]` bindings
//! and key hints. Matching/ranking is pure; `app.rs` runs the chosen action.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use crate::prompt::STYLES;
use crate::theme::LOOKS;
use crate::tiling::Preset;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    SplitRight,
    SplitDown,
    ClosePane,
    ReopenClosed,
    ParkPane,
    FloatPane,
    FindPane,
    RenamePane,
    RestartPane,
    Zoom,
    Equalize,
    FocusLeft,
    FocusDown,
    FocusUp,
    FocusRight,
    FocusNext,
    ResizeLeft,
    ResizeDown,
    ResizeUp,
    ResizeRight,
    SwapPrev,
    SwapNext,
    BreakOut,
    /// Wait for the number of the workspace to move the pane to.
    MovePane,
    /// Move the active pane into workspace `n` (1-based; the next number creates a new one).
    MoveToWorkspace(usize),
    /// Go to workspace `n` (1-based).
    Workspace(usize),
    NewWorkspace,
    /// Save the workspace as a preset.
    SavePreset,
    /// The list of presets.
    Presets,
    /// Open the preset with this name.
    UsePreset(&'static str),
    CloseWorkspace,
    RenameWorkspace,
    NextWorkspace,
    PrevWorkspace,
    /// The workspace on screen changes places with the one before or after it.
    MoveWorkspaceBack,
    MoveWorkspaceForward,
    /// All workspaces at once.
    Overview,
    CycleLayout,
    /// Swap chrome density between comfortable and slim at runtime.
    ToggleDensity,
    /// Show or hide the workspace tabs.
    ToggleCommandBar,
    /// Workspace tabs in the titlebar, or down the side.
    ToggleTabs,
    /// Vertical tabs show names, then details, then panes.
    CycleTabsShow,
    /// Show or hide the status bar.
    ToggleStatusRail,
    /// Turn reduced motion on/off at runtime.
    ToggleMotion,
    /// Open/close the drop-down quake console (dedicated shell panel).
    ToggleQuake,
    Preset(Preset),
    /// Use one of [`crate::theme::LOOKS`].
    Theme(usize),
    /// Use one of [`crate::prompt::STYLES`].
    Prompt(usize),
    Find,
    /// Go to the prompt above, or below, what is on show.
    PrevPrompt,
    NextPrompt,
    ClearTerminal,
    OpenScrollback,
    NeedsYou,
    /// Go to the next agent that waits for an answer.
    NextAgent,
    StartAgent,
    /// Type the selected text into an agent.
    SendToAgent,
    Files,
    /// The directory explorer.
    Browse,
    OpenFile,
    Git,
    Tasks,
    Board,
    Note,
    TidyText,
    OutputTable,
    CopyOutput,
    CopyCommand,
    RunAgain,
    SelectOutput,
    FoldOutput,
    FontLarger,
    FontSmaller,
    FontReset,
    Copy,
    Paste,
    Palette,
    Settings,
    Keys,
    SettingsFile,
    ToggleHelp,
    Quit,
    QuitAll,
}

impl Action {
    /// Whether it changes the layout of a workspace, or what is focused in it.
    pub fn is_layout(self) -> bool {
        matches!(
            self,
            Action::SplitRight
                | Action::SplitDown
                | Action::ParkPane
                | Action::FloatPane
                | Action::Zoom
                | Action::Equalize
                | Action::FocusLeft
                | Action::FocusDown
                | Action::FocusUp
                | Action::FocusRight
                | Action::FocusNext
                | Action::ResizeLeft
                | Action::ResizeDown
                | Action::ResizeUp
                | Action::ResizeRight
                | Action::SwapPrev
                | Action::SwapNext
                | Action::BreakOut
                | Action::MovePane
                | Action::MoveToWorkspace(_)
                | Action::CycleLayout
                | Action::Preset(_)
        )
    }

    /// Every palette entry, in display order.
    pub fn all() -> Vec<Action> {
        let mut out = vec![
            Action::SplitRight,
            Action::SplitDown,
            Action::ClosePane,
            Action::ReopenClosed,
            Action::ParkPane,
            Action::FloatPane,
            Action::FindPane,
            Action::RenamePane,
            Action::RestartPane,
            Action::Zoom,
            Action::Equalize,
            Action::FocusLeft,
            Action::FocusDown,
            Action::FocusUp,
            Action::FocusRight,
            Action::FocusNext,
            Action::ResizeLeft,
            Action::ResizeDown,
            Action::ResizeUp,
            Action::ResizeRight,
            Action::SwapPrev,
            Action::SwapNext,
            Action::BreakOut,
            Action::MovePane,
        ];
        out.extend((1..=9).map(Action::MoveToWorkspace));
        out.extend((1..=9).map(Action::Workspace));
        out.extend([
            Action::NewWorkspace,
            Action::SavePreset,
            Action::Presets,
            Action::CloseWorkspace,
            Action::RenameWorkspace,
            Action::NextWorkspace,
            Action::PrevWorkspace,
            Action::MoveWorkspaceBack,
            Action::MoveWorkspaceForward,
            Action::Overview,
            Action::CycleLayout,
            Action::ToggleDensity,
            Action::ToggleCommandBar,
            Action::ToggleTabs,
            Action::CycleTabsShow,
            Action::ToggleStatusRail,
            Action::ToggleMotion,
        ]);
        out.extend(Preset::CYCLE.into_iter().map(Action::Preset));
        out.extend((0..LOOKS.len()).map(Action::Theme));
        out.extend((0..STYLES.len()).map(Action::Prompt));
        out.extend([
            Action::Find,
            Action::PrevPrompt,
            Action::NextPrompt,
            Action::ClearTerminal,
            Action::OpenScrollback,
            Action::NeedsYou,
            Action::NextAgent,
            Action::StartAgent,
            Action::SendToAgent,
            Action::Files,
            Action::Browse,
            Action::OpenFile,
            Action::Git,
            Action::Tasks,
            Action::Board,
            Action::Note,
            Action::TidyText,
            Action::OutputTable,
            Action::CopyOutput,
            Action::CopyCommand,
            Action::RunAgain,
            Action::SelectOutput,
            Action::FoldOutput,
            Action::FontLarger,
            Action::FontSmaller,
            Action::FontReset,
            Action::ToggleQuake,
            Action::Copy,
            Action::Paste,
            Action::Palette,
            Action::Settings,
            Action::Keys,
            Action::SettingsFile,
            Action::ToggleHelp,
            Action::Quit,
            Action::QuitAll,
        ]);
        out
    }

    /// How well a search finds it, by its title or by what else it may be called.
    pub fn score(self, query: &str) -> Option<u32> {
        let also = match self {
            Action::Browse => "File explorer, folder browser",
            Action::Theme(_) => "Color scheme",
            Action::Prompt(_) => "Oh My Posh style, Starship",
            _ => "",
        };
        fuzzy_score(query, &self.label()).or_else(|| Some(fuzzy_score(query, also)? + 100))
    }

    /// Palette title.
    pub fn label(self) -> String {
        match self {
            Action::SplitRight => "Split pane right".into(),
            Action::SplitDown => "Split pane down".into(),
            Action::ClosePane => "Close pane".into(),
            Action::ReopenClosed => "Reopen closed pane or workspace".into(),
            Action::ParkPane => "Park pane (keeps running)".into(),
            Action::FloatPane => "Float pane, or put it back".into(),
            Action::FindPane => "Go to pane".into(),
            Action::RenamePane => "Rename pane".into(),
            Action::RestartPane => "Restart pane".into(),
            Action::Zoom => "Toggle pane zoom".into(),
            Action::Equalize => "Equalize layout".into(),
            Action::FocusLeft => "Focus pane left".into(),
            Action::FocusDown => "Focus pane down".into(),
            Action::FocusUp => "Focus pane up".into(),
            Action::FocusRight => "Focus pane right".into(),
            Action::FocusNext => "Focus next pane".into(),
            Action::ResizeLeft => "Move divider left".into(),
            Action::ResizeDown => "Move divider down".into(),
            Action::ResizeUp => "Move divider up".into(),
            Action::ResizeRight => "Move divider right".into(),
            Action::SwapPrev => "Swap pane backward".into(),
            Action::SwapNext => "Swap pane forward".into(),
            Action::BreakOut => "Break pane into new workspace".into(),
            Action::MovePane => "Move pane to a workspace by number".into(),
            Action::Workspace(n) => format!("Go to workspace {n}"),
            Action::CloseWorkspace => "Close workspace".into(),
            Action::Copy => "Copy the selection".into(),
            Action::Paste => "Paste".into(),
            Action::Palette => "Command palette".into(),
            Action::Settings => "Settings".into(),
            Action::Keys => "Keys: see and change them".into(),
            Action::SettingsFile => "Open the settings file".into(),
            Action::MoveToWorkspace(n) => format!("Move pane to workspace {n}"),
            Action::NewWorkspace => "New workspace".into(),
            Action::SavePreset => "Save workspace as a preset".into(),
            Action::Presets => "Open a workspace preset".into(),
            Action::UsePreset(name) => format!("Open preset: {name}"),
            Action::RenameWorkspace => "Rename workspace".into(),
            Action::NextWorkspace => "Next workspace".into(),
            Action::PrevWorkspace => "Previous workspace".into(),
            Action::MoveWorkspaceBack => "Move workspace back".into(),
            Action::MoveWorkspaceForward => "Move workspace forward".into(),
            Action::Overview => "Overview of all workspaces".into(),
            Action::CycleLayout => "Cycle layout preset".into(),
            Action::ToggleDensity => "Toggle density (comfortable/slim)".into(),
            Action::ToggleCommandBar => "Show or hide the workspace tabs".into(),
            Action::ToggleTabs => "Workspace tabs across the top, or down the side".into(),
            Action::CycleTabsShow => "Show more or less in vertical tabs".into(),
            Action::ToggleStatusRail => "Show or hide the status bar".into(),
            Action::ToggleMotion => "Toggle reduced motion".into(),
            Action::Preset(p) => format!("Layout: {}", p.name()),
            Action::Theme(i) => format!("Theme: {}", LOOKS[i].title),
            Action::Prompt(i) => format!("Prompt: {}", STYLES[i].title),
            Action::Find => "Find in terminal".into(),
            Action::PrevPrompt => "Go to the previous prompt".into(),
            Action::NextPrompt => "Go to the next prompt".into(),
            Action::ClearTerminal => "Clear screen and scrollback".into(),
            Action::OpenScrollback => "Open scrollback in editor".into(),
            Action::NeedsYou => "Show what needs you".into(),
            Action::NextAgent => "Go to the next waiting agent".into(),
            Action::StartAgent => "Start an agent beside this pane".into(),
            Action::SendToAgent => "Send the selection to an agent".into(),
            Action::Files => "Files pane".into(),
            Action::Browse => "Directory explorer".into(),
            Action::OpenFile => "Open a file by name".into(),
            Action::Git => "Git pane".into(),
            Action::Tasks => "Programs: processor, memory, end one".into(),
            Action::Board => "Board of TODO.md".into(),
            Action::Note => "Note for this workspace".into(),
            Action::TidyText => "Tidy up Markdown".into(),
            Action::OutputTable => "Output as a table".into(),
            Action::CopyOutput => "Copy output of a command".into(),
            Action::CopyCommand => "Copy a command".into(),
            Action::RunAgain => "Run a command again".into(),
            Action::SelectOutput => "Select output of a command".into(),
            Action::FoldOutput => "Fold output, or show it again".into(),
            Action::FontLarger => "Larger text".into(),
            Action::FontSmaller => "Smaller text".into(),
            Action::FontReset => "Reset text size".into(),
            Action::ToggleQuake => "Toggle quake console".into(),
            Action::ToggleHelp => "Help: the most used keys".into(),
            Action::Quit => "Quit Halo".into(),
            Action::QuitAll => "Quit and stop everything".into(),
        }
    }

    /// Stable config name (`[keys]` bindings use these; presets are `layout <name>`).
    pub fn name(self) -> String {
        match self {
            Action::SplitRight => "split-right".into(),
            Action::SplitDown => "split-down".into(),
            Action::ClosePane => "close-pane".into(),
            Action::ReopenClosed => "reopen-closed".into(),
            Action::ParkPane => "park-pane".into(),
            Action::FloatPane => "float-pane".into(),
            Action::FindPane => "find-pane".into(),
            Action::RenamePane => "rename-pane".into(),
            Action::RestartPane => "restart-pane".into(),
            Action::Zoom => "zoom".into(),
            Action::Equalize => "equalize".into(),
            Action::FocusLeft => "focus-left".into(),
            Action::FocusDown => "focus-down".into(),
            Action::FocusUp => "focus-up".into(),
            Action::FocusRight => "focus-right".into(),
            Action::FocusNext => "focus-next".into(),
            Action::ResizeLeft => "resize-left".into(),
            Action::ResizeDown => "resize-down".into(),
            Action::ResizeUp => "resize-up".into(),
            Action::ResizeRight => "resize-right".into(),
            Action::SwapPrev => "swap-prev".into(),
            Action::SwapNext => "swap-next".into(),
            Action::BreakOut => "break-out".into(),
            Action::MovePane => "move-pane".into(),
            Action::Workspace(n) => format!("workspace {n}"),
            Action::CloseWorkspace => "close-workspace".into(),
            Action::Copy => "copy".into(),
            Action::Paste => "paste".into(),
            Action::Palette => "palette".into(),
            Action::Settings => "settings".into(),
            Action::Keys => "keys".into(),
            Action::SettingsFile => "settings-file".into(),
            Action::MoveToWorkspace(n) => format!("move-to-workspace {n}"),
            Action::NewWorkspace => "new-workspace".into(),
            Action::SavePreset => "save-preset".into(),
            Action::Presets => "presets".into(),
            Action::UsePreset(name) => format!("preset {name}"),
            Action::RenameWorkspace => "rename-workspace".into(),
            Action::NextWorkspace => "next-workspace".into(),
            Action::PrevWorkspace => "prev-workspace".into(),
            Action::MoveWorkspaceBack => "move-workspace-back".into(),
            Action::MoveWorkspaceForward => "move-workspace-forward".into(),
            Action::Overview => "overview".into(),
            Action::CycleLayout => "cycle-layout".into(),
            Action::ToggleDensity => "toggle-density".into(),
            Action::ToggleCommandBar => "toggle-command-bar".into(),
            Action::ToggleTabs => "toggle-tabs".into(),
            Action::CycleTabsShow => "cycle-tabs-show".into(),
            Action::ToggleStatusRail => "toggle-status-rail".into(),
            Action::ToggleMotion => "toggle-motion".into(),
            Action::Preset(p) => format!("layout {}", p.name()),
            Action::Theme(i) => format!("theme {}", LOOKS[i].name),
            Action::Prompt(i) => format!("prompt {}", STYLES[i].name),
            Action::Find => "find".into(),
            Action::PrevPrompt => "previous-prompt".into(),
            Action::NextPrompt => "next-prompt".into(),
            Action::ClearTerminal => "clear".into(),
            Action::OpenScrollback => "open-scrollback".into(),
            Action::NeedsYou => "needs-you".into(),
            Action::NextAgent => "next-agent".into(),
            Action::StartAgent => "start-agent".into(),
            Action::SendToAgent => "send-to-agent".into(),
            Action::Files => "files".into(),
            Action::Browse => "browse".into(),
            Action::OpenFile => "open-file".into(),
            Action::Git => "git".into(),
            Action::Tasks => "tasks".into(),
            Action::Board => "board".into(),
            Action::Note => "note".into(),
            Action::TidyText => "tidy-text".into(),
            Action::OutputTable => "output-table".into(),
            Action::CopyOutput => "copy-output".into(),
            Action::CopyCommand => "copy-command".into(),
            Action::RunAgain => "run-again".into(),
            Action::SelectOutput => "select-output".into(),
            Action::FoldOutput => "fold-output".into(),
            Action::FontLarger => "font-larger".into(),
            Action::FontSmaller => "font-smaller".into(),
            Action::FontReset => "font-reset".into(),
            Action::ToggleQuake => "toggle-quake".into(),
            Action::ToggleHelp => "toggle-help".into(),
            Action::Quit => "quit".into(),
            Action::QuitAll => "quit-all".into(),
        }
    }

    /// Parse a config action name (case-insensitive; `layout <preset>` selects a preset).
    pub fn from_name(name: &str) -> Option<Action> {
        let norm = name.trim().to_ascii_lowercase();
        if let Some(rest) = norm.strip_prefix("layout ") {
            return Preset::from_name(rest).map(Action::Preset);
        }
        if let Some(rest) = norm.strip_prefix("move-to-workspace ") {
            let n: usize = rest.trim().parse().ok()?;
            return (1..=9).contains(&n).then_some(Action::MoveToWorkspace(n));
        }
        if let Some(name) = norm.strip_prefix("preset ") {
            return Some(Action::UsePreset(known(name.trim())));
        }
        Action::all().into_iter().find(|a| a.name() == norm)
    }

    /// Whether both do the same. The name of a preset can be written in capitals or not.
    pub fn same(self, other: Action) -> bool {
        match (self, other) {
            (Action::UsePreset(a), Action::UsePreset(b)) => a.eq_ignore_ascii_case(b),
            _ => self == other,
        }
    }
}

/// The name of a preset, kept for as long as Halo runs. There are only as many as were used.
pub fn known(name: &str) -> &'static str {
    static NAMES: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = names.get(name) {
        return known;
    }
    let name: &'static str = Box::leak(name.into());
    names.insert(name);
    name
}

/// Fuzzy subsequence score: lower is better, `None` when `query` is not a subsequence of
/// `text` (case-insensitive). The start of a word counts most; earlier matches and consecutive runs score better; the text
/// length breaks ties so shorter titles win.
pub fn fuzzy_score(query: &str, text: &str) -> Option<u32> {
    if query.is_empty() {
        return Some(0);
    }
    let length = text.chars().count() as u32 / 4;
    // The start of a word is what most people type.
    let lower = text.to_lowercase();
    let word = (lower.split(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .position(|w| w.starts_with(&query.to_lowercase()));
    if let Some(word) = word {
        return Some(word as u32 + length);
    }
    let q: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let t: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let mut qi = 0usize;
    let mut score: u32 = 0;
    let mut last: Option<usize> = None;
    for (i, c) in t.iter().enumerate() {
        if qi < q.len() && *c == q[qi] {
            score += i as u32;
            if last == Some(i.wrapping_sub(1)) {
                score = score.saturating_sub(2);
            }
            last = Some(i);
            qi += 1;
        }
    }
    (qi == q.len()).then_some(score + length + 20)
}

/// Palette entries matching `query`, best first. An empty query lists every action in order.
#[cfg(test)]
pub fn filter(query: &str) -> Vec<Action> {
    filter_with(query, &[])
}

/// [`filter`], with actions that are only there sometimes.
pub fn filter_with(query: &str, more: &[Action]) -> Vec<Action> {
    let query = query.trim();
    let all = Action::all().into_iter().chain(more.iter().copied());
    if query.is_empty() {
        return all.collect();
    }
    let mut scored: Vec<(u32, usize, Action)> = all
        .enumerate()
        .filter_map(|(i, a)| a.score(query).map(|s| (s, i, a)))
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, a)| a).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_has_a_unique_roundtrip_name() {
        let all = Action::all();
        assert!(all.len() >= 25);
        let mut names: Vec<String> = all.iter().map(|a| a.name()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), all.len(), "action names must be unique");
        for a in all {
            assert_eq!(
                Action::from_name(&a.name()),
                Some(a),
                "roundtrip {}",
                a.name()
            );
            assert!(!a.label().is_empty());
        }
    }

    #[test]
    fn names_parse_case_insensitively_and_presets_by_layout_prefix() {
        assert_eq!(Action::from_name("Split-Right"), Some(Action::SplitRight));
        assert_eq!(
            Action::from_name("layout main-vertical"),
            Some(Action::Preset(Preset::MainVertical))
        );
        assert_eq!(
            Action::from_name("  layout tiled "),
            Some(Action::Preset(Preset::Tiled))
        );
        assert_eq!(Action::from_name("layout nope"), None);
        assert_eq!(Action::from_name("nope"), None);
    }

    #[test]
    fn fuzzy_matching_is_subsequence_and_ranked() {
        assert_eq!(fuzzy_score("", "anything"), Some(0));
        assert!(fuzzy_score("zzz", "Split pane right").is_none());
        // Subsequence across words.
        assert!(fuzzy_score("spr", "Split pane right").is_some());
        // Case-insensitive.
        assert!(fuzzy_score("ZOOM", "Toggle pane zoom").is_some());
        // Consecutive prefix ranks before scattered matches.
        let a = fuzzy_score("split", "Split pane right").unwrap();
        let b = fuzzy_score("split", "Split pane down").unwrap();
        // Same match positions; the shorter title ranks slightly better.
        assert!(b < a, "{b} vs {a}");
        let c = fuzzy_score("zoom", "Toggle pane zoom").unwrap();
        let d = fuzzy_score("zoom", "Zoom").unwrap();
        assert!(d < c, "shorter exact title ranks better: {d} vs {c}");
    }

    #[test]
    fn the_explorer_and_themes_are_found_by_what_people_call_them() {
        for query in ["ex", "explorer", "file explorer", "folder", "directory"] {
            assert_eq!(filter(query).first(), Some(&Action::Browse), "{query}");
        }
        for query in ["theme", "color scheme"] {
            let found = filter(query);
            let themes = found.iter().take(LOOKS.len());
            assert!(themes.clone().count() == LOOKS.len(), "{query}");
            assert!(
                themes.clone().all(|a| matches!(a, Action::Theme(_))),
                "{query}"
            );
        }
        assert_eq!(LOOKS[2].name, "tokyo-night");
        assert_eq!(filter("tokyo"), [Action::Theme(2)]);
        assert_eq!(Action::from_name("theme nord"), Some(Action::Theme(7)));
        for query in ["prompt", "oh my posh"] {
            let found = filter(query);
            let first = found.iter().take(STYLES.len());
            assert!(first.clone().count() == STYLES.len(), "{query}");
            assert!(
                first.clone().all(|a| matches!(a, Action::Prompt(_))),
                "{query}"
            );
        }
        assert_eq!(Action::from_name("prompt blocks"), Some(Action::Prompt(8)));
    }

    #[test]
    fn quake_action_parses_and_filters() {
        assert_eq!(Action::from_name("toggle-quake"), Some(Action::ToggleQuake));
        assert_eq!(Action::from_name("Toggle-Quake"), Some(Action::ToggleQuake));
        assert_eq!(Action::ToggleQuake.name(), "toggle-quake");
        assert_eq!(Action::ToggleQuake.label(), "Toggle quake console");
        assert!(Action::all().contains(&Action::ToggleQuake));
        assert_eq!(filter("quake").first(), Some(&Action::ToggleQuake));
    }

    #[test]
    fn chrome_toggle_actions_parse_and_filter() {
        let expected = [
            (
                Action::ToggleDensity,
                "toggle-density",
                "Toggle density (comfortable/slim)",
            ),
            (
                Action::ToggleCommandBar,
                "toggle-command-bar",
                "Show or hide the workspace tabs",
            ),
            (
                Action::ToggleStatusRail,
                "toggle-status-rail",
                "Show or hide the status bar",
            ),
            (
                Action::ToggleMotion,
                "toggle-motion",
                "Toggle reduced motion",
            ),
        ];
        let all = Action::all();
        for (action, name, label) in expected {
            assert_eq!(Action::from_name(name), Some(action));
            assert_eq!(action.name(), name);
            assert_eq!(action.label(), label);
            assert!(all.contains(&action), "{name} not in palette list");
        }
        // Case-insensitive (names are hyphenated); close-but-wrong names do not resolve.
        assert_eq!(
            Action::from_name("Toggle-Status-Rail"),
            Some(Action::ToggleStatusRail)
        );
        assert_eq!(Action::from_name("toggle-densityy"), None);
        // The fuzzy filter finds the toggles by their labels.
        assert_eq!(
            filter("toggle density").first(),
            Some(&Action::ToggleDensity)
        );
    }

    #[test]
    fn move_to_workspace_actions_parse_and_filter() {
        assert_eq!(
            Action::from_name("move-to-workspace 2"),
            Some(Action::MoveToWorkspace(2))
        );
        assert_eq!(
            Action::from_name("Move-To-Workspace 9"),
            Some(Action::MoveToWorkspace(9))
        );
        assert_eq!(Action::from_name("move-to-workspace 0"), None);
        assert_eq!(Action::from_name("move-to-workspace 10"), None);
        assert_eq!(Action::from_name("move-to-workspace x"), None);
        let all = Action::all();
        for n in 1..=9 {
            assert!(all.contains(&Action::MoveToWorkspace(n)), "missing {n}");
        }
        assert_eq!(
            filter("move pane to workspace 2").first(),
            Some(&Action::MoveToWorkspace(2))
        );
        assert_eq!(Action::MoveToWorkspace(2).name(), "move-to-workspace 2");
        assert_eq!(
            Action::MoveToWorkspace(2).label(),
            "Move pane to workspace 2"
        );
    }

    #[test]
    fn filter_orders_best_matches_first() {
        let all = filter("");
        assert_eq!(all, Action::all());
        let zoom = filter("zoom");
        assert_eq!(zoom.first(), Some(&Action::Zoom));
        let tiled = filter("layout tiled");
        assert_eq!(tiled.first(), Some(&Action::Preset(Preset::Tiled)));
        let ws = filter("workspace");
        assert!(ws.contains(&Action::NewWorkspace));
        assert!(ws.contains(&Action::RenameWorkspace));
        assert!(!ws.contains(&Action::Zoom));
        assert!(filter("zzzzz").is_empty());
        // Same match positions: the shorter title ("…down") ranks first; ties keep order.
        let split = filter("split pane");
        let i_right = split.iter().position(|a| *a == Action::SplitRight).unwrap();
        let i_down = split.iter().position(|a| *a == Action::SplitDown).unwrap();
        assert!(i_down < i_right);
    }
}
