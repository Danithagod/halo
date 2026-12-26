//! The command palette, and the dialog that renames a workspace or a pane.

use std::rc::Rc;

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Dialog, PopupItem, PopupList, TextInput};

use crate::app::{PALETTE_INPUT_KEY, RENAME_INPUT_KEY, Renaming, State};
use crate::block::browse::Naming;
use crate::hints::key;
use crate::theme::{self, space};
use crate::ui::keys::{boxes, foot, hint};

const LIST: &str = "palette-list";

/// The command palette, or `None` when it is closed.
pub fn overlay(s: &State, win_w: f32, win_h: f32) -> Option<El> {
    if !s.palette {
        return None;
    }
    let k = theme::kit();
    let total = s.palette_matches.len();
    let selected = s.palette_selected.min(total.saturating_sub(1));
    let (actions, keymap) = (s.palette_matches.clone(), Rc::clone(&s.keymap));
    let input = TextInput::new(&s.palette_query)
        .plain()
        .label("Command palette")
        .placeholder("Type a command")
        .leading_icon(k.glyph.search)
        .active_descendant((total > 0).then(|| format!("{LIST}-option-{selected}")))
        .on_edit(|s: &mut State| &mut s.palette_query)
        .on_change(|s: &mut State, tx: &mut Tx| {
            s.recompute_palette();
            tx.instant();
        })
        .build(k)
        .key(PALETTE_INPUT_KEY)
        .grow(1.0);
    let list = PopupList::new(LIST, PALETTE_INPUT_KEY)
        .label("Commands")
        .max_height(320.0)
        .row_radius(0.0)
        .empty_message("No matching command")
        // Only the rows on screen are made.
        .from_count_keyed(
            total,
            |i| i.to_string(),
            move |i| {
                let item = PopupItem::new(i.to_string(), actions[i].label());
                match keymap.hint(actions[i]) {
                    keys if keys.is_empty() => item,
                    keys => item.trailing(boxes(&keys)),
                }
            },
        )
        .active((total > 0).then_some(selected))
        .on_active(|s: &mut State, i| s.palette_selected = i)
        .on_choose(|s: &mut State, id, tx| {
            if let Ok(i) = id.parse() {
                s.palette_selected = i;
                s.palette_run(tx);
            }
        })
        .build_list(k);

    Some(search_card(
        "palette",
        "Command palette",
        [win_w, win_h],
        input,
        format!("{}/{total}", if total == 0 { 0 } else { selected + 1 }),
        list,
        foot([
            key("↑↓", "select"),
            key("Enter", "run"),
            key("Esc", "close"),
        ]),
        |s, tx| {
            s.palette = false;
            s.commit_layout(tx);
        },
    ))
}

/// A card with a text field over a list, near the top of the window. Pressing outside closes it.
#[allow(clippy::too_many_arguments)]
pub fn search_card(
    key: &str,
    label: &str,
    [win_w, win_h]: [f32; 2],
    input: El,
    count: String,
    list: El,
    hints: El,
    close: fn(&mut State, &mut Tx),
) -> El {
    let k = theme::kit();
    let w = 560.0f32.min((win_w - 32.0).max(200.0));
    let card = col()
        .key(format!("{key}-card"))
        .role("dialog")
        .label(label.to_string())
        .absolute(((win_w - w) / 2.0).max(12.0), (win_h * 0.14).max(56.0))
        .w(w)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_strong)
        .on_press(|_: &mut State| {})
        .child(
            row()
                .w_full()
                .h(44.0)
                .pr(space::M)
                .gap(space::M)
                .items_center()
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_base)
                .child(input)
                .child(text(count).font(k.ty.small).color(k.c.text_faint)),
        )
        .child(list)
        .child(
            hints
                .w_full()
                .px(space::M)
                .py(space::M)
                .items_center()
                .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_base),
        );
    el().key(format!("{key}-overlay"))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .hit()
        .on_press(move |s: &mut State, tx: &mut Tx| close(s, tx))
        .child(card)
}

/// The dialog that renames the current workspace or a pane.
pub fn rename_dialog(s: &State, layer: &mut Vec<El>) {
    let (title, label) = match s.renaming {
        Some(Renaming::Workspace(_)) => ("Rename workspace", "Workspace name"),
        Some(Renaming::Pane(_)) => ("Rename pane", "Pane name"),
        Some(Renaming::Entry(_, naming)) => match naming {
            Naming::Folder => ("New folder", "Folder name"),
            Naming::File => ("New file", "File name"),
            Naming::Rename => ("Rename", "New name"),
            Naming::GoTo => ("Go to a folder", "Folder"),
        },
        None => return,
    };
    let k = theme::kit();
    let input = TextInput::new(&s.rename_query)
        .label(label)
        .placeholder(label)
        .on_edit(|s: &mut State| &mut s.rename_query)
        .build(k)
        .key(RENAME_INPUT_KEY)
        .w_full();
    Dialog::new("rename-card", title)
        .open(true)
        .width(380.0)
        .fit()
        .body_padded(true)
        .child(input)
        .child(
            row()
                .pt(space::L)
                .gap(space::XL)
                .child(hint(&key("Enter", "save")))
                .child(hint(&key("Esc", "cancel"))),
        )
        .on_close_tx(|s: &mut State, tx: &mut Tx| {
            s.renaming = None;
            s.commit_layout(tx);
        })
        .build(k, layer);
}
