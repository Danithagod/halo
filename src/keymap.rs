//! Keys: how they are written, what they run, and the presets.
//!
//! There is one table. Bindings from `[keys]` come before those of the chosen preset, and these
//! before Halo's own.

use std::fmt;

use rune::{Key, KeyEvent};

use crate::config::Config;
use crate::hints::Hint;
use crate::palette::Action;
use crate::tiling::Preset;

/// A key, apart from the modifiers held with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stroke {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Delete,
    Insert,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Function(u8),
}

/// How keys are written in `halo.toml` and shown on screen.
const NAMED: &[(&str, &str, Stroke)] = &[
    ("space", "Space", Stroke::Char(' ')),
    ("comma", ",", Stroke::Char(',')),
    ("minus", "-", Stroke::Char('-')),
    ("plus", "+", Stroke::Char('+')),
    ("enter", "Enter", Stroke::Enter),
    ("tab", "Tab", Stroke::Tab),
    ("backspace", "Backspace", Stroke::Backspace),
    ("delete", "Del", Stroke::Delete),
    ("insert", "Ins", Stroke::Insert),
    ("up", "Up", Stroke::Up),
    ("down", "Down", Stroke::Down),
    ("left", "Left", Stroke::Left),
    ("right", "Right", Stroke::Right),
    ("home", "Home", Stroke::Home),
    ("end", "End", Stroke::End),
    ("pageup", "PgUp", Stroke::PageUp),
    ("pagedown", "PgDn", Stroke::PageDown),
];

/// What the digits 1 to 9 give with Shift, for systems that report the digit.
const SHIFTED: &str = "!@#$%^&*(";

impl Stroke {
    pub fn of(ev: &KeyEvent) -> Option<Stroke> {
        let ctrl = ev.mods.ctrl || ev.mods.cmd;
        Some(match &ev.key {
            Key::Text(s) => {
                let mut chars = s.chars();
                let c = chars.next()?;
                if chars.next().is_some() {
                    return None;
                }
                let c = match c as u32 {
                    0 if ctrl => ' ',
                    n @ 1..=26 if ctrl => char::from_u32(n + 96)?,
                    n @ 27..=31 if ctrl => char::from_u32(n + 64)?,
                    127 if ctrl => '?',
                    _ => c,
                };
                Stroke::Char(c.to_ascii_lowercase())
            }
            Key::Command(c) => Stroke::Char(shifted(c.to_ascii_lowercase(), ev.mods.shift)),
            Key::Enter => Stroke::Enter,
            Key::Tab => Stroke::Tab,
            Key::Backspace => Stroke::Backspace,
            Key::Delete => Stroke::Delete,
            Key::Insert => Stroke::Insert,
            Key::Up => Stroke::Up,
            Key::Down => Stroke::Down,
            Key::Left => Stroke::Left,
            Key::Right => Stroke::Right,
            Key::Home => Stroke::Home,
            Key::End => Stroke::End,
            Key::PageUp => Stroke::PageUp,
            Key::PageDown => Stroke::PageDown,
            Key::Function(n) => Stroke::Function(*n),
            _ => return None,
        })
    }

    fn parse(name: &str) -> Option<Stroke> {
        let name = name.to_lowercase();
        if let Some((.., stroke)) = NAMED.iter().find(|(n, ..)| *n == name) {
            return Some(*stroke);
        }
        let mut chars = name.chars();
        let first = chars.next()?;
        if chars.as_str().is_empty() {
            return Some(Stroke::Char(first));
        }
        let n: u8 = name.strip_prefix('f')?.parse().ok()?;
        (1..=24).contains(&n).then_some(Stroke::Function(n))
    }
}

fn shifted(c: char, shift: bool) -> char {
    match c.to_digit(10) {
        Some(d @ 1..=9) if shift => SHIFTED.as_bytes()[d as usize - 1] as char,
        _ => c,
    }
}

/// Keys pressed together, after the leader key or without it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub leader: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Stroke,
}

impl Chord {
    /// [`crate::config::DEFAULT_LEADER`].
    const LEADER: Self = Self {
        leader: false,
        ctrl: true,
        alt: false,
        shift: false,
        key: Stroke::Char('b'),
    };

