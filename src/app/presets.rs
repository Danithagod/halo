//! Workspace presets in the window: saving the workspace on screen as one, changing one, and
//! opening one with everything in it running (see [`crate::preset`] for the files).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rune::{Key, KeyEvent, TextEdit, Tx};

use super::picker::{PickItem, PickerKind};
use super::{Confirm, PaneKind, State, screen};
use crate::preset::{self, Entry, NAME_MAX, Preset, PresetPane};
use crate::session;
use crate::terminal::Pane;
use crate::tiling::{NodeId, Number, PaneId, TileTree};

/// Element key of the field with the name.
pub const PRESET_NAME_KEY: &str = "preset-name";

/// The card a preset is saved or changed on.
pub struct PresetForm {
    /// The file of the preset that is changed. A new one has none yet.
    pub file: Option<PathBuf>,
    pub name: TextEdit,
    pub folder: TextEdit,
    pub preset: Preset,
    /// The command of each pane that has a shell.
    pub runs: BTreeMap<Number, TextEdit>,
    pub trouble: String,
    /// The name of a preset that saving again replaces.
    replaces: Option<String>,
}

/// What a pane is called where there isn't much room.
pub fn pane_name(p: &PresetPane) -> String {
    match (p.name.as_str(), p.show.as_str()) {
        ("", "") => "shell".into(),
        ("", show) => show.into(),
        (name, _) => name.into(),
    }
}

/// The path of a file or folder in what a block saves of itself.
fn block_path<'a>(kind: &str, saved: &'a str) -> &'a str {
    match kind {
        "viewer" => saved.split_once(' ').map_or("", |(_, path)| path),
        "text" => ["read ", "edit "]
            .iter()
            .find_map(|how| saved.strip_prefix(how))
            .unwrap_or(saved),
        "note" | "tasks" => "",
        _ => saved,
    }
}

impl State {
    fn presets_folder(&self) -> Option<PathBuf> {
        let session = self
            .session_path()
            .or_else(|| self.live_mode.then(session::default_path).flatten())?;
        Some(preset::folder(&session))
    }

    /// Read the presets again: they are files that anything can change.
    pub(super) fn read_presets(&mut self) {
        self.presets = self
            .presets_folder()
            .map(|folder| preset::list(&folder))
            .unwrap_or_default();
    }

    fn preset_called(&self, name: &str) -> Option<&Entry> {
        self.presets.iter().find(|e| e.is(name))
    }

    /// The folder the user is in.
    pub(super) fn folder_now(&self) -> String {
        self.terminal().map(Pane::current_dir).unwrap_or_default()
    }

    // ── Opening ─────────────────────────────────────────────────────────────

    /// The preset that a new workspace in `folder` is made from. None twice.
    pub(super) fn preset_for(&self, folder: &str) -> Option<Preset> {
        let open = |p: &Preset| {
            let is = |w: &super::Workspace| w.preset.as_deref() == Some(p.name.as_str());
            self.workspaces.iter().any(is)
        };
        self.presets
            .iter()
            .filter_map(|e| e.preset.as_ref().ok())
            .find(|p| p.is_for(folder) && !open(p))
            .cloned()
    }

    /// Open a preset by name, in `folder` if it has none of its own.
    pub(super) fn open_preset(
        &mut self,
        name: &str,
        folder: Option<&str>,
    ) -> Result<Vec<PaneId>, String> {
        self.read_presets();
        let entry = self
            .preset_called(name)
            .ok_or_else(|| format!("no preset called {name}"))?;
        let preset = match &entry.preset {
            Ok(preset) => preset.clone(),
            Err(why) => return Err(format!("preset {name}: {why}")),
        };
        self.workspace_from(&preset, folder)
    }

    /// Open one that was picked, and say what went wrong.
    pub(super) fn use_preset(&mut self, name: &str, tx: &mut Tx) {
        if let Err(why) = self.open_preset(name, None) {
            self.set_toast(why);
        }
        self.commit_layout(tx);
    }

