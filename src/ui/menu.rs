//! The menu a pane opens on right click.

use rune::{El, Tx, el};
use rune_kit::{Menu, MenuItem, context_menu};

use crate::app::State;
use crate::palette::Action;
use crate::theme;

pub fn overlay(s: &State, layer: &mut Vec<El>) {
    let Some(open) = &s.menu else {
        return;
    };
    let item = |label: &str, action: Action| {
        MenuItem::new(label)
            .key(action.name())
            .shortcut(s.keymap.hint(action))
            .on_select_tx(move |s: &mut State, tx: &mut Tx| s.menu_run(action, tx))
    };
    let mut menu: Menu = context_menu("pane-menu", el(), Some(open.at)).label("Pane");
    if open.selection {
        menu = menu.item(
            MenuItem::new("Copy")
                .shortcut(s.keymap.hint(Action::Copy))
                .on_select_tx(|s: &mut State, tx: &mut Tx| {
                    s.menu = None;
                    s.copy_selection(tx);
                }),
        );
        menu = menu.item(item("Send to an agent", Action::SendToAgent));
    }
    menu = menu.item(
        MenuItem::new("Paste")
            .shortcut(s.keymap.hint(Action::Paste))
            .on_select_tx(|s: &mut State, tx: &mut Tx| {
                s.menu = None;
                s.paste_clipboard(tx);
            }),
    );
    if open.command.is_some() {
        menu = menu
            .separator()
            .item(item("Copy output", Action::CopyOutput))
            .item(item("Output as a table", Action::OutputTable))
            .item(item("Copy command", Action::CopyCommand))
            .item(item("Run again", Action::RunAgain))
            .item(item("Select output", Action::SelectOutput))
            .item(item(
                if open.folded {
                    "Show all output"
                } else {
                    "Fold output"
                },
                Action::FoldOutput,
            ));
    }
    menu.separator()
        .item(item("Find", Action::Find))
        .item(item("Split right", Action::SplitRight))
        .item(item("Split down", Action::SplitDown))
        .separator()
        .item(item("Close pane", Action::ClosePane))
        .min_width(248.0)
        .on_close_tx(|s: &mut State, tx: &mut Tx| {
            s.menu = None;
            s.commit_layout(tx);
        })
        .build_overlay(theme::kit(), layer);
}
