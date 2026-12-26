//! Changing settings and keys while Halo runs, on their pages and in the file.

use std::collections::BTreeMap;
use std::rc::Rc;

use rune::{Key, KeyEvent, TextEdit, Tx};
use rune_kit::NumberFieldState;

use super::{State, screen};
use crate::config::edit::Edit;
use crate::config::settings::{self, GROUPS, Kind, Setting};
use crate::config::{self, Config, Value};
use crate::keymap::{Chord, Keymap, own_action};
use crate::palette::Action;
use crate::theme;

/// Element key of the text field over the list of keys.
pub const KEYS_INPUT_KEY: &str = "keys-input";

/// What is typed into the fields of the settings page.
#[derive(Default)]
pub struct Page {
    pub numbers: BTreeMap<&'static str, NumberFieldState>,
    pub texts: BTreeMap<&'static str, TextEdit>,
    /// Why what was typed can't be taken.
    pub trouble: BTreeMap<&'static str, String>,
}

/// The list of keys.
pub struct Keys {
    pub query: TextEdit,
    pub matches: Vec<Action>,
    pub selected: usize,
    pub record: Option<Record>,
}

/// Waiting for new keys to be pressed.
pub struct Record {
    pub action: Action,
    /// The leader was pressed first.
    pub leader: bool,
    /// These keys were pressed, but do something else already.
    pub taken: Option<(Chord, Action)>,
    pub trouble: Option<&'static str>,
}

impl Page {
    fn fill(&mut self, setting: &'static Setting, config: &Config) {
        match &setting.kind {
            Kind::Size { field, .. } => {
                // By way of its text, as the nearest f64 has more digits.
                let n = (field.get)(config).to_string().parse().ok();
                self.numbers.insert(setting.key, NumberFieldState::new(n));
            }
            Kind::Count { field, .. } => {
                let n = *(field.get)(config) as f64;
                self.numbers
                    .insert(setting.key, NumberFieldState::new(Some(n)));
            }
            Kind::Text { field, .. } => {
                self.texts
                    .insert(setting.key, TextEdit::new((field.get)(config)));
            }
            Kind::Switch(_) | Kind::Choice { .. } => {}
        }
        self.trouble.remove(setting.key);
    }
}

fn all_settings() -> impl Iterator<Item = &'static Setting> {
    GROUPS.iter().flat_map(|(_, list)| list.iter())
}

/// Actions whose name or keys match, best first.
fn matching(keymap: &Keymap, query: &str) -> Vec<Action> {
    let query = query.trim();
    // Presets only with keys of their own: there can be any number of them.
    let presets = keymap.presets();
    let mut found: Vec<_> = Action::all()
        .into_iter()
        .chain(presets)
        .filter_map(|a| {
            // Keys are looked for as they are shown, such as `ctrl+shift+d`.
            let by_keys = || {
                let shown = |b: &crate::keymap::Bound| b.chord.shown(keymap.leader).to_lowercase();
                keymap
                    .chords(a)
                    .any(|b| shown(b).starts_with(&query.to_lowercase()))
                    .then_some(500)
            };
            a.score(query).or_else(by_keys).map(|score| (score, a))
        })
        .collect();
    if !query.is_empty() {
        found.sort_by_key(|(score, _)| *score);
    }
    found.into_iter().map(|(_, a)| a).collect()
}

impl State {
    // ── Applying ────────────────────────────────────────────────────────────

