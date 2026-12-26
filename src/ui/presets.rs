//! The card that saves a workspace as a preset, or changes one.

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonSkin, ButtonVariant, Dialog, Kit, SegmentedControl, TextInput};

use crate::app::State;
use crate::app::presets::{PRESET_NAME_KEY, PresetForm, pane_name};
use crate::theme::{self, space};
use crate::tiling::{NodeId, Number, PaneId, TileTree};

/// The picture of the layout.
const MAP: [f32; 2] = [208.0, 130.0];
/// The width of the names before the commands.
const NAME_W: f32 = 150.0;

fn field(k: &Kit, label: &str, input: El) -> El {
    col()
        .w_full()
        .gap(space::S)
        .child(
            text(label.to_string())
                .font(k.ty.small)
                .color(k.c.text_muted),
        )
        .child(input)
}

/// The panes where they will be, by number.
fn map(k: &Kit, form: &PresetForm) -> El {
    let numbers = form.preset.numbers();
    let own = numbers.iter().map(|n| (*n, PaneId(n.0))).collect();
    // Splits need ids that no pane has.
    let splits: Vec<NodeId> = (1000..)
        .take(form.preset.layout.split_count())
        .map(NodeId)
        .collect();
    let mut map = el().size(MAP[0], MAP[1]).a11y_hidden();
    let Some(tree) = TileTree::from_shape(&form.preset.layout, &own, &splits) else {
        return map;
    };
    const GAP: f32 = 4.0;
    let at = |part: f32, size: f32| (part * (size + GAP)).round();
    for (PaneId(n), [x, y, w, h]) in tree.tiles().panes {
        let n = Number(n);
        let (left, top) = (at(x, MAP[0]), at(y, MAP[1]));
        let size = [
            (at(x + w, MAP[0]) - left - GAP).max(1.0),
            (at(y + h, MAP[1]) - top - GAP).max(1.0),
        ];
        let runs = form.runs.get(&n).is_some_and(|r| !r.text.trim().is_empty());
        map = map.child(
            col()
                .absolute(left, top)
                .size(size[0], size[1])
                .clip_rounded(0.0)
                .fill(k.c.bg_deep)
                .border(1.0, k.c.border_base)
                .px(space::M)
                .py(space::S)
                .child(text(n.to_string()).font(k.ty.small).color(if runs {
                    k.c.text_accent
                } else {
                    k.c.text_muted
                })),
        );
    }
    map
}

fn panes(k: &Kit, form: &PresetForm) -> El {
    let rows = form.preset.numbers().into_iter().map(|n| {
        let plan = form.preset.pane(n);
        let place = if plan.show.is_empty() {
            &plan.folder
        } else {
            &plan.path
        };
        let what = match form.runs.get(&n) {
            Some(run) => TextInput::new(run)
                .label(format!("Command of pane {n}"))
                .placeholder("Only a shell")
                .on_edit_opt(move |s: &mut State| s.preset_form.as_mut()?.runs.get_mut(&n))
                .build(k)
                .key(format!("preset-run-{n}"))
                .grow(1.0),
            None => text("Opens as it is")
                .font(k.ty.ui)
                .color(k.c.text_faint)
                .grow(1.0),
        };
        row()
            .key(format!("preset-pane-{n}"))
            .w_full()
            .min_h(32.0)
            .gap(space::L)
            .items_center()
            .child(
                text(n.to_string())
                    .font(k.ty.small)
                    .color(k.c.text_accent)
                    .w(16.0),
            )
            .child(
                row()
                    .w(NAME_W)
                    .gap(space::M)
                    .items_center()
                    .child(text(pane_name(&plan)).font(k.ty.ui).color(k.c.text_base))
                    .child(
                        text(place.clone())
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .shrink()
                            .truncate(),
                    ),
            )
            .child(what)
    });
    col().w_full().gap(space::M).children(rows)
}

pub fn dialog(s: &State, layer: &mut Vec<El>) {
    let Some(form) = &s.preset_form else {
        return;
    };
    let k = theme::kit();
    let name = TextInput::new(&form.name)
        .label("Name")
        .placeholder("web")
        .on_edit_opt(|s: &mut State| s.preset_form.as_mut().map(|f| &mut f.name))
        .build(k)
        .key(PRESET_NAME_KEY)
        .w_full();
    let folder = TextInput::new(&form.folder)
        .label("Folder")
        .placeholder("the folder you are in")
        .on_edit_opt(|s: &mut State| s.preset_form.as_mut().map(|f| &mut f.folder))
        .build(k)
        .key("preset-folder")
        .w_full();
    let auto = row()
        .w_full()
        .gap(space::L)
        .items_center()
        .child(
            text("New workspaces in this folder open it")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .grow(1.0)
                .shrink()
                .truncate(),
        )
        .child(
            SegmentedControl::new(&["off", "on"], Some(usize::from(form.preset.auto)))
                .key("preset-auto")
                .label("New workspaces in this folder open it")
                .flat()
                .fit()
                .on_pick(|s: &mut State, i, tx| {
                    if let Some(form) = &mut s.preset_form {
                        form.preset.auto = i == 1;
                    }
                    s.commit_layout(tx);
                })
                .build(k),
        );
    let mut buttons = row().w_full().gap(space::M).items_center().child(
        text(form.trouble.clone())
            .font(k.ty.small)
            .color(k.c.danger.fg)
            .role("alert")
            .grow(1.0)
            .shrink()
            .truncate(),
    );
    if form.file.is_some() {
        buttons = buttons.child(
            Button::new("Open the file")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State, tx: &mut Tx| s.edit_preset_file(tx))
                .build(k)
                .key("preset-file"),
        );
    }
    let buttons = buttons
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .shortcut("Esc")
                .on_press(|s: &mut State, tx: &mut Tx| s.close_preset_form(tx))
                .build(k)
                .key("preset-cancel"),
        )
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Contrast)
                .skin_with(|skin| ButtonSkin {
                    sheen: None,
                    shadows: Vec::new(),
                    ..skin
                })
                .shortcut("Enter")
                .on_press(|s: &mut State, tx: &mut Tx| s.save_preset_form(tx))
                .build(k)
                .key("preset-save"),
        );
    let top = row()
        .w_full()
        .gap(space::XXL)
        .items_start()
        .child(
            col()
                .grow(1.0)
                .flex_basis(0.0)
                .min_w(0.0)
                .gap(space::L)
                .child(field(k, "Name", name))
                .child(field(k, "Folder", folder))
                .child(auto),
        )
        .child(map(k, form));
    let title = if form.file.is_some() {
        "Change preset"
    } else {
        "Save workspace as a preset"
    };
    Dialog::new("preset-card", title)
        .open(true)
        .width(660.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .child(
            col()
                .w_full()
                .gap(space::XL)
                .child(top)
                .child(field(k, "Commands to start", panes(k, form)))
                .child(buttons),
        )
        .on_close_tx(|s: &mut State, tx: &mut Tx| s.close_preset_form(tx))
        .build(k, layer);
}
