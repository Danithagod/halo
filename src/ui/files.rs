//! The files pane: a folder as a tree, in the same rows as the Explorer.

use rune::{Drag, El, GrowthSpec, ScrollSpec, Tx, col, el, icon, row, text};

use crate::app::{State, page_key};
use crate::block::files::Files;
use crate::plain::shown;
use crate::terminal::Pane;
use crate::theme::{self, space};
use crate::tiling::PaneId;
use crate::ui::rows::{self, ROW_H};

pub fn files(pane: &Pane) -> Option<&Files> {
    match pane.block.as_ref()?.block.page()? {
        crate::block::Page::Tree(f) => Some(f),
        _ => None,
    }
}

fn entry(s: &State, id: PaneId, i: usize) -> El {
    let found = s.pane(id).and_then(files);
    let Some((f, item)) = found.and_then(|f| Some((f, f.row(i)?))) else {
        return el();
    };
    let picked = i == f.selected();
    let (way, name) = if f.is_searched() {
        item.name.rsplit_once('/').unwrap_or(("", &item.name))
    } else {
        ("", item.name.as_str())
    };
    let path = item.path.clone();
    let line = rows::line(picked, s.chrome.pad_x)
        .role("treeitem")
        .label(name.to_string())
        .a11y_selected(picked)
        .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| s.files_press(id, &path, d, tx));
    line.child(
        row()
            .grow(1.0)
            .flex_basis(0.0)
            .min_w(0.0)
            .items_center()
            .children(rows::indent(item.depth))
            .child(rows::icon_of(name, item.folder, item.open, item.ignored))
            .child(rows::name(shown(name).into_owned(), item.ignored, Vec::new()).ml(space::M))
            .children((!way.is_empty()).then(|| {
                rows::small(shown(way).into_owned())
                    .ml(space::M)
                    .shrink()
                    .min_w(0.0)
                    .truncate()
            })),
    )
}

/// What is searched for. The keys go to the pane, which has no field of its own.
fn search(query: &str, count: Option<usize>) -> El {
    let k = theme::kit();
    let words = if query.is_empty() {
        text("Search files").color(k.c.text_faint)
    } else {
        text(shown(query).into_owned()).color(k.c.text_base)
    };
    row()
        .key("search")
        .role("searchbox")
        .label("Search files")
        .w_full()
        .px(space::M)
        .py(space::S)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .child(
            row()
                .w_full()
                .h(rows::ROW_H)
                .px(space::M)
                .gap(space::S)
                .items_center()
                .fill(k.c.bg_deep)
                .border(1.0, k.c.border_focus)
                .child(icon(k.glyph.search, 14.0).color(k.c.text_faint))
                .children(query.is_empty().then(caret))
                .child(words.font(k.ty.ui).shrink().truncate())
                .children((!query.is_empty()).then(caret))
                .child(el().grow(1.0))
                .children(count.map(|n| rows::small(n.to_string()))),
        )
}

fn caret() -> El {
    el().size(1.0, 14.0).fill(theme::kit().c.text_base)
}

pub fn build(s: &State, pane: &Pane, f: &Files) -> El {
    let id = pane.id;
    let rows = col()
        .key(format!("tree-{id}"))
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            f.len(),
            ROW_H,
            move |s: &State, i| {
                let f = s.pane(id).and_then(files);
                f.map_or_else(String::new, |f| f.row_key(i)).into()
            },
            move |s: &State, i| entry(s, id, i),
        )
        .virtual_rows_version((id, f.version()));
    let list = col()
        .key(page_key(id))
        .role("tree")
        .label("Files")
        .w_full()
        .grow(1.0)
        .flex_basis(0.0)
        .min_h(0.0)
        .py(space::S)
        .hit()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(rows);
    let count = f.is_searched().then(|| f.len());
    col()
        .key(format!("files-{id}"))
        .w_full()
        .h_full()
        .min_h(0.0)
        .children(f.query().map(|q| search(q, count)))
        .children(f.empty().map(|why| rows::nothing(why, s.chrome.pad_x)))
        .child(list)
}