    /// Read `ctrl+shift+x`, `f5` or `leader x`.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let spec = spec.trim();
        if spec.is_empty() {
            return Err("empty chord".to_string());
        }
        let (leader, keys) = match spec.split_once(char::is_whitespace) {
            Some((first, rest)) if first.eq_ignore_ascii_case("leader") => (true, rest.trim()),
            _ => (false, spec),
        };
        let (mods, key) = match keys.strip_suffix('+') {
            // The plus key itself, as in `ctrl++`.
            Some("") => ("", "+"),
            Some(rest) if rest.ends_with('+') => (&rest[..rest.len() - 1], "+"),
            Some(_) => return Err(format!("chord `{spec}` has no key")),
            None => keys.rsplit_once('+').unwrap_or(("", keys)),
        };
        let mut chord = Chord {
            leader,
            ctrl: false,
            alt: false,
            shift: false,
            key: Stroke::Enter,
        };
        for m in mods.split('+').map(str::trim).filter(|m| !m.is_empty()) {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => chord.ctrl = true,
                "alt" | "opt" | "option" => chord.alt = true,
                "shift" => chord.shift = true,
                other => return Err(format!("unknown modifier `{other}` in chord `{spec}`")),
            }
        }
        let key = key.trim();
        chord.key =
            Stroke::parse(key).ok_or_else(|| format!("unknown key `{key}` in chord `{spec}`"))?;
        let bare = !chord.ctrl && !chord.alt && !chord.shift;
        if bare && !leader && !matches!(chord.key, Stroke::Function(_)) {
            return Err(format!("chord `{spec}` needs at least one modifier"));
        }
        Ok(chord.tidy())
    }

    /// The keys of an event, without a leader.
    pub fn of(ev: &KeyEvent) -> Option<Self> {
        let m = ev.mods;
        let ctrl = m.ctrl || (!cfg!(target_os = "macos") && m.cmd);
        let key = Stroke::of(ev)?;
        // A digit that was typed is one, though some keyboards need Shift for it.
        let digit = matches!(&ev.key, Key::Text(t) if t.bytes().all(|b| b.is_ascii_digit()));
        Some(
            Chord {
                leader: false,
                ctrl,
                alt: m.alt,
                shift: m.shift && !(digit && !ctrl && !m.alt),
                key,
            }
            .tidy(),
        )
    }

    pub fn after_leader(self) -> Self {
        Chord {
            leader: true,
            ..self
        }
        .tidy()
    }

    /// One way to write each chord: Shift is part of `!`, and after the leader of every sign.
    fn tidy(mut self) -> Self {
        if let Stroke::Char(c) = self.key {
            self.key = Stroke::Char(shifted(c, self.shift));
            if self.leader && !c.is_alphabetic() && c != ' ' {
                self.shift = false;
            }
        }
        self
    }

    /// Whether binding it would take a key that is needed to type.
    pub fn types(self) -> bool {
        !self.leader
            && !self.ctrl
            && !self.alt
            && !matches!(self.key, Stroke::Function(_))
            && !(self.shift && self.key == Stroke::Insert)
    }

    fn mods(self) -> impl Iterator<Item = &'static str> {
        [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
        ]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
    }

    /// The parts shown on screen: the leader or the modifiers, and the key.
    pub fn parts(self, leader: Chord) -> (String, String) {
        let mods = self.mods().collect::<Vec<_>>().join("+");
        let key = match self.key {
            Stroke::Function(n) => format!("F{n}"),
            key => match NAMED.iter().find(|(.., k)| *k == key) {
                Some((_, shown, _)) => (*shown).to_string(),
                None => match key {
                    Stroke::Char(c) if mods.is_empty() => c.to_string(),
                    Stroke::Char(c) => c.to_uppercase().to_string(),
                    _ => String::new(),
                },
            },
        };
        if !self.leader {
            return (mods, key);
        }
        let key = if mods.is_empty() {
            key
        } else {
            format!("{mods}+{key}")
        };
        (leader.shown(leader), key)
    }

    /// As shown on screen, such as `Ctrl+B x`.
    pub fn shown(self, leader: Chord) -> String {
        let (first, key) = self.parts(leader);
        match (first.as_str(), self.leader) {
            ("", _) => key,
            (_, true) => format!("{first} {key}"),
            (_, false) => format!("{first}+{key}"),
        }
    }
}

