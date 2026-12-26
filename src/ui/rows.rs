//! The rows of a list of files, the same in the Explorer and in the Files pane.

use rune::{El, Icon, Span, icon, row, text};

use crate::block::browse::disk;
use crate::theme::{self, space};
use crate::ui::icons;

pub const ROW_H: f32 = 24.0;
/// A folder in a tree starts this much to the right of the one it is in.
const INDENT: f32 = 16.0;

/// A line of a list, across all of its width.
pub fn line(picked: bool, pad: f32) -> El {
    row()
        .w_full()
        .h(ROW_H)
        .px(pad)
        .gap(space::L)
        .items_center()
        .hit()
        .fill(if picked {
            theme::picked()
        } else {
            theme::pointed().alpha(0.0)
        })
        .hover_fill(if picked {
            theme::picked()
        } else {
            theme::pointed()
        })
}

pub fn mark(which: &'static Icon, color: rune::Color) -> El {
    icon(which, 16.0).color(color).a11y_hidden()
}

/// What stands before a name.
pub fn icon_of(name: &str, folder: bool, open: bool, quiet: bool) -> El {
    let c = &theme::kit().c;
    let (which, color) = match (folder, open) {
        (true, true) => (&icons::FOLDER_OPEN, c.text_accent),
        (true, false) => (&icons::FOLDER, c.text_accent),
        _ if disk::is_picture(name) => (&icons::PICTURE, c.text_muted),
        _ => (&icons::FILE, c.text_faint),
    };
    mark(which, if quiet { c.text_faint } else { color })
}

/// A name. `quiet` is for what is hidden, ignored or cut.
pub fn name(name: String, quiet: bool, marks: Vec<Span>) -> El {
    let k = theme::kit();
    text(name)
        .font(k.ty.ui)
        .color(if quiet { k.c.text_faint } else { k.c.text_base })
        .spans(marks)
        .shrink()
        .truncate()
}

pub fn small(words: String) -> El {
    let k = theme::kit();
    text(words).font(k.ty.small).color(k.c.text_faint)
}

/// The room before a row in a tree, with a line down from each folder it is in.
pub fn indent(depth: usize) -> Option<El> {
    let line = |i: usize| {
        rune::el()
            .absolute(i as f32 * INDENT + 7.0, 0.0)
            .size(1.0, ROW_H)
            .fill(theme::kit().c.border_base)
    };
    (depth > 0).then(|| {
        rune::el()
            .size(depth as f32 * INDENT, ROW_H)
            .a11y_hidden()
            .children((0..depth).map(line))
    })
}

/// Why a list has nothing in it.
pub fn nothing(why: impl Into<String>, pad: f32) -> El {
    let k = theme::kit();
    text(why.into())
        .font(k.ty.ui)
        .color(k.c.text_muted)
        .wrap()
        .px(pad)
        .py(space::M)
}