    /// A new workspace with the panes of `preset`, on screen.
    pub(super) fn workspace_from(
        &mut self,
        preset: &Preset,
        folder: Option<&str>,
    ) -> Result<Vec<PaneId>, String> {
        let now = folder.map_or_else(|| self.folder_now(), String::from);
        let root = preset::seen_from(Path::new(&now), &preset.folder);
        if self.live_mode && !root.is_dir() {
            return Err(format!(
                "preset {}: there is no folder {}",
                preset.name,
                root.display()
            ));
        }
        let numbers = preset.numbers();
        let ws = self.add_workspace(&preset.name);
        self.workspaces[ws].preset = Some(preset.name.clone());
        self.active_ws = ws;
        self.leader = false;
        let _ = self.close_find();
        self.unfocus_float();
        self.ime_preedit.clear();

        let mut ids: BTreeMap<Number, PaneId> = BTreeMap::new();
        let mut starts = Vec::new();
        let mut edge = Vec::new();
        for &n in &numbers {
            let plan = preset.pane(n);
            let own = preset::seen_from(&root, &plan.folder);
            // A folder that is gone doesn't keep the rest from opening.
            let own = if self.live_mode && !own.is_dir() {
                root.clone()
            } else {
                own
            };
            let own = own.to_string_lossy().into_owned();
            let pane = match self.preset_block(&plan, &root) {
                Some(mut pane) => {
                    pane.cwd = own;
                    if plan.show == "files" {
                        edge.push(pane.id);
                    }
                    pane
                }
                None => {
                    let pane = self.new_pane(32, 110, PaneKind::Live(Some(&own)));
                    if !plan.run.is_empty() {
                        starts.push((pane.id, plan.run.clone()));
                    }
                    pane
                }
            };
            let mut pane = pane;
            pane.name = Some(plan.name.clone()).filter(|n| !n.is_empty());
            ids.insert(n, pane.id);
            self.workspaces[ws].panes.insert(pane.id, pane);
        }
        let splits: Vec<NodeId> = (0..preset.layout.split_count())
            .map(|_| self.alloc_node())
            .collect();
        let mut tree = TileTree::from_shape(&preset.layout, &ids, &splits)
            .ok_or("the layout can't be used")?;
        tree.edge = edge;
        let order = tree.pane_ids();
        let w = &mut self.workspaces[ws];
        let shell = |id: &&PaneId| w.panes.get(id).is_some_and(|p| p.block.is_none());
        w.active = order.iter().find(shell).or(order.first()).copied();
        w.tree = tree;
        self.starting.extend(starts);
        self.start_commands();
        self.set_toast(format!("opened {}", preset.name));
        Ok(order)
    }

    /// The pane of a plan that isn't a shell.
    fn preset_block(&mut self, plan: &PresetPane, root: &Path) -> Option<Pane> {
        let kind = plan.show.as_str();
        let path = || {
            preset::seen_from(root, &plan.path)
                .to_string_lossy()
                .into_owned()
        };
        let saved = match kind {
            "" | "output" => return None,
            "note" => self.note_path()?,
            "tasks" => String::new(),
            // Without a path it follows the terminal.
            "files" if plan.path.is_empty() => String::new(),
            "viewer" => format!("0 {}", path()),
            _ => path(),
        };
        self.block_pane(kind, &saved)
    }

    /// Run what presets start with in their shells. Before there are shells, it waits.
    pub(super) fn start_commands(&mut self) {
        if !self.live_mode || self.waker.is_none() {
            return;
        }
        for (id, command) in std::mem::take(&mut self.starting) {
            if let Some(pane) = self.pane(id) {
                crate::control::run_when_ready(Arc::clone(&pane.shared), command);
            }
        }
    }

    // ── Saving ──────────────────────────────────────────────────────────────