    /// Use other settings from now on.
    pub fn apply_config(&mut self, config: Config) {
        if config == self.config {
            return;
        }
        let old = std::mem::replace(&mut self.config, config);
        self.keymap = Rc::new(Keymap::new(&self.config));
        self.chrome = theme::Chrome::from_config(&self.config);
        if theme::wear(&self.config.theme) {
            // Rows keep their colors.
            for pane in self.all_panes() {
                pane.view.invalidate_rows();
                if let Some(held) = &mut pane.block {
                    held.dirty = true;
                }
            }
            self.sync_visible();
        }
        if !self.config.control {
            self.events.end();
        }
        if old.prompt != self.config.prompt {
            self.write_prompt();
        }
        if (old.font_size, old.line_height) != (self.config.font_size, self.config.line_height) {
            self.apply_font();
        }
        let (bell, fold) = (self.config.bell, self.config.fold_output);
        for pane in self.all_panes() {
            pane.view.bell_enabled = bell;
            if old.fold_output != fold {
                pane.shared.set_fold_output(fold);
            }
        }
        if self.config.git_branch && !old.git_branch {
            self.branch_changed(None);
        }
        if let Some(page) = &mut self.settings {
            for setting in all_settings().filter(|s| !s.same(&old, &self.config)) {
                page.fill(setting, &self.config);
            }
        }
        self.list_keys();
    }

    /// Have the shells use the chosen prompt.
    pub(super) fn write_prompt(&mut self) {
        if !self.live_mode || rune::is_headless() {
            return;
        }
        let folder = crate::terminal::integration::folder();
        let done = folder.map(|f| crate::prompt::write(&f, &self.config.prompt));
        if let Some(Err(e)) = done {
            self.set_toast(format!("can't change the prompt: {e}"));
        }
    }

    /// Say what is wrong with the settings file.
    pub fn tell_config(&mut self, messages: &[String]) {
        if let Some(first) = messages.first() {
            let more = match messages.len() - 1 {
                0 => String::new(),
                n => format!(" (+{n} more)"),
            };
            self.set_toast(format!("config: {first}{more}"));
        }
    }

    /// Take over what changed in the file. Returns whether to draw again.
    pub(super) fn poll_settings(&mut self) -> bool {
        match self.store.as_mut().and_then(|s| s.poll()) {
            Some(Ok(text)) => {
                let (config, messages) = config::parse_over(&text, &self.config);
                self.apply_config(config);
                self.tell_config(&messages);
                true
            }
            Some(Err(why)) => {
                self.set_toast(format!("halo.toml {why}"));
                true
            }
            None => false,
        }
    }

    // ── Changing ────────────────────────────────────────────────────────────

    /// Change a setting, here and in the file.
    pub fn change(&mut self, key: &str, value: &Value) {
        let Some(setting) = settings::find(key) else {
            return;
        };
        let mut config = self.config.clone();
        match setting.put(&mut config, value) {
            Ok(_) => {
                let literal = setting.literal(&config);
                self.apply_config(config);
                self.write("", key, Some(literal));
                if let Some(page) = &mut self.settings {
                    page.fill(setting, &self.config);
                }
            }
            Err(why) => {
                if let Some(page) = &mut self.settings {
                    let why = why
                        .replace(&format!("`{key}`"), "")
                        .trim_start_matches(": ")
                        .trim()
                        .into();
                    page.trouble.insert(setting.key, why);
                }
            }
        }
    }

    /// Go back to a setting's default, and take its line out of the file.
    pub fn reset(&mut self, setting: &'static Setting) {
        let mut config = self.config.clone();
        setting.copy(&Config::default(), &mut config);
        self.apply_config(config);
        self.write("", setting.key, None);
        if let Some(page) = &mut self.settings {
            page.fill(setting, &self.config);
        }
    }

    fn write(&mut self, table: &'static str, key: &str, value: Option<String>) {
        if let Some(store) = &mut self.store {
            store.edit(Edit {
                table,
                key: key.to_string(),
                value,
            });
        }
    }

    /// Bind a chord, take it away from what it does (`none`), or forget what `[keys]` says of it.
    fn bind(&mut self, chord: Chord, to: Option<&str>) {
        let key = chord.to_string();
        let mut config = self.config.clone();
        match to {
            Some(action) => config.keys.insert(key.clone(), action.to_string()),
            None => config.keys.remove(&key),
        };
        self.apply_config(config);
        self.write("keys", &key, to.map(config::quoted));
    }

    // ── Settings page ───────────────────────────────────────────────────────

