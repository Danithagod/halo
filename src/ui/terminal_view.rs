//! A terminal viewport: Rune `grid` + overlay cursor + wheel scrollback + drag selection +
//! layout reporting.

use rune::{El, Tx, col, el, grid, row, text};

use crate::app::State;
use crate::hints::Hint;
use crate::palette::Action;
use crate::terminal::{CursorShape, Pane};
use crate::theme::{self, space};

pub fn build(s: &State, pane: &Pane, active: bool) -> El {
    let k = theme::kit();
    let accent = k.c.border_focus;
    let pane_id = pane.id;
    let meta = &pane.view.meta;
    let cols = pane.view.cols().max(1);
    let row_count = pane.view.rows().max(1);
    let cw = s.cell_w.max(1.0);
    let ch = s.cell_h.max(1.0);
    let handles = pane.view.handles();
    let has_rows = !handles.is_empty();
    let selecting = pane.view.selection.is_some();

    let (mut cc, mut cr) = meta.cursor;
    cc = cc.min(cols.saturating_sub(1));
    cr = cr.min(row_count.saturating_sub(1));

    let grid_el = grid(cols, cw, ch, handles)
        .key(format!("grid-{pane_id}"))
        .grid_caret(cc, cr);

    let mut inner = el()
        .key(format!("term-inner-{pane_id}"))
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .hit()
        .on_layout_tx(move |s: &mut State, rect: [f32; 4], tx: &mut Tx| {
            s.note_pane_rect(pane_id, rect, tx);
        })
        .on_wheel(
            move |s: &mut State, ev: rune::WheelEvent, tx: &mut Tx| -> bool {
                s.terminal_wheel(pane_id, ev, tx)
            },
        )
        .on_drag(move |s: &mut State, d: &mut rune::Drag, tx: &mut Tx| {
            s.terminal_drag(pane_id, d, tx);
        })
        .on_pointer_move_local(move |s: &mut State, ev: rune::PointerEvent, tx: &mut Tx| {
            s.terminal_hover(pane_id, ev, tx);
        })
        .on_secondary_press_local(move |s: &mut State, ev: rune::PointerEvent, tx: &mut Tx| {
            s.terminal_secondary(pane_id, ev, tx);
        })
        .on_hover_change(move |s: &mut State, hovered: bool, tx: &mut Tx| {
            if hovered {
                tx.live_only(); // The move that follows looks for a link.
            } else {
                s.clear_hover_link(pane_id, tx);
            }
        })
        .child(grid_el);

    // Each prompt that ran something gets a mark in the margin: did it work?
    for &(row, ok) in &pane.view.marks {
        let color = match ok {
            Some(true) => k.c.success.fg,
            Some(false) => k.c.danger.fg,
            None => k.c.border_strong,
        };
        inner = inner.child(
            el().key(format!("mark-{pane_id}-{row}"))
                .absolute(2.0 - s.chrome.pad_x, f32::from(row) * ch)
                .size(2.0, ch)
                .fill(color),
        );
    }

    // Hovered link: a wash and an underline over the link's cells.
    let url = s
        .hovered_link()
        .filter(|_| s.hover_link.is_some_and(|(p, ..)| p == pane_id))
        .map(|l| (l.col, l.row, l.len));
    let file = s.lookups.link.as_ref().filter(|l| l.pane == pane_id);
    if let Some((col, row, len)) = url.or(file.map(|l| (l.col, l.row, l.len))) {
        let x = f32::from(col) * cw;
        let y = f32::from(row) * ch;
        let w = f32::from(len) * cw;
        inner = inner
            .child(
                el().key(format!("link-wash-{pane_id}"))
                    .absolute(x, y)
                    .size(w, ch)
                    .fill(accent.alpha(0.12)),
            )
            .child(
                el().key(format!("link-line-{pane_id}"))
                    .absolute(x, y + ch - 2.0)
                    .size(w, 2.0)
                    .fill(accent),
            );
    }

    // Overlay cursor: keeps the glyph under the cursor readable (Rune's grid_caret_color paints
    // a solid block over the text, so only `.grid_caret` is used for accessibility/IME).
    let cursor_visible = active
        && !meta.hidden
        && meta.exit_code.is_none()
        && meta.scrollback == 0
        && has_rows
        && !selecting;
    if cursor_visible {
        let x = cc as f32 * cw;
        let y = cr as f32 * ch;
        let cursor = match meta.cursor_shape.unwrap_or(s.config.cursor_shape()) {
            CursorShape::Bar => el()
                .key(format!("cursor-{pane_id}"))
                .absolute(x, y)
                .size(2.0, ch)
                .fill(accent),
            CursorShape::Underline => el()
                .key(format!("cursor-{pane_id}"))
                .absolute(x, y + ch - 2.0)
                .size(cw, 2.0)
                .fill(accent),
            CursorShape::Block => el()
                .key(format!("cursor-{pane_id}"))
                .absolute(x, y)
                .size(cw, ch)
                .fill(accent.alpha(0.35))
                .border(1.0, accent),
        };
        inner = inner.child(cursor);
    }

    // IME caret: marks the terminal cursor for the input method (candidate window anchor) and
    // advertises terminal purpose. Only while the terminal actually owns the keyboard.
    let ime_x = cc as f32 * cw;
    let ime_y = cr as f32 * ch;
    if active
        && has_rows
        && meta.exit_code.is_none()
        && meta.scrollback == 0
        && s.help.is_none()
        && s.find.is_none()
    {
        let caret = el()
            .key(format!("ime-caret-{pane_id}"))
            .absolute(ime_x, ime_y)
            .size(cw, ch)
            .ime_cursor()
            .ime_purpose(rune::ImePurpose::Terminal);
        // Keep right Option available to compose accents and layout characters.
        #[cfg(target_os = "macos")]
        let caret = caret.ime_option_as_alt_mode(rune::OptionAsAlt::Left);
        inner = inner.child(caret);
    }

    // Active IME composition: floating chip at the cursor with the preedit text + caret.
    if active && !s.ime_preedit.is_empty() {
        let chip_h = ch.max(18.0);
        inner = inner.child(
            row()
                .key(format!("ime-preedit-{pane_id}"))
                .absolute(ime_x, ime_y)
                .h(chip_h)
                .px(space::S)
                .items_center()
                .fill(k.c.layer_02)
                .border(1.0, accent)
                .child(
                    text(s.ime_preedit.clone())
                        .font(s.term_style)
                        .color(k.c.text_base),
                )
                .child(el().w(2.0).h((chip_h - 6.0).max(8.0)).fill(accent)),
        );
    }

    if let Some(code) = meta.exit_code {
        inner = inner.child(
            row().absolute(0.0, 0.0).w_full().h_full().center().child(
                row()
                    .px(space::L)
                    .h(28.0)
                    .gap(space::M)
                    .items_center()
                    .fill(k.c.layer_02)
                    .border(1.0, k.c.border_strong)
                    .child(
                        text("Process exited")
                            .font(k.ty.small_medium)
                            .color(k.c.text_base),
                    )
                    .child(
                        text(format!("code {code}"))
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                    )
                    .child(super::keys::hint(&Hint {
                        keys: s.keymap.hint(Action::RestartPane).into(),
                        does: "restart".into(),
                    })),
            ),
        );
    }

    col()
        .key(format!("term-{pane_id}"))
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .px(s.chrome.pad_x)
        .py(s.chrome.pad_y)
        .child(inner)
}