/// As written in `halo.toml`.
impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.leader {
            f.write_str("leader ")?;
        }
        for m in self.mods() {
            write!(f, "{}+", m.to_ascii_lowercase())?;
        }
        match (self.key, NAMED.iter().find(|(.., k)| *k == self.key)) {
            (_, Some((name, ..))) => f.write_str(name),
            (Stroke::Char(c), _) => write!(f, "{c}"),
            (Stroke::Function(n), _) => write!(f, "f{n}"),
            _ => Ok(()),
        }
    }
}

/// Who bound a chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    User,
    Preset,
    Halo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bound {
    pub chord: Chord,
    /// Nothing when the chord was taken away, so that it reaches the terminal.
    pub action: Option<Action>,
    pub from: Origin,
}

pub struct Keymap {
    pub leader: Chord,
    /// Each chord once. The first one of an action is the one shown.
    bound: Vec<Bound>,
    /// What the footer says to press.
    pub normal: Vec<Hint>,
    /// What the leader is for, in groups with a name.
    pub after: Vec<(&'static str, Vec<Hint>)>,
}

impl Keymap {
    pub fn new(config: &Config) -> Self {
        let user = config.keys.iter().filter_map(|(chord, action)| {
            let action = match action.as_str() {
                "none" => None,
                name => Some(Action::from_name(name)?),
            };
            Some((Chord::parse(chord).ok()?, action, Origin::User))
        });
        let table = |table: &'static [(&str, Action)], from| {
            table
                .iter()
                .filter_map(move |(chord, a)| Some((Chord::parse(chord).ok()?, Some(*a), from)))
        };
        let preset = match config.key_preset.as_str() {
            "tmux" => TMUX,
            "windows-terminal" => WINDOWS_TERMINAL,
            _ => &[],
        };
        let mut bound: Vec<Bound> = Vec::with_capacity(HALO.len() + preset.len());
        let leader = Chord::parse(&config.leader).unwrap_or(Chord::LEADER);
        for (chord, action, from) in user
            .chain(table(preset, Origin::Preset))
            .chain(table(HALO, Origin::Halo))
        {
            // The leader starts so many others that it comes before what else its keys could do.
            if chord != leader && !bound.iter().any(|b| b.chord == chord) {
                bound.push(Bound {
                    chord,
                    action,
                    from,
                });
            }
        }
        let mut map = Self {
            leader,
            bound,
            normal: Vec::new(),
            after: Vec::new(),
        };
        map.normal.push(Hint {
            keys: leader.shown(leader).into(),
            does: "commands".into(),
        });
        map.normal.extend(map.keys_window("keys"));
        let after = |a: &Action| {
            let b = map.chords(*a).find(|b| b.chord.leader)?;
            Some(b.chord.parts(leader).1)
        };
        let groups = AFTER.iter().map(|(name, rows)| {
            let rows = rows.iter().filter_map(|(actions, does)| {
                let keys: Vec<String> = actions.iter().filter_map(after).collect();
                (!keys.is_empty()).then(|| Hint {
                    keys: keys.join(" ").into(),
                    does: (*does).into(),
                })
            });
            (*name, rows.collect::<Vec<_>>())
        });
        map.after = groups.filter(|(_, rows)| !rows.is_empty()).collect();
        map
    }

    /// The keys of the keys window itself, best without the leader.
    pub fn keys_window(&self, does: &'static str) -> Option<Hint> {
        let all = || self.chords(Action::ToggleHelp);
        let b = all().find(|b| !b.chord.leader).or(all().next())?;
        Some(Hint {
            keys: b.chord.shown(self.leader).into(),
            does: does.into(),
        })
    }

    pub fn at(&self, chord: Chord) -> Option<&Bound> {
        self.bound.iter().find(|b| b.chord == chord)
    }

    /// What keys pressed without the leader run.
    pub fn direct(&self, ev: &KeyEvent) -> Option<Action> {
        self.at(Chord::of(ev)?)?.action
    }