    pub fn open_settings(&mut self, tx: &mut Tx) {
        self.leave_cards();
        let mut page = Page::default();
        for setting in all_settings() {
            page.fill(setting, &self.config);
        }
        self.settings = Some(Box::new(page));
        self.commit_layout(tx);
    }

    pub fn close_settings(&mut self, tx: &mut Tx) {
        // What was typed counts, even without Enter.
        let texts: Vec<_> = self
            .settings
            .iter()
            .flat_map(|p| p.texts.keys().copied())
            .collect();
        for key in texts {
            self.take_text(key);
        }
        self.settings = None;
        self.commit_layout(tx);
    }

    /// Use what was typed into a text field.
    pub fn take_text(&mut self, key: &'static str) {
        let Some(text) = self.settings.as_ref().and_then(|p| p.texts.get(key)) else {
            return;
        };
        let text = text.text.trim().to_string();
        let same = settings::find(key).is_some_and(|s| match &s.kind {
            Kind::Text { field, .. } => *(field.get)(&self.config) == text,
            _ => true,
        });
        if !same {
            self.change(key, &Value::Str(text));
        } else if let Some(page) = &mut self.settings {
            page.trouble.remove(key);
        }
    }

    pub(super) fn leave_cards(&mut self) {
        self.leader = false;
        self.help = None;
        self.palette = false;
        self.settings = None;
        self.keys = None;
        self.preset_form = None;
        self.overview = None;
        self.ime_preedit.clear();
        let _ = self.close_find();
    }