    /// The workspace on screen as a preset. The command that runs in `skip` is left out.
    fn as_preset(&self, skip: Option<PaneId>) -> Option<Preset> {
        let w = self.ws()?;
        // A table of a command's output can't be had without the output.
        let kept: Vec<PaneId> = (w.tree.pane_ids().into_iter())
            .filter(|id| w.panes.get(id).is_some_and(|p| p.shell != "output"))
            .collect();
        let number = |id| {
            kept.iter()
                .position(|k| *k == id)
                .map(|i| Number(i as u64 + 1))
        };
        let layout = preset::renumbered(&w.tree.shape()?, &number)?;

        // The folder most of the others are in.
        let shells: Vec<&Pane> = (kept.iter().filter_map(|id| w.panes.get(id)))
            .filter(|p| p.block.is_none())
            .collect();
        let dirs: Vec<PathBuf> = shells.iter().map(|p| p.current_dir().into()).collect();
        let holds = |dir: &PathBuf| dirs.iter().filter(|d| d.starts_with(dir)).count();
        let root = (dirs.iter().rev())
            .max_by_key(|d| holds(d))
            .cloned()
            .unwrap_or_else(|| self.folder_now().into());

        let mut panes = BTreeMap::new();
        for (n, pane) in (1..)
            .map(Number)
            .zip(kept.iter().filter_map(|id| w.panes.get(id)))
        {
            let mut plan = PresetPane {
                name: pane.name.clone().unwrap_or_default(),
                ..PresetPane::default()
            };
            match &pane.block {
                Some(held) => {
                    plan.show = held.block.kind().into();
                    let saved = held.block.saved();
                    let path = block_path(&plan.show, &saved);
                    if !path.is_empty() {
                        plan.path = match preset::written(Path::new(path), &root) {
                            // Said, so that it doesn't follow the terminal instead.
                            here if here.is_empty() => ".".into(),
                            path => path,
                        };
                    }
                }
                None => {
                    plan.folder = preset::written(Path::new(&pane.current_dir()), &root);
                    // Only what the shell itself says: it runs each time the preset is opened.
                    plan.run = pane
                        .really_running()
                        .filter(|c| Some(pane.id) != skip && !c.contains(char::is_control))
                        .unwrap_or_default();
                }
            }
            if plan != PresetPane::default() {
                panes.insert(n, plan);
            }
        }
        // `Workspace 3` says nothing about what is in it.
        let last = || {
            root.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let name = match w.name.strip_prefix("Workspace ") {
            Some(n) if n.bytes().all(|b| b.is_ascii_digit()) => last(),
            _ => w.name.clone(),
        };
        Some(Preset {
            name,
            folder: preset::written(&root, Path::new("")),
            auto: false,
            layout,
            panes,
        })
    }

    /// Open the card that saves the workspace on screen.
    pub fn open_save_preset(&mut self, tx: &mut Tx) {
        if self.presets_folder().is_none() {
            return self.set_toast("presets need a place to be saved");
        }
        self.read_presets();
        let Some(mut preset) = self.as_preset(None) else {
            return;
        };
        preset.auto = self.presets.iter().all(|e| {
            let p = e.preset.as_ref();
            p.is_err() || p.is_ok_and(|p| !p.is_for(&preset.folder))
        });
        self.open_preset_form(None, preset, tx);
    }

    /// Open the card that changes a preset, or its file when it can't be read.
    pub(super) fn change_preset(&mut self, name: &str, tx: &mut Tx) {
        let Some(entry) = self.preset_called(name).cloned() else {
            return;
        };
        match entry.preset {
            Ok(preset) => self.open_preset_form(Some(entry.file), preset, tx),
            Err(_) => self.open_preset_file(&entry.file),
        }
    }

    fn open_preset_form(&mut self, file: Option<PathBuf>, preset: Preset, tx: &mut Tx) {
        self.leave_cards();
        self.picker = None;
        let mut name = TextEdit::new(&preset.name);
        // Selected, so typing replaces it.
        name.set_selection(0, name.text.len());
        let runs = preset
            .numbers()
            .into_iter()
            .map(|n| (n, preset.pane(n)))
            .filter(|(_, p)| p.show.is_empty())
            .map(|(n, p)| (n, TextEdit::new(&p.run)))
            .collect();
        self.preset_form = Some(PresetForm {
            file,
            name,
            folder: TextEdit::new(&preset.folder),
            preset,
            runs,
            trouble: String::new(),
            replaces: None,
        });
        tx.focus(PRESET_NAME_KEY, false);
        self.commit_layout(tx);
    }

    pub(super) fn preset_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        match ev.key {
            Key::Escape => {
                self.close_preset_form(tx);
                true
            }
            Key::Enter if !ev.mods.alt => {
                self.save_preset_form(tx);
                true
            }
            _ => (ev.mods.ctrl || ev.mods.cmd || ev.mods.alt) && !super::is_editing_chord(ev),
        }
    }

    pub fn close_preset_form(&mut self, tx: &mut Tx) {
        self.preset_form = None;
        self.commit_layout(tx);
    }

