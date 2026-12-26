//! Diagrams: on a page, while they are written, and with a pane of their own.

use rune::{Drag, El, Phase, ScrollSpec, Tx, col, el, row, text};
use rune_kit::mermaid::{self, MermaidError};

use super::page;
use crate::app::{State, page_key};
use crate::block::doc::Doc;
use crate::theme::{self, space};
use crate::tiling::PaneId;

/// Space around a diagram.
const PAD: f32 = 12.0;
/// How high the line is that says why there is none.
const TROUBLE: f32 = 28.0;

/// Why there is nothing to see, in a few words.
fn why(e: &MermaidError) -> String {
    match e {
        MermaidError::Empty => "This diagram is empty.".into(),
        MermaidError::UnsupportedDiagram { header } => {
            format!("Halo can't draw a diagram that starts with “{header}”.")
        }
        MermaidError::NoItems {
            line: Some(line),
            statement: Some(what),
            ..
        } => format!("Line {line} of the diagram isn't understood: {what}"),
        MermaidError::NoItems { diagram, .. } => format!("There is nothing in this {diagram}."),
        MermaidError::ItemLimitExceeded { limit, kind, .. } => {
            format!("This diagram has more than {limit} {kind}: too many to draw.")
        }
        MermaidError::DepthLimitExceeded { .. } | MermaidError::LayoutLimitExceeded { .. } => {
            "This diagram is too large to draw.".into()
        }
        _ => "This diagram can't be drawn.".into(),
    }
}

/// What is said in place of a diagram.
fn trouble(e: &MermaidError) -> El {
    let k = theme::kit();
    row().w_full().px(PAD).py(space::M).child(
        text(why(e))
            .font(k.ty.small)
            .color(k.c.warning.fg)
            .single_line()
            .grow(1.0)
            .min_w(0.0),
    )
}

/// A diagram, or why there is none.
pub struct Card {
    pub el: El,
    pub high: f32,
    pub drawn: bool,
}

/// A diagram in a card, no wider than `width`.
pub fn card(source: &str, width: f32) -> Card {
    let k = theme::kit();
    match mermaid::try_drawing(source, page::style(), (width - 2.0 * PAD).max(80.0)) {
        Ok(d) => {
            let high = d.size[1] + 2.0 * PAD;
            let el = row()
                .w_full()
                .h(high)
                .px(PAD)
                .py(PAD)
                .justify_center()
                .clip_rounded(0.0)
                .fill(k.c.bg_deep)
                .border(1.0, k.c.border_muted)
                .child(d.el);
            Card {
                el,
                high,
                drawn: true,
            }
        }
        Err(e) => Card {
            el: trouble(&e).h(TROUBLE),
            high: TROUBLE,
            drawn: false,
        },
    }
}

/// A diagram of a page. Pressed, it gets the whole pane.
pub fn on_page(id: PaneId, source: &str, width: f32) -> El {
    let k = theme::kit();
    let card = card(source, width);
    if card.drawn {
        let source: std::rc::Rc<str> = source.into();
        card.el
            .hit()
            .role("button")
            .label("Show this diagram in the whole pane")
            .hover_border(k.c.border_strong)
            .on_press(move |s: &mut State, tx: &mut Tx| s.show_diagram(id, &source, tx))
    } else {
        // Its text, and what is wrong with it.
        col()
            .w_full()
            .fill(k.c.bg_deep)
            .border(1.0, k.c.border_muted)
            .child(
                text(source.trim_end().to_string())
                    .font(k.ty.body)
                    .color(k.c.text_muted)
                    .wrap()
                    .w_full()
                    .px(PAD)
                    .py(PAD),
            )
            .child(
                card.el
                    .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted)
                    .key("trouble"),
            )
    }
}

/// One diagram with the pane to itself: made to fit, or at a size somebody chose, to be moved
/// around.
pub fn whole(id: PaneId, rect: [f32; 4], doc: &Doc) -> Option<El> {
    let k = theme::kit();
    let (source, zoom) = doc.whole()?;
    let room = [
        (rect[2] - 2.0 * PAD).max(80.0),
        (rect[3] - 2.0 * PAD).max(80.0),
    ];
    // Laid out as it reads best, not turned to fit.
    let body = match mermaid::try_drawing(source, page::style(), room[0].max(1_600.0)) {
        Ok(d) => {
            let [w, h] = d.size;
            let fits = (room[0] / w.max(1.0)).min(room[1] / h.max(1.0));
            // A small one isn't blown up all the way.
            let fits = fits.min(1.6);
            let scale = zoom.map_or(fits, |z| z * fits);
            let (w, h) = (w * scale, h * scale);
            el().w((w + 2.0 * PAD).max(rect[2]))
                .h((h + 2.0 * PAD).max(rect[3]))
                .center()
                .child(
                    el().w(w).h(h).child(
                        el().w(d.size[0])
                            .h(d.size[1])
                            .origin(0.0, 0.0)
                            .scale(scale)
                            .child(d.el),
                    ),
                )
        }
        Err(e) => trouble(&e).py(PAD),
    };
    Some(
        col()
            .key(page_key(id))
            .w_full()
            .grow(1.0)
            .flex_basis(0.0)
            .min_h(0.0)
            .fill(k.c.bg_deep)
            .scroll(ScrollSpec::default())
            .scroll_xy()
            .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
                if d.phase == Phase::Down {
                    s.focus_pane(id);
                    s.commit_layout(tx);
                } else {
                    // The diagram goes where the pointer goes.
                    tx.scroll_by_f64(page_key(id), Some(f64::from(-d.dx)), Some(f64::from(-d.dy)));
                }
            })
            .child(body),
    )
}