    /// What keys pressed after the leader run. Modifiers still held from the leader don't matter.
    pub fn after_leader(&self, ev: &KeyEvent) -> Option<Action> {
        let chord = Chord::of(ev)?;
        let exact = self.at(chord.after_leader());
        let direct = || self.at(chord).filter(|b| b.action.is_some());
        let loose = Chord {
            ctrl: false,
            alt: false,
            ..chord
        };
        exact
            .or_else(|| self.at(loose.after_leader()))
            .or_else(direct)
            .or_else(|| {
                self.at(Chord {
                    shift: false,
                    ..loose
                }
                .after_leader())
            })?
            .action
    }

    pub fn chords(&self, action: Action) -> impl Iterator<Item = &Bound> {
        self.bound
            .iter()
            .filter(move |b| b.action.is_some_and(|a| a.same(action)))
    }

    /// The presets of workspaces that have keys, once each.
    pub fn presets(&self) -> Vec<Action> {
        let mut out: Vec<Action> = Vec::new();
        for action in self.bound.iter().filter_map(|b| b.action) {
            let known = out.iter().any(|a| a.same(action));
            if matches!(action, Action::UsePreset(_)) && !known {
                out.push(action);
            }
        }
        out
    }

    /// The keys to show for an action. Empty when it has none.
    pub fn hint(&self, action: Action) -> String {
        if let Some(b) = self.chords(action).next() {
            return b.chord.shown(self.leader);
        }
        match action {
            Action::MoveToWorkspace(n) => match self.hint(Action::MovePane) {
                keys if keys.is_empty() => keys,
                keys => format!("{keys} {n}"),
            },
            _ => String::new(),
        }
    }

    /// Whether anything about the keys of this action was changed in `[keys]`.
    pub fn changed(&self, action: Action) -> bool {
        self.chords(action).any(|b| b.from == Origin::User)
            || self
                .bound
                .iter()
                .any(|b| b.action.is_none() && own_action(b.chord) == Some(action))
    }
}

/// The actions of a line, and what they do.
type After = (&'static [Action], &'static str);

const AFTER: &[(&str, &[After])] = &[
    (
        "Panes",
        &[
            (&[Action::SplitRight], "split right"),
            (&[Action::SplitDown], "split down"),
            (&[Action::ClosePane], "close"),
            (&[Action::ReopenClosed], "reopen"),
            (&[Action::ParkPane], "park"),
        ],
    ),
    (
        "Focus",
        &[
            (
                &[
                    Action::FocusLeft,
                    Action::FocusDown,
                    Action::FocusUp,
                    Action::FocusRight,
                ],
                "move",
            ),
            (&[Action::Zoom], "zoom"),
            (&[Action::Equalize], "equalize"),
            (&[Action::FloatPane], "float"),
            (&[Action::FindPane], "go to a pane"),
        ],
    ),
    (
        "Workspaces",
        &[
            (&[Action::NewWorkspace], "new"),
            (&[Action::RenameWorkspace], "rename"),
            (&[Action::MovePane], "send pane to…"),
            (&[Action::Overview], "show all"),
            (&[Action::ToggleHelp], "all keys"),
        ],
    ),
];

/// What Halo itself runs with a chord.
pub fn own_action(chord: Chord) -> Option<Action> {
    let text = chord.to_string();
    HALO.iter()
        .find(|(c, _)| Chord::parse(c).is_ok_and(|c| c.to_string() == text))
        .map(|(_, action)| *action)
}

pub const PRESETS: &[&str] = &["halo", "tmux", "windows-terminal"];