    pub fn save_preset_form(&mut self, tx: &mut Tx) {
        let now = self.folder_now();
        let Some(form) = &mut self.preset_form else {
            return;
        };
        let mut preset = form.preset.clone();
        preset.name = form.name.text.trim().chars().take(NAME_MAX).collect();
        preset.folder = match form.folder.text.trim() {
            "" => String::new(),
            typed => {
                let folder = preset::seen_from(Path::new(&now), typed);
                preset::written(&folder, Path::new(""))
            }
        };
        for (n, run) in &form.runs {
            preset.panes.entry(*n).or_default().run = run.text.trim().to_string();
        }
        preset.panes.retain(|_, p| *p != PresetPane::default());
        let file = form.file.clone();
        let may_replace = (form.replaces.as_ref()).is_some_and(|r| *r == preset.name);

        let result = if preset.auto && preset.folder.is_empty() {
            Err("To open by itself it needs a folder".to_string())
        } else {
            self.save_preset(&preset, file, may_replace)
        };
        match result {
            Ok(()) => {
                let was = self.preset_form.take().filter(|f| f.file.is_some());
                match was {
                    // It may have got another name.
                    Some(form) => {
                        let old = Some(form.preset.name);
                        for w in self.workspaces.iter_mut().filter(|w| w.preset == old) {
                            w.preset = Some(preset.name.clone());
                        }
                    }
                    None => self.came_from(self.active_ws, &preset.name),
                }
                let text = format!("saved {}", preset.name);
                self.set_toast_with(text, crate::palette::Action::Presets, "open a preset");
            }
            Err(why) => {
                let taken = self.preset_called(&preset.name).is_some() && !may_replace;
                if let Some(form) = &mut self.preset_form {
                    form.trouble = why;
                    form.replaces = taken.then_some(preset.name);
                }
            }
        }
        self.commit_layout(tx);
    }

    /// Write a preset to `file`, or to one of its own. It takes the place of another one with its
    /// name only if it may.
    fn save_preset(
        &mut self,
        preset: &Preset,
        file: Option<PathBuf>,
        may_replace: bool,
    ) -> Result<(), String> {
        let folder = self
            .presets_folder()
            .ok_or("presets need a place to be saved")?;
        if preset.name.is_empty() {
            return Err("It needs a name".into());
        }
        self.read_presets();
        let other = (self.preset_called(&preset.name))
            .map(|e| e.file.clone())
            .filter(|f| Some(f) != file.as_ref());
        if other.is_some() && !may_replace {
            return Err(format!(
                "There is a preset called {} already. Save again to replace it",
                preset.name
            ));
        }
        let text = preset.to_text();
        // What was written has to be read again.
        Preset::from_text(&text)?;
        let to = (other.clone().or(file.clone()))
            .unwrap_or_else(|| preset::new_file(&folder, &preset.name, &self.presets));
        session::write(&to, &text)?;
        if let (Some(old), Some(_)) = (file, other) {
            std::fs::remove_file(old).map_err(|e| e.to_string())?;
        }
        self.read_presets();
        Ok(())
    }

    /// The workspace a preset was saved from counts as opened from it. Otherwise the next one in
    /// its folder would start everything a second time.
    fn came_from(&mut self, ws: usize, name: &str) {
        if let Some(w) = self.workspaces.get_mut(ws) {
            w.preset = Some(name.into());
        }
    }

    /// Save the workspace of `pane` as the command line asks.
    pub(super) fn save_preset_as(
        &mut self,
        name: &str,
        pane: Option<PaneId>,
        auto: bool,
        force: bool,
    ) -> Result<(), String> {
        let before = self.active_ws;
        let holds = |w: &super::Workspace| pane.is_some_and(|id| w.panes.contains_key(&id));
        if let Some(i) = self.workspaces.iter().position(holds) {
            self.active_ws = i;
        }
        let preset = self.as_preset(pane);
        let from = std::mem::replace(&mut self.active_ws, before);
        let mut preset = preset.ok_or("there is nothing to save")?;
        preset.name = name.trim().chars().take(NAME_MAX).collect();
        preset.auto = auto;
        self.save_preset(&preset, None, force)
            .map_err(|why| why.replace("Save again", "Add --force"))?;
        self.came_from(from, &preset.name);
        Ok(())
    }

