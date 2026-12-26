//! The keys window: the most used keys as they are bound now, in groups, with a search. Those of
//! the pane that has the keys come first.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, TextInput};

use crate::app::State;
use crate::keymap::Keymap;
use crate::palette::Action;
use crate::theme::{self, space};
use crate::ui::keys::boxes;

pub const HELP_INPUT_KEY: &str = "help-input";

enum By {
    /// The keys of these actions.
    Does(&'static [Action]),
    /// From the keys of the first to those of the second, which differ in their last letter.
    To(Action, Action),
    /// Something else, or keys that always are the same.
    Fixed(&'static str),
}
use By::{Does, Fixed, To};

type Group = (&'static str, &'static [(By, &'static str)]);

const GROUPS: &[Group] = &[
    (
        "Panes",
        &[
            (Does(&[Action::SplitRight]), "Split right"),
            (Does(&[Action::SplitDown]), "Split down"),
            (Does(&[Action::Zoom]), "Zoom, or show all"),
            (Does(&[Action::ClosePane]), "Close"),
            (Does(&[Action::ReopenClosed]), "Reopen what was closed"),
            (Does(&[Action::RestartPane]), "Restart"),
            (Does(&[Action::RenamePane]), "Rename"),
            (Does(&[Action::FloatPane]), "Float, or put back"),
            (Does(&[Action::ParkPane]), "Park"),
            (Does(&[Action::MovePane]), "Send to a workspace"),
        ],
    ),
    (
        "Layout",
        &[
            (
                Does(&[
                    Action::FocusLeft,
                    Action::FocusDown,
                    Action::FocusUp,
                    Action::FocusRight,
                ]),
                "Focus in a direction",
            ),
            (Does(&[Action::FocusNext]), "Focus the next pane"),
            (Does(&[Action::FindPane]), "Go to a pane by name"),
            (
                Does(&[Action::SwapPrev, Action::SwapNext]),
                "Swap with a neighbor",
            ),
            (
                Does(&[Action::ResizeLeft, Action::ResizeRight]),
                "Narrower, wider",
            ),
            (
                Does(&[Action::ResizeUp, Action::ResizeDown]),
                "Lower, higher",
            ),
            (Does(&[Action::Equalize]), "Make all the same size"),
            (Does(&[Action::CycleLayout]), "Next layout"),
            (Fixed("Drag gap"), "Resize"),
            (Fixed("Drag header"), "Split, swap or move"),
        ],
    ),
    (
        "Workspaces",
        &[
            (Does(&[Action::NewWorkspace]), "New"),
            (
                To(Action::Workspace(1), Action::Workspace(9)),
                "Go to one by its number",
            ),
            (
                Does(&[Action::NextWorkspace, Action::PrevWorkspace]),
                "Next, previous",
            ),
            (Does(&[Action::Overview]), "All at once"),
            (Does(&[Action::RenameWorkspace]), "Rename"),
            (
                Does(&[Action::MoveWorkspaceBack, Action::MoveWorkspaceForward]),
                "Move back, ahead",
            ),
            (Does(&[Action::Presets]), "Open a preset"),
            (Does(&[Action::SavePreset]), "Save as a preset"),
            (Does(&[Action::ToggleTabs]), "Tabs across, or at the side"),
        ],
    ),
    (
        "Tools",
        &[
            (Does(&[Action::Files]), "Files"),
            (Does(&[Action::Browse]), "Explorer"),
            (Does(&[Action::OpenFile]), "Open a file by name"),
            (Does(&[Action::Git]), "Git"),
            (Does(&[Action::Tasks]), "Programs"),
            (Does(&[Action::Board]), "Board of TODO.md"),
            (Does(&[Action::Note]), "Note for this workspace"),
            (Does(&[Action::TidyText]), "Tidy up Markdown"),
            (Does(&[Action::ToggleQuake]), "Quake console"),
        ],
    ),
    (
        "Agents",
        &[
            (Does(&[Action::StartAgent]), "Start one"),
            (Does(&[Action::NeedsYou]), "What needs you"),
            (Does(&[Action::NextAgent]), "Go to the next that waits"),
            (Does(&[Action::SendToAgent]), "Send it the selection"),
        ],
    ),
    (
        "Text and output",
        &[
            (Does(&[Action::Find]), "Find"),
            (Does(&[Action::Copy, Action::Paste]), "Copy, paste"),
            (Fixed("Drag"), "Select"),
            (Fixed("Shift Drag"), "Select over a mouse app"),
            (Fixed("Ctrl+Click"), "Open a link or file"),
            (Fixed("Right-click"), "Menu of a pane or command"),
            (Fixed("Shift+PgUp Shift+PgDn"), "Scroll"),
            (
                Does(&[Action::PrevPrompt, Action::NextPrompt]),
                "Previous, next prompt",
            ),
            (Does(&[Action::OutputTable]), "Output as a table"),
            (Does(&[Action::CopyOutput]), "Copy the output"),
            (Does(&[Action::FoldOutput]), "Fold the output"),
            (
                Does(&[Action::ClearTerminal]),
                "Clear the screen and what is above",
            ),
        ],
    ),
    (
        "Halo",
        &[
            (Does(&[Action::Palette]), "Command palette"),
            (Does(&[Action::Settings]), "Settings"),
            (
                Does(&[Action::FontLarger, Action::FontSmaller, Action::FontReset]),
                "Text larger, smaller, normal",
            ),
            (Does(&[Action::Quit]), "Quit"),
        ],
    ),
];

const ROW_H: f32 = 24.0;
const SIZE: [f32; 2] = [920.0, 720.0];
/// The room for keys. Longer ones push what they do to the right.
const KEYS_W: f32 = 168.0;
/// The window that stays in sight around the card, its caption buttons above all.
const AROUND: [f32; 2] = [64.0, 88.0];

/// The keys of `actions`, with what they have in common said once. Only those of the first when
/// they have nothing in common, and none when it has no keys.
fn keys_of(map: &Keymap, actions: &[Action]) -> String {
    let mut chords = (actions.iter()).filter_map(|a| Some(map.chords(*a).next()?.chord));
    let Some(first) = chords.next() else {
        return String::new();
    };
    let mut keys = first.shown(map.leader);
    let common = first.parts(map.leader).0;
    for chord in chords {
        let (start, key) = chord.parts(map.leader);
        if start == common && chord.leader == first.leader {
            keys = format!("{keys} {key}");
        }
    }
    keys
}

fn keys(map: &Keymap, by: &By) -> String {
    match by {
        Does(actions) => keys_of(map, actions),
        To(first, last) => {
            let (one, both) = (keys_of(map, &[*first]), keys_of(map, &[*first, *last]));
            match both.strip_prefix(&one) {
                Some(to) if !to.is_empty() => format!("{one}–{}", to.trim_start()),
                _ => one,
            }
        }
        Fixed(keys) => (*keys).to_string(),
    }
}

/// A line of the window: keys, and what they do.
type Line = (String, String);

/// What there is to show for `query`: all of a group when its name has it.
fn found(s: &State, query: &str) -> Vec<(String, Vec<Line>)> {
    let own = s.active_pane().zip(s.block_hints()).map(|(pane, hints)| {
        let kind = pane.block.as_ref().map_or("", |held| held.block.kind());
        let mut name = crate::block::shown(kind).to_string();
        name[..1].make_ascii_uppercase();
        let lines = hints.keys.iter();
        let lines = lines.map(|h| (h.keys.to_string(), h.sentence())).collect();
        (name, lines)
    });
    let fixed = GROUPS.iter().map(|(name, lines)| {
        let lines = lines.iter();
        let lines = lines.map(|(by, does)| (keys(&s.keymap, by), (*does).to_string()));
        ((*name).to_string(), lines.collect())
    });
    let query = query.trim().to_lowercase();
    let has = |words: &str| words.to_lowercase().contains(&query);
    own.into_iter()
        .chain(fixed)
        .filter_map(|(name, mut lines): (String, Vec<Line>)| {
            if !has(&name) {
                lines.retain(|(keys, does)| has(keys) || has(does));
            }
            (!lines.is_empty()).then_some((name, lines))
        })
        .collect()
}

fn group(name: String, lines: Vec<Line>) -> El {
    let k = theme::kit();
    let rows = lines.into_iter().map(|(keys, does)| {
        let keys = if keys.is_empty() {
            text("no keys").font(k.ty.small).color(k.c.text_faint)
        } else {
            boxes(&keys)
        };
        row()
            .w_full()
            .h(ROW_H)
            .gap(space::L)
            .items_center()
            .child(row().min_w(KEYS_W).child(keys))
            .child(
                text(does)
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .grow(1.0)
                    .shrink()
                    .truncate(),
            )
    });
    col()
        .w_full()
        .child(
            text(name)
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .pb(space::S),
        )
        .children(rows)
}

/// The groups in two columns, each under the shorter one.
fn columns(groups: Vec<(String, Vec<Line>)>) -> El {
    let mut sides = [(0, Vec::new()), (0, Vec::new())];
    for (name, lines) in groups {
        let [left, right] = &mut sides;
        let side = if right.0 < left.0 { right } else { left };
        side.0 += lines.len() + 2;
        side.1.push(group(name, lines));
    }
    let sides = sides.map(|(_, groups)| {
        col()
            .grow(1.0)
            .flex_basis(0.0)
            .min_w(0.0)
            .gap(space::XXL)
            .children(groups)
    });
    row().w_full().gap(space::XXL).items_start().children(sides)
}

pub fn dialog(s: &State, [w, h]: [f32; 2], layer: &mut Vec<El>) {
    let Some(query) = &s.help else {
        return;
    };
    let k = theme::kit();
    let search = TextInput::new(query)
        .label("Search the keys")
        .placeholder("Search")
        .leading_icon(k.glyph.search)
        .on_edit_opt(|s: &mut State| s.help.as_mut())
        .on_change(|_: &mut State, tx: &mut Tx| tx.instant())
        .build(k)
        .key(HELP_INPUT_KEY)
        .w_full();
    let groups = found(s, &query.text);
    let body = if groups.is_empty() {
        text("Nothing found").font(k.ty.ui).color(k.c.text_muted)
    } else {
        columns(groups)
    };
    Dialog::new("help-card", "Keys")
        .open(true)
        .width((w - AROUND[0]).clamp(480.0, SIZE[0]))
        .height((h - AROUND[1]).clamp(320.0, SIZE[1]))
        .body_padded(true)
        .body_scrollable(true)
        .header_action(
            Button::new("Change keys")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State, tx: &mut Tx| s.open_keys(tx))
                .build(k)
                .key("help-all"),
        )
        .child(col().w_full().gap(space::XL).child(search).child(body))
        .on_close_tx(|s: &mut State, tx: &mut Tx| {
            s.help = None;
            s.commit_layout(tx);
        })
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn keys_with_a_common_part_are_shown_together() {
        let mut config = Config::default();
        let map = Keymap::new(&config);
        let focus = [
            Action::FocusLeft,
            Action::FocusDown,
            Action::FocusUp,
            Action::FocusRight,
        ];
        assert_eq!(keys_of(&map, &focus), "Ctrl+B h j k l");
        assert_eq!(keys_of(&map, &[Action::ToggleHelp]), "F1");
        let numbers = To(Action::Workspace(1), Action::Workspace(9));
        assert_eq!(keys(&map, &numbers), "Ctrl+B 1–9");
        config.keys.insert("alt+x".into(), "focus-left".into());
        assert_eq!(keys_of(&Keymap::new(&config), &focus), "Alt+X");
        assert_eq!(keys_of(&map, &[Action::ToggleMotion]), "");
    }

    #[test]
    fn a_search_finds_names_keys_and_groups() {
        let s = State::demo_showcase();
        let names = |query: &str| -> Vec<String> {
            let found = found(&s, query);
            let lines = found.into_iter().flat_map(|(_, lines)| lines);
            lines.map(|(_, does)| does).collect()
        };
        assert_eq!(names("  split RIGHT"), ["Split right"]);
        assert_eq!(names("ctrl+click"), ["Open a link or file"]);
        assert_eq!(names("agents").len(), 4);
        assert!(names("no such thing").is_empty());
        let every: usize = GROUPS.iter().map(|(_, lines)| lines.len()).sum();
        assert_eq!(names("").len(), every);
    }

    #[test]
    fn the_keys_of_the_pane_come_first() {
        let mut s = State::demo_showcase();
        s.run_action(Action::Browse, &mut Tx::default());
        let found = found(&s, "");
        assert_eq!(found.len(), GROUPS.len() + 1);
        assert_eq!(found[0].0, "Explorer");
    }
}