#[rustfmt::skip]
const HALO: &[(&str, Action)] = &[
    ("leader |", Action::SplitRight),
    ("leader %", Action::SplitRight),
    ("leader \\", Action::SplitRight),
    ("leader v", Action::SplitRight),
    ("ctrl+shift+d", Action::SplitRight),
    ("leader -", Action::SplitDown),
    ("leader \"", Action::SplitDown),
    ("leader s", Action::SplitDown),
    ("ctrl+shift+e", Action::SplitDown),
    ("leader x", Action::ClosePane),
    ("ctrl+shift+w", Action::ClosePane),
    ("ctrl+shift+z", Action::ReopenClosed),
    ("leader u", Action::ReopenClosed),
    ("leader a", Action::ParkPane),
    ("leader i", Action::FloatPane),
    ("leader w", Action::FindPane),
    ("leader .", Action::RenamePane),
    ("leader r", Action::RestartPane),
    ("leader z", Action::Zoom),
    ("ctrl+shift+enter", Action::Zoom),
    ("leader =", Action::Equalize),
    ("leader h", Action::FocusLeft),
    ("leader left", Action::FocusLeft),
    ("ctrl+shift+left", Action::FocusLeft),
    ("leader j", Action::FocusDown),
    ("leader down", Action::FocusDown),
    ("ctrl+shift+down", Action::FocusDown),
    ("leader k", Action::FocusUp),
    ("leader up", Action::FocusUp),
    ("ctrl+shift+up", Action::FocusUp),
    ("leader l", Action::FocusRight),
    ("leader right", Action::FocusRight),
    ("ctrl+shift+right", Action::FocusRight),
    ("leader o", Action::FocusNext),
    ("leader tab", Action::FocusNext),
    ("leader ctrl+h", Action::ResizeLeft),
    ("leader ctrl+j", Action::ResizeDown),
    ("leader ctrl+k", Action::ResizeUp),
    ("leader ctrl+l", Action::ResizeRight),
    ("leader {", Action::SwapPrev),
    ("leader }", Action::SwapNext),
    ("leader m", Action::MovePane),
    ("leader c", Action::NewWorkspace),
    ("ctrl+shift+t", Action::NewWorkspace),
    ("leader ,", Action::RenameWorkspace),
    ("leader q", Action::Presets),
    ("leader ctrl+s", Action::SavePreset),
    ("leader n", Action::NextWorkspace),
    ("ctrl+shift+pagedown", Action::NextWorkspace),
    ("leader p", Action::PrevWorkspace),
    ("ctrl+shift+pageup", Action::PrevWorkspace),
    ("leader 1", Action::Workspace(1)),
    ("leader 2", Action::Workspace(2)),
    ("leader 3", Action::Workspace(3)),
    ("leader 4", Action::Workspace(4)),
    ("leader 5", Action::Workspace(5)),
    ("leader 6", Action::Workspace(6)),
    ("leader 7", Action::Workspace(7)),
    ("leader 8", Action::Workspace(8)),
    ("leader 9", Action::Workspace(9)),
    ("leader 0", Action::Overview),
    ("ctrl+shift+space", Action::Overview),
    ("leader <", Action::MoveWorkspaceBack),
    ("leader >", Action::MoveWorkspaceForward),
    ("leader space", Action::CycleLayout),
    ("leader ctrl+t", Action::ToggleTabs),
    ("ctrl+shift+p", Action::Palette),
    ("leader :", Action::Palette),
    ("ctrl+comma", Action::Settings),
    ("ctrl+shift+c", Action::Copy),
    ("ctrl+shift+v", Action::Paste),
    ("ctrl+shift+f", Action::Find),
    ("leader f", Action::Find),
    ("alt+up", Action::PrevPrompt),
    ("alt+down", Action::NextPrompt),
    ("ctrl+shift+k", Action::ClearTerminal),
    ("ctrl+shift+i", Action::NeedsYou),
    ("ctrl+shift+a", Action::NextAgent),
    ("leader enter", Action::StartAgent),
    ("ctrl+shift+s", Action::SendToAgent),
    ("ctrl+shift+b", Action::Files),
    ("ctrl+shift+x", Action::Browse),
    ("leader d", Action::Browse),
    ("ctrl+shift+o", Action::OpenFile),
    ("leader g", Action::Git),
    ("leader t", Action::Tasks),
    ("leader b", Action::Board),
    ("ctrl+shift+n", Action::Note),
    ("alt+shift+f", Action::TidyText),
    ("ctrl+shift+l", Action::OutputTable),
    ("leader y", Action::CopyOutput),
    ("leader e", Action::FoldOutput),
    ("ctrl+shift+=", Action::FontLarger),
    ("ctrl+shift++", Action::FontLarger),
    ("ctrl+shift+-", Action::FontSmaller),
    ("ctrl+shift+_", Action::FontSmaller),
    ("ctrl+shift+0", Action::FontReset),
    ("ctrl+shift+)", Action::FontReset),
    ("ctrl+`", Action::ToggleQuake),
    ("f1", Action::ToggleHelp),
    ("leader ?", Action::ToggleHelp),
    ("ctrl+shift+q", Action::Quit),
];