    /// Open the preset that is changed in the user's editor.
    pub fn edit_preset_file(&mut self, tx: &mut Tx) {
        if let Some(file) = self.preset_form.take().and_then(|f| f.file) {
            self.open_preset_file(&file);
        }
        self.commit_layout(tx);
    }

    fn open_preset_file(&mut self, file: &Path) {
        if let Err(e) = screen::open_in_editor(&self.config.editor, file, 1) {
            self.set_toast(format!("can't open the preset: {e}"));
        }
    }

    // ── The list ────────────────────────────────────────────────────────────

    pub fn open_presets(&mut self, tx: &mut Tx) {
        self.read_presets();
        self.open_picker(PickerKind::Presets, tx);
    }

    pub(super) fn preset_items(&self) -> Vec<PickItem> {
        self.presets
            .iter()
            .map(|e| {
                let (detail, tag) = match &e.preset {
                    Ok(p) => (
                        match p.folder.as_str() {
                            "" => p.summary(),
                            folder => format!("{} · {folder}", p.summary()),
                        },
                        if p.auto { "by itself" } else { "" },
                    ),
                    Err(why) => (why.clone(), "can't be read"),
                };
                PickItem {
                    id: e.name(),
                    label: e.name(),
                    detail,
                    tag: tag.into(),
                }
            })
            .collect()
    }

    /// The presets as `halo preset` prints them.
    pub(super) fn preset_lines(&mut self) -> String {
        self.read_presets();
        self.preset_items()
            .iter()
            .map(|i| format!("{}\t{}\t{}\n", i.label, i.detail, i.tag))
            .collect()
    }

    pub(super) fn ask_delete_preset(&mut self, name: &str, tx: &mut Tx) {
        let Some(entry) = self.preset_called(name) else {
            return;
        };
        let (file, name) = (entry.file.clone(), entry.name());
        let text = match &entry.preset {
            Ok(p) => p.summary(),
            Err(_) => String::new(),
        };
        self.ask(Confirm::DeletePreset { file, name, text }, tx);
    }

    pub(super) fn delete_preset(&mut self, file: &Path) {
        let gone = session::may_change(file)
            .and_then(|()| std::fs::remove_file(file).map_err(|e| e.to_string()));
        if let Err(e) = gone {
            self.set_toast(format!("can't delete the preset: {e}"));
        }
        self.read_presets();
        self.recompute_picker();
    }

    // ── Scenes ──────────────────────────────────────────────────────────────

    pub(super) fn demo_preset(&mut self, tx: &mut Tx) {
        let Some(mut preset) = self.as_preset(None) else {
            return;
        };
        preset.auto = true;
        for (n, run) in [(1, "npm run dev"), (2, "cargo watch -x test")] {
            preset.panes.entry(Number(n)).or_default().run = run.into();
        }
        let git = preset.panes.entry(Number(4)).or_default();
        (git.show, git.path) = ("git".into(), ".".into());
        self.open_preset_form(None, preset, tx);
    }

    pub(super) fn demo_presets(&mut self, tx: &mut Tx) {
        let entry = |text: &str| Entry {
            file: "web.toml".into(),
            preset: Preset::from_text(text),
        };
        self.open_picker(PickerKind::Presets, tx);
        self.presets = vec![
            entry(concat!(
                "name = \"api\"\nfolder = \"C:/code/api\"\nlayout = \"1 | 2\"\n",
                "[1]\nrun = \"cargo watch -x run\"\n[2]\nshow = \"git\"\n"
            )),
            entry("name = \"scratch\"\nlayout = \"1 | 2 | 3\"\n"),
            entry(concat!(
                "name = \"web\"\nfolder = \"C:/code/web\"\nauto = true\n",
                "[1]\nrun = \"npm run dev\"\n"
            )),
        ];
        self.recompute_picker();
    }
}

#[cfg(test)]
mod tests {
    use rune::Mods;

    use super::*;
    use crate::app::on_key_capture;
    use crate::block::project::tests::Sample;
    use crate::palette::Action;

    fn press(s: &mut State, key: Key, mods: Mods) {
        on_key_capture(s, &KeyEvent { key, mods }, &mut Tx::default());
    }

