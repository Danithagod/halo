//! Lists to pick from by typing.

use rune::{TextEdit, Tx};

use super::{Closing, State};
use crate::palette::fuzzy_score;
use crate::terminal::{Pane, osc};
use crate::tiling::PaneId;

/// Element key of the picker's text field.
pub const PICKER_INPUT_KEY: &str = "picker-input";

/// What a list is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerKind {
    Panes,
    /// Panes in which something happened.
    Needs,
    /// Files of the project the terminal is in.
    Files,
    /// Agents that can be started.
    Agents,
    /// Agents to send the selected text to.
    SendTo,
    /// Saved workspaces.
    Presets,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PickItem {
    pub id: String,
    pub label: String,
    /// Shown faintly after the label, and searched too.
    pub detail: String,
    /// Shown at the end of the row.
    pub tag: String,
}

pub struct Picker {
    pub kind: PickerKind,
    pub query: TextEdit,
    pub selected: usize,
    pub items: Vec<PickItem>,
}

impl PickerKind {
    pub fn title(self) -> &'static str {
        match self {
            PickerKind::Panes => "Find a pane",
            PickerKind::Needs => "Needs you",
            PickerKind::Files => "Open a file",
            PickerKind::Agents => "Start an agent",
            PickerKind::SendTo => "Send the selection to",
            PickerKind::Presets => "Open a preset",
        }
    }

    pub fn empty(self) -> &'static str {
        match self {
            PickerKind::Panes => "No matching pane",
            PickerKind::Needs => "Nothing needs you",
            PickerKind::Files => "No matching file",
            PickerKind::Agents => "No agent in the `agents` setting matches",
            PickerKind::SendTo => "No matching agent",
            PickerKind::Presets => "No preset here. Save a workspace as one first",
        }
    }

    /// What Enter and Delete do.
    pub fn verbs(self) -> (&'static str, Option<&'static str>) {
        match self {
            PickerKind::Panes => ("go to", Some("close pane")),
            PickerKind::Needs => ("go to", Some("dismiss")),
            PickerKind::Files => ("open", None),
            PickerKind::Agents => ("start", None),
            PickerKind::SendTo => ("send, without pressing Enter", None),
            PickerKind::Presets => ("open", Some("delete")),
        }
    }

    /// What Ctrl+Enter does.
    pub fn other(self) -> Option<&'static str> {
        match self {
            PickerKind::Files => Some("editor"),
            PickerKind::Agents => Some("in a new git worktree"),
            PickerKind::Presets => Some("change"),
            _ => None,
        }
    }
}

/// `items` that match `query`, best first. An empty query keeps them all in order.
fn rank(items: Vec<PickItem>, query: &str) -> Vec<PickItem> {
    let query = query.trim();
    let mut scored: Vec<_> = items
        .into_iter()
        .filter_map(|item| {
            let score = fuzzy_score(query, &item.label).or_else(|| {
                // A match in the details counts for less than one in the label.
                fuzzy_score(
                    query,
                    &format!("{} {} {}", item.label, item.detail, item.tag),
                )
                .map(|s| s + 1000)
            })?;
            Some((score, item))
        })
        .collect();
    if !query.is_empty() {
        scored.sort_by_key(|(score, _)| *score);
    }
    scored.into_iter().map(|(_, item)| item).collect()
}

impl State {
    pub fn open_picker(&mut self, kind: PickerKind, tx: &mut Tx) {
        self.leader = false;
        self.help = None;
        self.palette = false;
        self.ime_preedit.clear();
        let query = TextEdit::new("");
        self.picker = Some(Picker {
            kind,
            query,
            selected: 0,
            items: Vec::new(),
        });
        self.recompute_picker();
        tx.focus(PICKER_INPUT_KEY, false);
        self.commit_layout(tx);
    }

    /// List again after the query or the things listed changed.
    pub fn recompute_picker(&mut self) {
        let Some(picker) = &self.picker else { return };
        let items = match picker.kind {
            PickerKind::Panes => self.pane_items(),
            PickerKind::Needs => self.need_items(),
            // Ranked already: there can be a great many.
            PickerKind::Files => self.file_items(&picker.query.text),
            PickerKind::Agents => self.agent_items(),
            PickerKind::SendTo => self.send_items(),
            PickerKind::Presets => self.preset_items(),
        };
        let ranked = picker.kind == PickerKind::Files;
        if let Some(picker) = &mut self.picker {
            picker.items = if ranked {
                items
            } else {
                rank(items, &picker.query.text)
            };
            picker.selected = picker.selected.min(picker.items.len().saturating_sub(1));
        }
    }