/// Where tmux differs from Halo's own keys, which follow it already.
#[rustfmt::skip]
const TMUX: &[(&str, Action)] = &[
    ("leader &", Action::CloseWorkspace),
    ("leader d", Action::Quit),
    ("leader !", Action::BreakOut),
    ("leader s", Action::FindPane),
    ("leader ;", Action::FocusNext),
    ("leader $", Action::RenameWorkspace),
    ("leader [", Action::OpenScrollback),
    ("leader ]", Action::Paste),
    ("leader ctrl+o", Action::SwapNext),
    ("leader ctrl+left", Action::ResizeLeft),
    ("leader ctrl+down", Action::ResizeDown),
    ("leader ctrl+up", Action::ResizeUp),
    ("leader ctrl+right", Action::ResizeRight),
    ("leader alt+1", Action::Preset(Preset::EvenHorizontal)),
    ("leader alt+2", Action::Preset(Preset::EvenVertical)),
    ("leader alt+3", Action::Preset(Preset::MainHorizontal)),
    ("leader alt+4", Action::Preset(Preset::MainVertical)),
    ("leader alt+5", Action::Preset(Preset::Tiled)),
];

#[rustfmt::skip]
const WINDOWS_TERMINAL: &[(&str, Action)] = &[
    ("alt+shift+plus", Action::SplitRight),
    ("alt+shift+=", Action::SplitRight),
    ("alt+shift+minus", Action::SplitDown),
    ("alt+shift+_", Action::SplitDown),
    ("alt+left", Action::FocusLeft),
    ("alt+down", Action::FocusDown),
    ("alt+up", Action::FocusUp),
    ("alt+right", Action::FocusRight),
    ("alt+shift+left", Action::ResizeLeft),
    ("alt+shift+down", Action::ResizeDown),
    ("alt+shift+up", Action::ResizeUp),
    ("alt+shift+right", Action::ResizeRight),
    ("ctrl+tab", Action::NextWorkspace),
    ("ctrl+shift+tab", Action::PrevWorkspace),
    ("ctrl+alt+1", Action::Workspace(1)),
    ("ctrl+alt+2", Action::Workspace(2)),
    ("ctrl+alt+3", Action::Workspace(3)),
    ("ctrl+alt+4", Action::Workspace(4)),
    ("ctrl+alt+5", Action::Workspace(5)),
    ("ctrl+alt+6", Action::Workspace(6)),
    ("ctrl+alt+7", Action::Workspace(7)),
    ("ctrl+alt+8", Action::Workspace(8)),
    ("ctrl+alt+9", Action::Workspace(9)),
    ("ctrl+=", Action::FontLarger),
    ("ctrl+plus", Action::FontLarger),
    ("ctrl+minus", Action::FontSmaller),
    ("ctrl+0", Action::FontReset),
    ("ctrl+shift+comma", Action::SettingsFile),
    ("ctrl+shift+<", Action::SettingsFile),
    ("ctrl+insert", Action::Copy),
    ("shift+insert", Action::Paste),
];

#[cfg(test)]
mod tests {
    use rune::Mods;

    use super::*;
    use crate::hints;

    fn event(key: Key, ctrl: bool, alt: bool, shift: bool) -> KeyEvent {
        KeyEvent {
            key,
            mods: Mods {
                ctrl,
                alt,
                shift,
                ..Mods::NONE
            },
        }
    }

    fn text(c: char) -> Key {
        Key::Text(c.to_string())
    }

    #[test]
    fn the_leader_is_the_one_of_the_settings() {
        assert_eq!(
            Chord::parse(crate::config::DEFAULT_LEADER),
            Ok(Chord::LEADER)
        );
    }