    /// Two shells and a git pane in a project, with something running in the first.
    fn state(p: &Sample) -> State {
        let mut s = State::demo_quad();
        s.state_path = Some(p.0.join("state").join("session"));
        s.new_workspace_in(Some(&p.0.to_string_lossy()));
        let first = s.active_pane().unwrap().id;
        s.split_active(crate::tiling::SplitDir::Right);
        let lib = p.0.join("src").join("lib").to_string_lossy().into_owned();
        s.active_pane_mut().unwrap().cwd = lib;
        s.active_pane_mut().unwrap().name = Some("lib".into());
        s.toggle_block("git", &mut Tx::default());
        let shared = &s.pane(first).unwrap().shared;
        let key = shared.give_key();
        let say = format!("\x1b]133;A;{key}\x07$ npm run dev\r\n\x1b]133;C;{key}npm run dev\x07");
        shared.feed(say.as_bytes());
        // Something in the other one only says that it runs.
        s.active_pane().unwrap().shared.feed(b"\x1b]133;C;evil\x07");
        s
    }

    #[test]
    fn a_workspace_is_saved_and_opened_again() {
        let p = Sample::new("preset");
        let mut s = state(&p);
        let tx = &mut Tx::default();
        s.run_action(Action::SavePreset, tx);
        let form = s.preset_form.as_ref().unwrap();
        // Named after its folder, as the workspace has no name of its own.
        let folder = p.0.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(form.name.text, folder);
        assert_eq!(form.runs[&Number(1)].text, "npm run dev");
        assert_eq!(form.preset.pane(Number(2)).folder, "src/lib");
        assert_eq!(form.preset.pane(Number(2)).name, "lib");
        assert_eq!(form.preset.pane(Number(3)).show, "git");
        assert_eq!(form.runs.len(), 2);
        assert!(form.preset.auto);

        s.preset_form.as_mut().unwrap().name = TextEdit::new("My Web");
        s.preset_form
            .as_mut()
            .unwrap()
            .runs
            .insert(Number(2), TextEdit::new(" npm test "));
        press(&mut s, Key::Enter, Mods::NONE);
        assert!(s.preset_form.is_none());
        let file = p.0.join("state").join("presets").join("My-Web.toml");
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("run = \"npm test\"")
        );

        // A new workspace in that folder is made from it, but only while there is none. The one
        // it was saved from is one.
        assert_eq!(s.ws().unwrap().preset.as_deref(), Some("My Web"));
        s.active_pane_mut().unwrap().cwd = p.0.to_string_lossy().into_owned();
        s.last_terminal = None;
        let count = s.workspaces.len();
        s.run_action(Action::NewWorkspace, tx);
        assert_eq!(s.ws().unwrap().preset, None);
        s.close_workspace(count);
        s.workspaces[count - 1].preset = None;
        s.select_workspace(count - 1);
        s.run_action(Action::NewWorkspace, tx);
        assert_eq!(s.workspaces.len(), count + 1);
        let w = s.ws().unwrap();
        assert_eq!(
            (w.name.as_str(), w.preset.as_deref()),
            ("My Web", Some("My Web"))
        );
        let kinds: Vec<_> = (w.tree.pane_ids().iter())
            .map(|id| w.panes[id].label().to_string())
            .collect();
        assert_eq!(kinds, ["shell", "lib", "git"]);
        assert!(Path::new(&w.panes[&w.tree.pane_ids()[1]].cwd).ends_with("lib"));
        let commands: Vec<_> = s.starting.iter().map(|(_, c)| c.as_str()).collect();
        assert_eq!(commands, ["npm run dev", "npm test"]);
        s.run_action(Action::NewWorkspace, tx);
        assert_eq!(s.ws().unwrap().preset, None);
        assert_eq!(s.ws().unwrap().panes.len(), 1);

        // It is known after a restart which workspace came from it.
        let saved = session::Session::from_text(&s.to_session().unwrap().to_text()).unwrap();
        assert_eq!(saved.workspaces[count].preset.as_deref(), Some("My Web"));

