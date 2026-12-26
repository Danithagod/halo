//! The card with a text field over a list, for the pickers.

use rune::{El, Tx, row, text};
use rune_kit::{PopupItem, PopupList, TextInput};

use crate::app::{PICKER_INPUT_KEY, PickerKind, State};
use crate::hints::key;
use crate::theme::{self, space};
use crate::ui::keys::hint;
use crate::ui::palette::search_card;

const LIST: &str = "picker-list";

pub fn overlay(s: &State, win_w: f32, win_h: f32) -> Option<El> {
    let picker = s.picker.as_ref()?;
    let k = theme::kit();
    let (total, selected) = (picker.items.len(), picker.selected);
    let title = picker.kind.title();
    let input = TextInput::new(&picker.query)
        .plain()
        .label(title)
        .placeholder(title)
        .leading_icon(k.glyph.search)
        .active_descendant((total > 0).then(|| format!("{LIST}-option-{selected}")))
        .on_edit_opt(|s: &mut State| s.picker.as_mut().map(|p| &mut p.query))
        .on_change(|s: &mut State, tx: &mut Tx| {
            s.picker_changed();
            tx.instant();
        })
        .build(k);
    let list = PopupList::new(LIST, PICKER_INPUT_KEY)
        .label(title)
        .max_height(320.0)
        .row_radius(0.0)
        .empty_message(if picker.kind == PickerKind::Files && s.listing_files() {
            "Listing the files…"
        } else {
            picker.kind.empty()
        })
        .items(picker.items.iter().enumerate().map(|(i, item)| {
            PopupItem::new(i.to_string(), item.label.clone())
                .description(item.detail.clone())
                .trailing(
                    text(item.tag.clone())
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                )
        }))
        .active((total > 0).then_some(selected))
        .on_active(|s: &mut State, i| {
            if let Some(p) = &mut s.picker {
                p.selected = i;
            }
        })
        .on_choose(|s: &mut State, id, tx| {
            if let (Ok(i), Some(p)) = (id.parse(), &mut s.picker) {
                p.selected = i;
                s.picker_run(tx);
            }
        })
        .build_list(k);
    let (enter, delete) = picker.kind.verbs();
    let mut hints = row()
        .gap(space::XL)
        .child(hint(&key("↑↓", "select")))
        .child(hint(&key("Enter", enter)));
    if let Some(delete) = delete {
        hints = hints.child(hint(&key("Del", delete)));
    }
    if let Some(other) = picker.kind.other() {
        hints = hints.child(hint(&key("Ctrl+Enter", other)));
    }
    let count = format!("{}/{total}", if total == 0 { 0 } else { selected + 1 });
    Some(search_card(
        "picker",
        title,
        [win_w, win_h],
        input.key(PICKER_INPUT_KEY).grow(1.0),
        count,
        list,
        hints.child(hint(&key("Esc", "close"))),
        |s, tx| s.close_picker(tx),
    ))
}
