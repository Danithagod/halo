//! Markdown while it is written: a field with the plain text, which looks like what it says. The
//! signs of Markdown are only shown where the cursor is.

use std::ops::Range;

use rune::{
    Color, El, InputPress, LineFill, ScrollSpec, Span, Tx, col, edit_access_opt, memo, text_input,
};
use rune_markdown::BlockQuoteKind;

use super::{diagram, page};
use crate::app::{State, page_key, write_key};
use crate::block::dress::{Band, Dress, Look, Part};
use crate::block::{Tone, Writing};
use crate::theme::{self, space};
use crate::tiling::PaneId;

/// How far the ground of code goes past its text.
const OUTSET: f32 = 10.0;

fn alert(kind: BlockQuoteKind) -> Color {
    let c = &theme::term().indexed;
    match kind {
        BlockQuoteKind::Note => c[4],
        BlockQuoteKind::Tip => c[2],
        BlockQuoteKind::Important => c[5],
        BlockQuoteKind::Warning => c[3],
        BlockQuoteKind::Caution => c[1],
    }
}

fn tone(tone: Tone) -> Color {
    let (k, c) = (theme::kit(), &theme::term().indexed);
    match tone {
        Tone::Text => k.c.text_base,
        Tone::Strong => c[15],
        Tone::Muted => k.c.text_muted,
        Tone::Faint => k.c.text_faint,
        Tone::Accent => k.c.text_accent,
        Tone::Red => c[1],
        Tone::Green => c[2],
        Tone::Yellow => c[3],
        Tone::Blue => c[4],
        Tone::Magenta => c[5],
        Tone::Cyan => c[6],
    }
}

/// Whether a selection is in a range, or right at its edge.
fn touches(at: Option<(usize, usize)>, of: &Range<usize>) -> bool {
    at.is_some_and(|(from, to)| of.start <= to && from <= of.end)
}

/// How a part of the text looks.
fn span(p: &Part) -> Span {
    let k = theme::kit();
    let span = Span::new(p.range.start, p.range.end);
    match p.look {
        Look::Heading(level) => {
            let (style, color) = page::heading(level);
            span.size(style.size).weight(style.weight).color(color)
        }
        Look::Bold => span.weight(700.0),
        Look::Italic => span.italic(),
        Look::Struck => span,
        Look::Code => span.color(page::code_color()),
        Look::Link => span.color(k.c.text_accent),
        Look::Sign | Look::Done => span.color(k.c.text_faint),
        Look::Alert(kind) => span.color(alert(kind)).weight(700.0),
        Look::Token(t) => span.color(tone(t)),
    }
}

/// The same looks without two at one place. Of two, the later one counts. Rune takes such a list
/// as it is.
fn flat(spans: Vec<Span>) -> Vec<Span> {
    let mut order: Vec<usize> = (0..spans.len())
        .filter(|&n| spans[n].start < spans[n].end)
        .collect();
    order.sort_by_key(|&n| spans[n].start);
    let mut out: Vec<Span> = Vec::with_capacity(spans.len());
    // Those that go on at `at`, in the order they count.
    let mut on: Vec<usize> = Vec::new();
    let mut at = 0;
    let mut next = order.into_iter().peekable();
    loop {
        on.retain(|&n| spans[n].end > at);
        while let Some(n) = next.next_if(|&n| spans[n].start <= at || on.is_empty()) {
            at = at.max(spans[n].start);
            let place = on.partition_point(|&o| o < n);
            on.insert(place, n);
        }
        let Some(&first) = on.first() else {
            break;
        };
        let mut end = on.iter().map(|&n| spans[n].end).min().unwrap_or(at);
        if let Some(&n) = next.peek() {
            end = end.min(spans[n].start);
        }
        let mut both = spans[first].clone();
        for &n in &on[1..] {
            let s = &spans[n];
            both.size = s.size.or(both.size);
            both.weight = s.weight.or(both.weight);
            both.color = s.color.or(both.color);
            both.italic |= s.italic;
        }
        (both.start, both.end) = (at, end);
        out.push(both);
        at = end;
    }
    out
}