    #[test]
    fn chords_are_read_and_written_one_way() {
        for (spec, written, shown) in [
            ("ctrl+b", "ctrl+b", "Ctrl+B"),
            ("Shift + Ctrl+Space", "ctrl+shift+space", "Ctrl+Shift+Space"),
            ("alt+,", "alt+comma", "Alt+,"),
            ("ctrl++", "ctrl+plus", "Ctrl++"),
            ("ctrl+shift+1", "ctrl+shift+!", "Ctrl+Shift+!"),
            ("F5", "f5", "F5"),
            ("Leader x", "leader x", "Ctrl+B x"),
            ("leader ctrl+h", "leader ctrl+h", "Ctrl+B Ctrl+H"),
            ("leader shift+%", "leader %", "Ctrl+B %"),
            ("leader +", "leader plus", "Ctrl+B +"),
            (
                "ctrl+shift+PageDown",
                "ctrl+shift+pagedown",
                "Ctrl+Shift+PgDn",
            ),
        ] {
            let chord = Chord::parse(spec).unwrap_or_else(|e| panic!("{spec}: {e}"));
            assert_eq!(chord.to_string(), written);
            assert_eq!(chord.shown(Chord::parse("ctrl+b").unwrap()), shown);
            assert_eq!(Chord::parse(written), Ok(chord));
        }
        for bad in [
            "",
            "b",
            "hyper+b",
            "ctrl+",
            "ctrl+ab",
            "f25",
            "leader",
            "leader hyper+x",
        ] {
            assert!(Chord::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_built_in_chord_is_valid_and_bound_once() {
        for table in [HALO, TMUX, WINDOWS_TERMINAL] {
            let mut seen = Vec::new();
            for (spec, _) in table {
                let chord = Chord::parse(spec).unwrap_or_else(|e| panic!("{spec}: {e}"));
                assert!(!seen.contains(&chord), "{spec} is there twice");
                assert!(
                    !chord.types() || *spec == "shift+insert",
                    "{spec} is needed to type"
                );
                seen.push(chord);
            }
        }
    }

    #[test]
    fn events_find_their_action() {
        let map = Keymap::new(&Config::default());
        assert_eq!(
            map.direct(&event(Key::Command('d'), true, false, true)),
            Some(Action::SplitRight)
        );
        assert_eq!(
            map.direct(&event(text('\u{4}'), true, false, true)),
            Some(Action::SplitRight)
        );
        assert_eq!(
            map.direct(&event(Key::Function(1), false, false, false)),
            Some(Action::ToggleHelp)
        );
        assert_eq!(map.direct(&event(text('d'), false, false, false)), None);
        // After the leader.
        let after = |key, ctrl, alt, shift| map.after_leader(&event(key, ctrl, alt, shift));
        assert_eq!(
            after(text('%'), false, false, true),
            Some(Action::SplitRight)
        );
        assert_eq!(
            after(Key::Command('5'), false, false, true),
            Some(Action::SplitRight)
        );
        assert_eq!(
            after(text('h'), false, false, false),
            Some(Action::FocusLeft)
        );
        assert_eq!(
            after(Key::Command('h'), true, false, false),
            Some(Action::ResizeLeft)
        );
        // The leader's Ctrl still held, Caps Lock, and AltGr.
        assert_eq!(
            after(Key::Command('x'), true, false, false),
            Some(Action::ClosePane)
        );
        assert_eq!(
            after(text('X'), false, false, true),
            Some(Action::ClosePane)
        );
        assert_eq!(after(text('{'), true, true, false), Some(Action::SwapPrev));
        // Keys that need no leader work after it too.
        assert_eq!(
            after(Key::Command('d'), true, false, true),
            Some(Action::SplitRight)
        );
        assert_eq!(after(text('~'), false, false, false), None);
    }

    #[test]
    fn own_bindings_beat_the_preset_and_the_preset_beats_halo() {
        let mut config = Config {
            key_preset: "tmux".into(),
            ..Config::default()
        };
        config.keys.insert("leader s".into(), "zoom".into());
        config.keys.insert("ctrl+shift+d".into(), "none".into());
        config
            .keys
            .insert("leader shift+x".into(), "restart-pane".into());
        let map = Keymap::new(&config);
        let at = |s| map.at(Chord::parse(s).unwrap()).map(|b| (b.action, b.from));
        assert_eq!(at("leader s"), Some((Some(Action::Zoom), Origin::User)));
        assert_eq!(
            at("leader &"),
            Some((Some(Action::CloseWorkspace), Origin::Preset))
        );
        assert_eq!(
            at("leader x"),
            Some((Some(Action::ClosePane), Origin::Halo))
        );
        // Taken away: the terminal gets it.
        assert_eq!(
            map.direct(&event(Key::Command('d'), true, false, true)),
            None
        );
        // A capital letter can be bound apart from the small one.
        assert_eq!(
            map.after_leader(&event(text('X'), false, false, true)),
            Some(Action::RestartPane)
        );
        assert_eq!(map.hint(Action::Zoom), "Ctrl+B s");
        assert!(map.changed(Action::Zoom) && map.changed(Action::SplitRight));
        assert!(!map.changed(Action::ClosePane));
    }

    #[test]
    fn hints_follow_the_leader() {
        let config = Config {
            leader: "ctrl+a".into(),
            ..Config::default()
        };
        let map = Keymap::new(&config);
        assert_eq!(map.hint(Action::ClosePane), "Ctrl+A x");
        assert_eq!(map.hint(Action::MoveToWorkspace(3)), "Ctrl+A m 3");
        assert_eq!(map.hint(Action::ToggleQuake), "Ctrl+`");
        assert_eq!(map.hint(Action::ToggleMotion), "");
        assert_eq!(
            map.normal,
            [hints::key("Ctrl+A", "commands"), hints::key("F1", "keys")]
        );
        let names: Vec<_> = map.after.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ["Panes", "Focus", "Workspaces"]);
        assert_eq!(map.after[0].1[0], hints::key("|", "split right"));
        assert_eq!(map.after[1].1[0], hints::key("h j k l", "move"));
        assert_eq!(map.after[2].1[4], hints::key("?", "all keys"));
        // What has no key after the leader isn't there.
        let map = with("[keys]\n\"leader ?\" = \"none\"\n");
        assert_eq!(map.after[2].1.len(), 4);
    }

    fn with(text: &str) -> Keymap {
        Keymap::new(&crate::config::parse(text).0)
    }

    #[test]
    fn a_digit_typed_with_shift_is_a_digit() {
        // As on a French keyboard, with tmux's keys, where `&` closes the workspace.
        for map in [with(""), with("key_preset = \"tmux\"")] {
            for n in 1..=9 {
                let typed = event(Key::Text(n.to_string()), false, false, true);
                assert_eq!(map.after_leader(&typed), Some(Action::Workspace(n)));
            }
        }
    }

    #[test]
    fn a_leader_that_is_held_counts_before_keys_without_it() {
        let map = with("key_preset = \"windows-terminal\"");
        let held = |c| map.after_leader(&event(Key::Command(c), true, false, false));
        assert_eq!(held(','), Some(Action::RenameWorkspace));
        assert_eq!(held('0'), Some(Action::Overview));
        assert_eq!(held('='), Some(Action::Equalize));
        assert_eq!(held('h'), Some(Action::ResizeLeft));
    }

    #[test]
    fn the_leader_comes_before_what_its_keys_did() {
        let map = with("leader = \"ctrl+shift+d\"");
        let keys = event(Key::Command('d'), true, false, true);
        assert_eq!(map.direct(&keys), None);
        assert_eq!(map.hint(Action::SplitRight), "Ctrl+Shift+D |");
        let (_, messages) = crate::config::parse("[keys]\n\"ctrl+b\" = \"zoom\"\n");
        assert!(messages[0].contains("is the leader"), "{messages:?}");
    }

    #[test]
    fn prompts_have_keys_that_can_be_changed() {
        assert_eq!(with("").hint(Action::PrevPrompt), "Alt+Up");
        let map =
            with("key_preset = \"windows-terminal\"\n[keys]\n\"alt+p\" = \"previous-prompt\"");
        assert_eq!(map.hint(Action::PrevPrompt), "Alt+P");
        assert_eq!(map.hint(Action::NextPrompt), "");
        assert!(!map.hint(Action::FocusUp).is_empty());
        let map = with("[keys]\n\"alt+w\" = \"preset web\"\n\"alt+e\" = \"preset Web\"");
        assert_eq!(map.presets().len(), 1);
    }
}