    pub fn open_settings_file(&mut self) {
        let Some(path) = self.store.as_ref().map(|s| s.path.clone()) else {
            self.set_toast("there is no settings file");
            return;
        };
        let make = || {
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)?;
            screen::open_in_editor(&self.config.editor, &path, 1)
        };
        if let Err(e) = make() {
            self.set_toast(format!("could not open the settings file: {e}"));
        }
    }

    // ── List of keys ────────────────────────────────────────────────────────

    pub fn open_keys(&mut self, tx: &mut Tx) {
        self.leave_cards();
        self.keys = Some(Box::new(Keys {
            query: TextEdit::new(""),
            matches: matching(&self.keymap, ""),
            selected: 0,
            record: None,
        }));
        tx.focus(KEYS_INPUT_KEY, false);
        self.commit_layout(tx);
    }

    pub fn close_keys(&mut self, tx: &mut Tx) {
        self.keys = None;
        self.commit_layout(tx);
    }

    /// List the keys again after they or the query changed.
    pub fn list_keys(&mut self) {
        if let Some(keys) = &mut self.keys {
            keys.matches = matching(&self.keymap, &keys.query.text);
            keys.selected = keys.selected.min(keys.matches.len().saturating_sub(1));
        }
    }

    fn selected_action(&self) -> Option<Action> {
        let keys = self.keys.as_ref()?;
        keys.matches.get(keys.selected).copied()
    }

    /// Wait for new keys for the selected action.
    pub fn record_keys(&mut self, tx: &mut Tx) {
        let Some(action) = self.selected_action() else {
            return;
        };
        if let Some(keys) = &mut self.keys {
            keys.record = Some(Record {
                action,
                leader: false,
                taken: None,
                trouble: None,
            });
        }
        tx.instant();
    }

    fn stop_recording(&mut self, tx: &mut Tx) {
        if let Some(keys) = &mut self.keys {
            keys.record = None;
        }
        tx.focus(KEYS_INPUT_KEY, false);
        tx.instant();
    }

    /// Give an action these keys in place of those it was given before.
    fn give_keys(&mut self, action: Action, chord: Chord) {
        for old in self.own_keys(action) {
            if old != chord {
                self.bind(old, None);
            }
        }
        if own_action(chord) == Some(action) && self.config.key_preset == "halo" {
            self.bind(chord, None);
        } else {
            self.bind(chord, Some(&action.name()));
        }
    }

    /// The chords `[keys]` gives an action.
    fn own_keys(&self, action: Action) -> Vec<Chord> {
        let name = action.name();
        let ours = self.config.keys.iter().filter(|(_, a)| **a == name);
        ours.filter_map(|(chord, _)| Chord::parse(chord).ok())
            .collect()
    }

    /// Take all keys from the selected action.
    fn remove_keys(&mut self) {
        let Some(action) = self.selected_action() else {
            return;
        };
        for chord in self.own_keys(action) {
            self.bind(chord, None);
        }
        let rest: Vec<_> = self.keymap.chords(action).map(|b| b.chord).collect();
        for chord in rest {
            self.bind(chord, Some("none"));
        }
    }

    /// Give the selected action the keys it had at first.
    pub fn reset_keys(&mut self) {
        let Some(action) = self.selected_action() else {
            return;
        };
        for chord in self.own_keys(action) {
            self.bind(chord, None);
        }
        // Those that were taken away, but not those that now do something else.
        let mut without = self.config.clone();
        without.keys.clear();
        let first = Keymap::new(&without);
        let back: Vec<_> = first.chords(action).map(|b| b.chord).collect();
        for chord in back {
            if self.keymap.at(chord).is_some_and(|b| b.action.is_none()) {
                self.bind(chord, None);
            }
        }
    }

    /// A key pressed while the list of keys is open. Returns whether it was taken.
    pub(super) fn keys_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let m = ev.mods;
        let (ctrl, plain) = (m.ctrl || m.cmd, !m.ctrl && !m.cmd && !m.alt);
        let recording = self.keys.as_ref().is_some_and(|k| k.record.is_some());
        if recording {
            self.recorded(ev, tx);
            return true;
        }
        let step = match ev.key {
            Key::Escape => {
                self.close_keys(tx);
                return true;
            }
            Key::Up if plain => -1,
            Key::Down if plain => 1,
            Key::Enter if plain => {
                self.record_keys(tx);
                return true;
            }
            Key::Delete if plain && !m.shift => {
                self.remove_keys();
                tx.instant();
                return true;
            }
            Key::Delete if ctrl && !m.alt => {
                self.reset_keys();
                tx.instant();
                return true;
            }
            _ => return (ctrl || m.alt) && !super::is_editing_chord(ev),
        };
        if let Some(keys) = self.keys.as_mut().filter(|k| !k.matches.is_empty()) {
            let n = keys.matches.len() as isize;
            keys.selected = (keys.selected as isize + step).rem_euclid(n) as usize;
        }
        tx.instant();
        true
    }

    fn recorded(&mut self, ev: &KeyEvent, tx: &mut Tx) {
        let leader_key = self.keymap.leader;
        let Some(record) = self.keys.as_mut().and_then(|k| k.record.as_mut()) else {
            return;
        };
        tx.instant();
        record.trouble = None;
        if ev.key == Key::Escape {
            return self.stop_recording(tx);
        }
        let action = record.action;
        if let Some((chord, _)) = record.taken {
            if ev.key == Key::Enter {
                self.give_keys(action, chord);
                self.stop_recording(tx);
            }
            return;
        }
        let Some(chord) = Chord::of(ev) else { return };
        if !record.leader && chord == leader_key {
            record.leader = true;
            return;
        }
        let chord = if record.leader {
            chord.after_leader()
        } else {
            chord
        };
        if chord.types() {
            record.trouble =
                Some("That key is needed to type. Hold Ctrl or Alt, or press the leader first");
            return;
        }
        match self
            .keymap
            .at(chord)
            .and_then(|b| b.action)
            .filter(|a| *a != action)
        {
            Some(other) => {
                if let Some(record) = self.keys.as_mut().and_then(|k| k.record.as_mut()) {
                    record.taken = Some((chord, other));
                }
            }
            None => {
                self.give_keys(action, chord);
                self.stop_recording(tx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rune::Mods;

    use super::super::on_key_capture;
    use super::*;
    use crate::block::project::tests::Sample;
    use crate::config::store::Store;

    fn event(key: Key, ctrl: bool, shift: bool) -> KeyEvent {
        KeyEvent {
            key,
            mods: Mods {
                ctrl,
                cmd: ctrl,
                shift,
                ..Mods::NONE
            },
        }
    }

    fn typed(c: char) -> KeyEvent {
        event(Key::Text(c.to_string()), false, false)
    }

    /// A state whose settings file holds `text`.
    fn state(name: &str, text: &str) -> (Sample, State) {
        let sample = Sample::new(name);
        let path = sample.0.join("halo.toml");
        std::fs::write(&path, text).unwrap();
        let mut s = State::demo_showcase();
        s.store = Some(Store::open(path, None));
        let (config, _) = config::parse(text);
        s.apply_config(config);
        (sample, s)
    }

    /// The file once every change is in it.
    fn file(sample: &Sample, s: &mut State) -> String {
        for _ in 0..8 {
            s.poll_settings();
        }
        std::fs::read_to_string(sample.0.join("halo.toml")).unwrap()
    }

    #[test]
    fn a_change_edits_one_line_and_the_open_panes() {
        let text = "# Mine\nfont_size = 14 # good\nbell = true\n";
        let (dir, mut s) = state("settings-change", text);
        let before = s.base_style;
        s.change("font_size", &Value::Float(18.0));
        assert_eq!(file(&dir, &mut s), text.replace("14", "18"));
        assert_eq!(s.font_size(), 18.0);
        assert!(s.base_style != before && !s.metrics_ready);
        s.change("bell", &Value::Bool(false));
        assert!(s.all_panes().all(|p| !p.view.bell_enabled));
        s.reset(settings::find("font_size").unwrap());
        assert_eq!(file(&dir, &mut s), "# Mine\nbell = false\n");
        assert_eq!(s.font_size(), 13.5);
        // The palette's switches are kept too.
        s.toggle_density();
        assert!(s.chrome.slim);
        assert_eq!(
            file(&dir, &mut s),
            "# Mine\nbell = false\ndensity = \"slim\"\n"
        );
        assert!(s.chrome.slim && !s.config.bell);
    }

    #[test]
    fn a_theme_is_saved_and_colors_what_is_on_screen() {
        let (dir, mut s) = state("settings-theme", "bell = true\n");
        s.sync_visible();
        let id = s.active_pane().unwrap().id;
        let rows = |s: &State| s.pane(id).unwrap().view.handles();
        let old = rows(&s);
        assert!(!old.is_empty());
        s.run_action(Action::Theme(7), &mut Tx::default());
        assert_eq!(theme::LOOKS[theme::now()].name, "nord");
        assert!(file(&dir, &mut s).contains("theme = \"nord\""));
        // Every row is made anew.
        let new = rows(&s);
        assert_eq!(new.len(), old.len());
        assert!(!new.iter().zip(&old).any(|(a, b)| std::rc::Rc::ptr_eq(a, b)));
        s.reset(settings::find("theme").unwrap());
        assert_eq!(theme::now(), 0);
    }

    #[test]
    fn a_change_from_outside_applies_and_a_bad_line_keeps_the_old_value() {
        let (dir, mut s) = state("settings-outside", "font_size = 14\nleader = \"ctrl+a\"\n");
        std::fs::write(
            dir.0.join("halo.toml"),
            "font_size = big\ndensity = \"slim\"\n",
        )
        .unwrap();
        // Any edit reads the file again first.
        s.change("meters", &Value::Bool(true));
        assert!(s.poll_settings());
        assert_eq!(
            (s.config.font_size, s.config.density.as_str()),
            (14.0, "slim")
        );
        assert_eq!(
            (s.config.leader.as_str(), s.config.meters),
            ("ctrl+b", true)
        );
        assert!(
            s.toast.as_ref().is_some_and(|t| t.text.contains("line 1")),
            "{:?}",
            s.toast
        );
        assert_eq!(
            file(&dir, &mut s),
            "font_size = big\ndensity = \"slim\"\nmeters = true\n"
        );
    }

    #[test]
    fn text_is_checked_before_it_is_taken() {
        let (dir, mut s) = state("settings-text", "");
        let mut tx = Tx::default();
        assert!(on_key_capture(
            &mut s,
            &event(Key::Command(','), true, false),
            &mut tx
        ));
        let put = |s: &mut State, text: &str| {
            s.settings
                .as_mut()
                .unwrap()
                .texts
                .insert("leader", TextEdit::new(text));
            s.take_text("leader");
        };
        put(&mut s, "b");
        assert!(s.settings.as_ref().unwrap().trouble["leader"].contains("modifier"));
        assert_eq!(file(&dir, &mut s), "");
        assert_eq!(s.config.leader, "ctrl+b");
        put(&mut s, "Ctrl+A");
        assert!(s.settings.as_ref().unwrap().trouble.is_empty());
        assert_eq!(file(&dir, &mut s), "leader = \"ctrl+a\"\n");
        assert_eq!(s.keymap.hint(Action::Zoom), "Ctrl+A z");
        assert!(on_key_capture(
            &mut s,
            &event(Key::Escape, false, false),
            &mut tx
        ));
        assert!(s.settings.is_none());
    }

    #[test]
    fn new_keys_are_recorded_and_conflicts_asked_about() {
        let (dir, mut s) = state("settings-keys", "");
        let mut tx = Tx::default();
        let pick = |s: &mut State, action: Action| {
            let keys = s.keys.as_mut().unwrap();
            keys.selected = keys.matches.iter().position(|a| *a == action).unwrap();
        };
        s.open_keys(&mut tx);
        pick(&mut s, Action::ToggleMotion);
        let press =
            |s: &mut State, ev: KeyEvent| assert!(on_key_capture(s, &ev, &mut Tx::default()));
        press(&mut s, event(Key::Enter, false, false));
        // A plain letter can't be taken from the terminal.
        press(&mut s, typed('q'));
        assert!(
            s.keys
                .as_ref()
                .unwrap()
                .record
                .as_ref()
                .unwrap()
                .trouble
                .is_some()
        );
        press(&mut s, event(Key::Command('b'), true, false));
        press(&mut s, typed('~'));
        assert!(s.keys.as_ref().unwrap().record.is_none());
        assert_eq!(
            file(&dir, &mut s),
            "[keys]\n\"leader ~\" = \"toggle-motion\"\n"
        );
        // Taken keys are only given away after Enter, and replace the ones from before.
        press(&mut s, event(Key::Enter, false, false));
        press(&mut s, event(Key::Command('d'), true, true));
        let taken = s.keys.as_ref().unwrap().record.as_ref().unwrap().taken;
        assert_eq!(taken.map(|(_, a)| a), Some(Action::SplitRight));
        press(&mut s, event(Key::Enter, false, false));
        assert_eq!(
            file(&dir, &mut s),
            "[keys]\n\"ctrl+shift+d\" = \"toggle-motion\"\n"
        );
        assert_eq!(s.keymap.hint(Action::ToggleMotion), "Ctrl+Shift+D");
        // Without any keys, and back to the first ones.
        pick(&mut s, Action::Zoom);
        press(&mut s, event(Key::Delete, false, false));
        assert_eq!(s.keymap.hint(Action::Zoom), "");
        assert!(file(&dir, &mut s).contains("\"leader z\" = \"none\""));
        press(&mut s, event(Key::Delete, true, false));
        assert_eq!(s.keymap.hint(Action::Zoom), "Ctrl+B z");
        pick(&mut s, Action::ToggleMotion);
        press(&mut s, event(Key::Delete, true, false));
        assert_eq!(s.keymap.hint(Action::ToggleMotion), "");
        assert_eq!(file(&dir, &mut s), "[keys]\n");
        // Keys can be looked up by pressing what they are called.
        s.keys.as_mut().unwrap().query = TextEdit::new("ctrl+shift+w");
        s.list_keys();
        assert_eq!(s.keys.as_ref().unwrap().matches, [Action::ClosePane]);
    }
}