        // Asked for by name, it opens again.
        s.use_preset("my web", tx);
        assert_eq!(s.ws().unwrap().name, "My Web");
        let count = s.workspaces.len();
        s.use_preset("other", tx);
        assert_eq!(s.workspaces.len(), count);
        assert!(
            s.toast
                .as_ref()
                .unwrap()
                .text
                .contains("no preset called other")
        );
    }

    #[test]
    fn another_preset_is_only_replaced_when_told_twice() {
        let p = Sample::new("preset-twice");
        let mut s = state(&p);
        let tx = &mut Tx::default();
        s.save_preset_as("web", None, false, false).unwrap();
        let again = s.save_preset_as("WEB", None, false, false).unwrap_err();
        assert!(again.contains("--force"), "{again}");
        s.save_preset_as("api", None, false, false).unwrap();

        s.open_save_preset(tx);
        s.preset_form.as_mut().unwrap().name = TextEdit::new("web");
        s.save_preset_form(tx);
        assert!(s.preset_form.as_ref().unwrap().trouble.contains("already"));
        // Another name in between has to be told about too.
        s.preset_form.as_mut().unwrap().name = TextEdit::new("api");
        s.save_preset_form(tx);
        assert!(s.preset_form.as_ref().unwrap().trouble.contains("api"));
        s.save_preset_form(tx);
        assert!(s.preset_form.is_none());
        assert_eq!(s.presets.len(), 2);

        // Without a folder it can't open by itself, and without a name not at all.
        s.change_preset("api", tx);
        let form = s.preset_form.as_mut().unwrap();
        form.folder = TextEdit::new("");
        s.save_preset_form(tx);
        assert!(s.preset_form.as_ref().unwrap().trouble.contains("folder"));
        let form = s.preset_form.as_mut().unwrap();
        form.preset.auto = false;
        form.name = TextEdit::new("  ");
        s.save_preset_form(tx);
        assert!(s.preset_form.as_ref().unwrap().trouble.contains("name"));
        press(&mut s, Key::Escape, Mods::NONE);
        assert!(s.preset_form.is_none());
    }

    #[test]
    fn the_list_opens_changes_and_deletes() {
        let p = Sample::new("preset-list");
        let mut s = state(&p);
        let tx = &mut Tx::default();
        s.save_preset_as("web", None, true, false).unwrap();
        let folder = s.presets_folder().unwrap();
        std::fs::write(folder.join("odd.toml"), "layout = 3").unwrap();
        s.run_action(Action::Presets, tx);
        let items = &s.picker.as_ref().unwrap().items;
        assert_eq!(items.len(), 2);
        assert_eq!(
            (items[0].label.as_str(), items[0].tag.as_str()),
            ("odd", "can't be read")
        );
        assert_eq!(items[1].tag, "by itself");

        // Ctrl+Enter changes it: the same file gets the new name.
        s.picker.as_mut().unwrap().selected = 1;
        let ctrl = Mods {
            ctrl: true,
            ..Mods::NONE
        };
        press(&mut s, Key::Enter, ctrl);
        assert!(s.picker.is_none());
        s.preset_form.as_mut().unwrap().name = TextEdit::new("site");
        s.save_preset_form(tx);
        assert_eq!(s.preset_lines().lines().count(), 2);
        assert!(s.preset_called("web").is_none() && s.preset_called("site").is_some());

        // The palette has them too.
        s.open_palette(tx);
        s.palette_query = TextEdit::new("preset site");
        s.recompute_palette();
        assert_eq!(s.palette_matches.first(), Some(&Action::UsePreset("site")));
        s.palette = false;

        s.run_action(Action::Presets, tx);
        s.picker.as_mut().unwrap().selected = 1;
        press(&mut s, Key::Delete, Mods::NONE);
        assert_eq!(s.presets.len(), 2, "asked first");
        press(&mut s, Key::Enter, Mods::NONE);
        assert_eq!(s.presets.len(), 1);
        assert_eq!(s.picker.as_ref().unwrap().items.len(), 1);
    }

    #[test]
    fn a_key_can_open_a_preset() {
        let action = Action::from_name("Preset My Web").unwrap();
        assert_eq!(action, Action::UsePreset("my web"));
        assert!(action.same(Action::UsePreset("My Web")));
        assert!(!action.same(Action::Presets));
        let mut config = crate::config::Config::default();
        config.keys.insert("alt+w".into(), "preset my web".into());
        let map = crate::keymap::Keymap::new(&config);
        assert_eq!(map.hint(Action::UsePreset("My Web")), "Alt+W");
    }
}