/// `field`, looking the way `d` says. `at` is what is selected, if the keys go there.
fn dressed(mut field: El, id: PaneId, d: &Dress, at: Option<(usize, usize)>, width: f32) -> El {
    let k = theme::kit();
    if let Some(typed) = &d.typed {
        let spans = typed.get_or_init(|| flat(d.parts.iter().map(span).collect()).into());
        return field.spans_shared(spans.clone());
    }
    let hidden = |r: &Range<usize>| {
        d.signs
            .binary_search_by_key(&r.start, |s| s.range.start)
            .is_ok_and(|n| d.signs[n].range == *r && !touches(at, &d.signs[n].of))
    };
    // The signs that are shown as something else come below.
    let parts = d
        .parts
        .iter()
        .filter(|p| p.look != Look::Sign || !hidden(&p.range));
    let mut spans: Vec<Span> = parts.map(span).collect();
    let strikes: Vec<_> = d
        .parts
        .iter()
        .filter_map(|p| match p.look {
            Look::Struck => Some((p.range.start, p.range.end, None)),
            Look::Done => Some((p.range.start, p.range.end, Some(k.c.text_faint))),
            _ => None,
        })
        .collect();

    // What is shown instead of a part of the text. Nothing hides it.
    let mut shown: Vec<(Range<usize>, String)> = Vec::with_capacity(d.signs.len());
    let mut gone: Vec<Range<usize>> = Vec::with_capacity(d.signs.len());
    let mut fills = Vec::with_capacity(d.bands.len());
    // What a diagram covers isn't styled again.
    let mut drawn: Vec<Range<usize>> = Vec::new();
    for (n, diagram) in d.diagrams.iter().enumerate() {
        let lines = &diagram.lines;
        let open = touches(at, lines);
        let card = diagram::card(&diagram.source, width);
        if card.drawn && !open {
            gone.push(lines.clone());
            drawn.push(lines.clone());
        }
        let into = diagram.lines.start;
        let child = col()
            .key(format!("diagram-{n}"))
            .w_full()
            .py(space::S)
            .child(
                card.el
                    .hit()
                    .role("button")
                    .label("Write in this diagram")
                    .on_press(move |s: &mut State, tx: &mut Tx| s.write_at(id, into, true, tx)),
            );
        // With its height known Rune doesn't lay out the text twice.
        field = field.line_widget(lines.end, card.high + 8.0, child);
    }
    let covered = |r: &Range<usize>| {
        let after = drawn.partition_point(|d| d.start <= r.start);
        after > 0 && r.end <= drawn[after - 1].end
    };
    for s in &d.signs {
        if touches(at, &s.of) || covered(&s.range) {
            continue;
        }
        if s.shown.is_empty() {
            gone.push(s.range.clone());
            continue;
        }
        // The name of an alert has its color already.
        let color = match s.shown.as_bytes().first() {
            Some(b' ') => Some(k.c.border_strong),
            Some(b) if !b.is_ascii_alphabetic() => Some(k.c.text_accent),
            _ => None,
        };
        spans.extend(color.map(|c| Span::new(s.range.start, s.range.end).color(c)));
        shown.push((s.range.clone(), s.shown.into()));
    }
    let dashes = (width / (k.ty.body.size * 0.6)) as usize;
    for r in d.rules.iter().filter(|r| !touches(at, r)) {
        shown.push((r.clone(), "─".repeat(dashes.saturating_sub(1).max(3))));
    }
    for (r, band) in d.bands.iter().filter(|(r, _)| !covered(r)) {
        let fill = LineFill::new(r.start, r.end);
        let mut fill = match band {
            Band::Code => fill.bg(k.c.bg_deep),
            Band::Quote => fill.left_bar(2.0, k.c.border_strong),
            Band::Alert(kind) => fill.left_bar(2.0, alert(*kind)),
            Band::TableHead => fill.bg(k.c.bg_deep),
        };
        fill.radius = 0.0;
        if matches!(band, Band::Code | Band::TableHead) {
            fill.outset_x = OUTSET;
        }
        fills.push(fill);
    }
    // Rune only works out again where a diagram goes if something is hidden, not if it is
    // replaced.
    if gone.is_empty() && !d.diagrams.is_empty() {
        shown.clear();
    }
    // Rune gets the text ready again with each of these, even for nothing, so what there is most
    // of comes last.
    if !gone.is_empty() {
        field = field.conceal(gone);
    }
    if !shown.is_empty() {
        field = field.replace_ranges(shown);
    }
    if !fills.is_empty() {
        field = field.line_fills(fills);
    }
    if !strikes.is_empty() {
        field = field.strikes(strikes);
    }
    field.spans(spans)
}

