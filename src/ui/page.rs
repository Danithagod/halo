//! What a pane shows that is more than cells of text: Markdown to read.

use std::cell::RefCell;
use std::ops::Range;
use std::sync::OnceLock;

use rune::{Color, El, ScrollSpec, TextStyle, Tx, col, el, row, text};
use rune_kit::Markdown;
use rune_kit::markdown::{Highlight, MarkdownRenderers, MarkdownStyle};
use rune_kit::mermaid::FlowchartGeometry;

use crate::app::{State, page_key};
use crate::block::Page;
use crate::block::doc::{Doc, TASK_KEY, kit_words};
use crate::hints::sentence;
use crate::terminal::Pane;
use crate::theme::{self, LOOKS, space};
use crate::tiling::PaneId;

/// The widest a line of text gets.
const TEXT_W: f32 = 760.0;
/// The space left and right of the text.
pub const SIDE: f32 = 18.0;
/// The space above and below it.
pub const TOP: f32 = 14.0;

/// The font and the color of a heading, to read and to write.
pub fn heading(level: u8) -> (TextStyle, Color) {
    let k = theme::kit();
    let strong = theme::term().indexed[15];
    let (size, color) = match level {
        1 => (24.0, strong),
        2 => (19.0, strong),
        3 => (16.0, strong),
        4 => (14.5, k.c.text_base),
        5 => (13.5, k.c.text_base),
        _ => (13.0, k.c.text_muted),
    };
    let style = TextStyle::new(size, 700.0).lh((size * 1.4_f32).round());
    (style, color)
}

/// The color of code within a line.
pub fn code_color() -> Color {
    theme::term().indexed[2]
}

/// The kit's Markdown, with square corners.
pub fn style() -> &'static MarkdownStyle {
    static STYLES: [OnceLock<MarkdownStyle>; LOOKS.len()] =
        [const { OnceLock::new() }; LOOKS.len()];
    STYLES[theme::now()].get_or_init(|| {
        let c = &theme::kit().c;
        let none = Color::TRANSPARENT;
        // The kit's chips behind code are round: a color does instead.
        let mut style = MarkdownStyle::from_kit(theme::kit());
        for level in 1..=6 {
            let (font, color) = heading(level);
            let top = if level < 3 { 26.0 } else { 18.0 };
            style = style
                .heading_font(level, font)
                .heading_level_color(level, color)
                .heading_margin(level, top, 8.0);
        }
        style
            .code_block_radius(0.0)
            .table_radius(0.0)
            .inline_code_bg(none)
            .inline_code_pad(0.0)
            .inline_code_text(code_color())
            .shortcut_keycaps(false)
            .task_checkbox(
                16.0,
                0.0,
                8.0,
                None,
                c.border_focus,
                c.bg_base,
                none,
                c.border_strong,
            )
            // Always whole: the kit would cut off the ends of a wide one.
            .diagram_min_scale(0.0)
            .diagram_flowchart_geometry(FlowchartGeometry::default().rect_radius(0.0))
    })
}

/// How the pane shows its text, to choose from in its header.
pub fn modes(s: &State, pane: &Pane) -> Option<El> {
    let k = theme::kit();
    let id = pane.id;
    let (names, second) = pane.block.as_ref()?.block.modes()?;
    Some(row().key(format!("modes-{id}")).h_full().children(
        names.into_iter().zip([false, true]).map(|(name, of)| {
            let on = second == of;
            row()
                .key(name)
                .role("button")
                .label(name)
                .h(s.chrome.header_h - 1.0)
                .px(space::M)
                .items_center()
                .hit()
                .fill(k.c.surface_hover.alpha(0.0))
                .hover_fill(k.c.surface_hover)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    s.focus_pane(id);
                    s.set_block_mode(id, of, tx);
                })
                .child(text(name).font(k.ty.small).color(if on {
                    k.c.text_accent
                } else {
                    k.c.text_faint
                }))
        }),
    ))
}

/// The page of a pane, if its block has one.
pub fn build(s: &State, pane: &Pane) -> Option<El> {
    let id = pane.id;
    let page = pane.block.as_ref()?.block.page()?;
    let body = match page {
        Page::Text { doc, message } => super::diagram::whole(id, pane.rect, doc)
            .unwrap_or_else(|| markdown(id, pane.rect[2], doc, message)),
        Page::Write(w) => super::write::build(id, pane.rect, &w, s.writes_in(id)),
        Page::Folder(b) => super::browse::build(s, pane, b),
        Page::Tree(f) => super::files::build(s, pane, f),
    };
    // The pane's cells keep their size, for when they are shown again.
    Some(
        col()
            .key(format!("page-frame-{id}"))
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .on_layout_tx(move |s: &mut State, rect: [f32; 4], tx: &mut Tx| {
                s.note_pane_rect(id, rect, tx);
            })
            .child(body),
    )
}