    /// The query was edited: list again from the top.
    pub fn picker_changed(&mut self) {
        if let Some(picker) = &mut self.picker {
            picker.selected = 0;
        }
        self.recompute_picker();
    }

    pub fn picker_move(&mut self, delta: isize) {
        if let Some(p) = self.picker.as_mut().filter(|p| !p.items.is_empty()) {
            let n = p.items.len() as isize;
            p.selected = (p.selected as isize + delta).rem_euclid(n) as usize;
        }
    }

    pub fn close_picker(&mut self, tx: &mut Tx) {
        self.picker = None;
        self.commit_layout(tx);
    }

    /// Take the selected row.
    pub fn picker_run(&mut self, tx: &mut Tx) {
        self.picker_take(false, tx);
    }

    /// Take the selected row, for what [`PickerKind::other`] says if `other`.
    pub fn picker_take(&mut self, other: bool, tx: &mut Tx) {
        let Some(picker) = self.picker.take() else {
            return;
        };
        if let Some(item) = picker.items.get(picker.selected) {
            match picker.kind {
                PickerKind::Panes | PickerKind::Needs => {
                    if let Ok(id) = item.id.parse() {
                        self.go_to_pane(id, tx);
                    }
                }
                PickerKind::Files => self.open_picked(&item.id, &picker.query.text, other, tx),
                PickerKind::Agents => self.start_agent(&item.id, other, tx),
                PickerKind::Presets if other => self.change_preset(&item.id, tx),
                PickerKind::Presets => self.use_preset(&item.id, tx),
                PickerKind::SendTo => {
                    if let Ok(id) = item.id.parse() {
                        self.send_selection(id, tx);
                    }
                }
            }
        }
        self.commit_layout(tx);
    }

    /// Delete the selected row's thing. The list stays open.
    pub fn picker_delete(&mut self, tx: &mut Tx) {
        let Some(picker) = &self.picker else { return };
        let Some(item) = picker.items.get(picker.selected) else {
            return;
        };
        match picker.kind {
            PickerKind::Panes => {
                if let Ok(id) = item.id.parse::<PaneId>() {
                    self.close(Closing::Pane(id), tx);
                }
            }
            PickerKind::Needs => {
                if let Ok(id) = item.id.parse() {
                    self.dismiss_needs(id);
                }
            }
            PickerKind::Presets => {
                let name = item.id.clone();
                return self.ask_delete_preset(&name, tx);
            }
            PickerKind::Files | PickerKind::Agents | PickerKind::SendTo => return,
        }
        self.recompute_picker();
        self.commit_layout(tx);
    }

    /// Every pane: parked ones first, then by workspace.
    fn pane_items(&self) -> Vec<PickItem> {
        let item = |pane: &Pane, place: String| PickItem {
            id: pane.id.to_string(),
            label: pane.label().to_string(),
            detail: match pane.running() {
                Some(cmd) => format!("{} · {}", pane.title(), osc::command_label(&cmd)),
                None => pane.title(),
            },
            tag: place,
        };
        let mut out: Vec<_> = self
            .parked
            .iter()
            .map(|p| item(p, "parked".into()))
            .collect();
        out.extend(self.float.iter().map(|f| item(&f.pane, "floating".into())));
        for w in &self.workspaces {
            let panes = w.tree.pane_ids();
            out.extend(
                panes
                    .iter()
                    .filter_map(|id| w.panes.get(id))
                    .map(|p| item(p, w.name.clone())),
            );
        }
        out.extend(self.quake.iter().map(|p| item(p, "quake".into())));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pane_list_finds_goes_to_and_closes_panes() {
        let mut s = State::demo_showcase();
        let tx = &mut Tx::default();
        s.new_workspace();
        s.open_picker(PickerKind::Panes, tx);
        assert_eq!(s.picker.as_ref().unwrap().items.len(), 4);
        s.picker.as_mut().unwrap().query = TextEdit::new("cargo");
        s.recompute_picker();
        assert_eq!(s.picker.as_ref().unwrap().items[0].label, "cargo");
        s.picker_run(tx);
        assert!(s.picker.is_none());
        assert_eq!(
            (s.active_ws, s.active_pane().unwrap().shell.as_str()),
            (0, "cargo")
        );
        s.open_picker(PickerKind::Panes, tx);
        s.picker_delete(tx);
        assert_eq!(s.picker.as_ref().unwrap().items.len(), 3);
    }
}