/// The page of a text that is written in.
pub fn build(id: PaneId, rect: [f32; 4], w: &Writing, active: bool) -> El {
    let k = theme::kit();
    // What a line needs left and right of it is around the whole field.
    let width = page::text_width(rect[2]);
    let high = (rect[3] - 2.0 * page::TOP).max(0.0);
    // The text is most of the work of a frame, so it is kept for as long as it stays the same.
    let same = (
        w.edit,
        active,
        width.to_bits(),
        high.to_bits(),
        theme::now(),
    );
    let field = memo(format!("write-{id}"), same, || {
        let field = text_input(w.edit, k.ty.body)
            .key(write_key(id))
            .w_full()
            .min_h(high)
            .color(k.c.text_base)
            .caret_color(k.c.border_focus)
            .placeholder("Write here", k.c.text_faint)
            .label("Text")
            .return_inserts_newline(true)
            .on_edit_opt(edit_access_opt(move |s: &mut State| s.write_field(id)))
            .on_input_change(move |s: &mut State, tx: &mut Tx| s.written(id, tx))
            .on_focus_change(move |s: &mut State, on, tx: &mut Tx| s.write_focus(id, on, tx))
            .on_input_press(move |s: &mut State, press: &InputPress, tx: &mut Tx| {
                s.write_press(id, press.glyph_offset(), press.mods(), tx)
            });
        match &w.dress {
            Some(d) => dressed(field, id, d, active.then(|| w.edit.range()), width),
            None => field,
        }
    });
    // A file that is a diagram shows it below, as it gets on.
    let live = (w.diagram && !w.edit.text.trim().is_empty()).then(|| {
        col()
            .key("live")
            .w_full()
            .max_h((rect[3] * 0.6).max(120.0))
            .scroll(ScrollSpec::default())
            .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted)
            .child(diagram::card(&w.edit.text, width).el)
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
                .scroll(ScrollSpec::default())
                .child(page::column(field)),
        )
        .children(live)
        .children(page::message(w.message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_at_one_place_become_one_after_another() {
        let red = theme::srgb(255, 0, 0);
        let spans = vec![
            Span::new(10, 30).size(20.0),
            Span::new(0, 4).italic(),
            Span::new(10, 12).color(red),
            Span::new(15, 40).weight(700.0),
            Span::new(20, 20).weight(700.0),
            Span::new(15, 18).weight(400.0),
        ];
        let out = flat(spans);
        let places: Vec<_> = out.iter().map(|s| (s.start, s.end)).collect();
        assert_eq!(
            places,
            [(0, 4), (10, 12), (12, 15), (15, 18), (18, 30), (30, 40)]
        );
        assert_eq!((out[1].size, out[1].color), (Some(20.0), Some(red)));
        assert_eq!((out[3].size, out[3].weight), (Some(20.0), Some(400.0)));
        assert_eq!((out[4].size, out[4].weight), (Some(20.0), Some(700.0)));
        assert_eq!((out[5].size, out[5].weight), (None, Some(700.0)));
    }
}