/// How wide the text of a page in a pane of `width` gets.
pub fn text_width(width: f32) -> f32 {
    if width <= 0.0 {
        return TEXT_W;
    }
    (width - 2.0 * SIDE).clamp(120.0, TEXT_W)
}

/// How wide its diagrams get. In steps, so that not every width on the way to another size draws
/// them again.
pub fn diagram_width(width: f32) -> f32 {
    (text_width(width) / 20.0).floor() * 20.0
}

/// What draws the diagrams of a page. It stays the same one, as the kit draws everything again
/// for another, which a new theme needs.
fn renderers(id: PaneId, width: f32) -> MarkdownRenderers {
    type Known = Vec<((PaneId, u32, usize), MarkdownRenderers)>;
    thread_local! {
        static KNOWN: RefCell<Known> = const { RefCell::new(Vec::new()) };
    }
    let key = (id, width as u32, theme::now());
    KNOWN.with_borrow_mut(|known| {
        if let Some((_, r)) = known.iter().find(|(k, _)| *k == key) {
            return r.clone();
        }
        // One size for each pane, and only so many panes.
        known.retain(|((pane, ..), _)| *pane != id);
        if known.len() >= 16 {
            known.remove(0);
        }
        let new = MarkdownRenderers::new()
            .with_diagram(move |source, _| Some(super::diagram::on_page(id, source, width)));
        known.push((key, new.clone()));
        new
    })
}

/// The column of a page, in the middle of its pane.
pub fn column(child: impl Into<El>) -> El {
    row()
        .w_full()
        .px(SIDE)
        .py(TOP)
        .justify_center()
        .child(col().w_full().max_w(TEXT_W).min_w(0.0).child(child.into()))
}

/// What a page has to say about its file.
pub fn message(message: &str) -> Option<El> {
    let k = theme::kit();
    (!message.is_empty()).then(|| {
        el().w_full()
            .px(SIDE)
            .py(space::S)
            .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted)
            .child(
                text(sentence(message))
                    .font(k.ty.small)
                    .color(k.c.warning.fg),
            )
    })
}

fn markdown(id: PaneId, width: f32, doc: &Doc, note: &str) -> El {
    let k = theme::kit();
    let diagram_w = diagram_width(width);
    let mut marks: Vec<(Range<usize>, Highlight)> = Vec::new();
    if let Some(task) = doc.task() {
        let at = Highlight::new()
            .bg(k.c.border_focus.alpha(0.22))
            .radius(0.0)
            .key(TASK_KEY);
        marks.push((task.text.clone(), at));
    }
    let (found, active) = doc.matches();
    for (i, pieces) in found.iter().enumerate() {
        for (n, piece) in pieces.iter().enumerate() {
            let mark = Highlight::new()
                .current_match(active == Some(i))
                .radius(0.0);
            let mark = if n == 0 {
                mark.key(Doc::match_key(i))
            } else {
                mark
            };
            marks.push((piece.clone(), mark));
        }
    }
    let text_el = Markdown::from_source(doc.text().clone())
        .key(format!("markdown-{id}"))
        .style(style().clone())
        .input_transform(kit_words())
        .renderers(renderers(id, diagram_w))
        .selectable(true)
        .windowed(true)
        .scroll_wide(true)
        .wrap_anywhere(true)
        .highlights(marks)
        .on_link_tx(move |s: &mut State, url, tx| s.follow_page_link(id, url, tx))
        .on_link_key(id)
        .on_task_tx(move |s: &mut State, _: &str, mark, _, tx| s.tick(id, mark, tx))
        .build(k);
    let empty = doc.text().trim().is_empty().then(|| {
        text("Nothing here yet. Press e to write.")
            .font(k.ty.ui)
            .color(k.c.text_muted)
    });
    col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(
            col()
                .key(page_key(id))
                .w_full()
                .grow(1.0)
                .flex_basis(0.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(column(col().w_full().children(empty).child(text_el))),
        )
        .children(message(note))
}
