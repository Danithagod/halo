//! Vector cell art: box-drawing, block elements, braille and powerline glyphs described as
//! filled shapes in cell-local coordinates, so they render pixel-perfect and font-independent.
//!
//! `grid_rows::build_row` blanks supported glyphs and paints them into the row's own shape with
//! [`Painter`], so art is rebuilt only with its row; text extraction, selection and find still read the original characters from
//! the vt100 screen. Characters outside the supported set (dashes, mixed light/heavy junctions,
//! etc.) keep their font glyph.

use std::f32::consts::{FRAC_PI_2, PI};

use rune::{Color, LineCap, Shape};

/// Collects one row's vector-art cells into a single [`Shape`] in row coordinates. Rectangles
/// that continue each other (a horizontal rule, a bar of full blocks) are merged into one.
#[derive(Default)]
pub struct Painter {
    shape: Shape,
    run: Option<([f32; 4], Color)>,
}

impl Painter {
    /// Draw `c` in the cell whose left edge is `ox`, `cw` by `ch` points.
    pub fn cell(&mut self, c: char, ox: f32, cw: f32, ch: f32, color: Color) {
        for op in ops(c, cw, ch).unwrap_or_default() {
            match op {
                Op::Rect([x, y, w, h]) => self.rect([ox + x, y, w, h], color),
                Op::Shade([x, y, w, h], a) => self.rect([ox + x, y, w, h], color.alpha(a)),
                Op::Tri([a, b, c]) => self.draw(|s| {
                    s.fill(
                        vec![[ox + a[0], a[1]], [ox + b[0], b[1]], [ox + c[0], c[1]]],
                        color,
                    )
                }),
                Op::Line(a, b, w) => self.draw(|s| {
                    s.segment(
                        [ox + a[0], a[1]],
                        [ox + b[0], b[1]],
                        w,
                        LineCap::Round,
                        color,
                    )
                }),
                Op::Dot([x, y], r) => {
                    self.draw(|s| s.rounded_rect([ox + x - r, y - r, r * 2.0, r * 2.0], r, color))
                }
            }
        }
    }

    fn rect(&mut self, r: [f32; 4], color: Color) {
        if let Some((run, c)) = &mut self.run
            && *c == color
            && run[1] == r[1]
            && run[3] == r[3]
            && (run[0] + run[2] - r[0]).abs() < 0.01
        {
            run[2] = r[0] + r[2] - run[0];
            return;
        }
        self.flush();
        self.run = Some((r, color));
    }

    fn draw(&mut self, f: impl FnOnce(Shape) -> Shape) {
        self.flush();
        self.shape = f(std::mem::take(&mut self.shape));
    }

    fn flush(&mut self) {
        if let Some((r, color)) = self.run.take() {
            self.shape = std::mem::take(&mut self.shape).rect(r, color);
        }
    }

    pub fn finish(mut self) -> Shape {
        self.flush();
        self.shape
    }
}

/// One filled primitive in cell-local logical pixels (origin = top-left of the cell).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    /// Filled axis-aligned rectangle `[x, y, w, h]`.
    Rect([f32; 4]),
    /// Filled rectangle at the given alpha (block shades `░▒▓`).
    Shade([f32; 4], f32),
    /// Filled triangle (powerline separators).
    Tri([[f32; 2]; 3]),
    /// Round-capped stroke between two points with the given width (diagonals, rounded arcs).
    Line([f32; 2], [f32; 2], f32),
    /// Filled circle: center and radius (braille dots).
    Dot([f32; 2], f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Weight {
    Nil,
    Light,
    Heavy,
    Double,
}

/// True when `c` is drawn by the vector-art overlay instead of the font.
pub fn supported(c: char) -> bool {
    matches!(
        c,
        '\u{2500}' | '\u{2501}' | '\u{2502}' | '\u{2503}'
            | '\u{250C}' | '\u{250F}' | '\u{2510}' | '\u{2513}'
            | '\u{2514}' | '\u{2517}' | '\u{2518}' | '\u{251B}'
            | '\u{251C}' | '\u{2523}' | '\u{2524}' | '\u{252B}'
            | '\u{252C}' | '\u{2533}' | '\u{2534}' | '\u{253B}'
            | '\u{253C}' | '\u{254B}'
            | '\u{2550}' | '\u{2551}' | '\u{2554}' | '\u{2557}'
            | '\u{255A}' | '\u{255D}' | '\u{2560}' | '\u{2563}'
            | '\u{2566}' | '\u{2569}' | '\u{256C}'
            | '\u{256D}'..='\u{2573}'
            | '\u{2580}'..='\u{259F}'
            | '\u{2801}'..='\u{28FF}'
            | '\u{E0B0}'..='\u{E0B3}'
            | '\u{276F}' | '\u{E0A0}'
    )
}

/// Geometry for one glyph in a `cw` × `ch` cell, or `None` when the font should draw it.
pub fn ops(c: char, cw: f32, ch: f32) -> Option<Vec<Op>> {
    if !(cw > 0.0 && ch > 0.0) {
        return None;
    }
    match c {
        '\u{2801}'..='\u{28FF}' => Some(braille(c, cw, ch)),
        '\u{2580}'..='\u{259F}' => block(c, cw, ch),
        '\u{E0B0}'..='\u{E0B3}' => Some(powerline(c, cw, ch)),
        '\u{276F}' | '\u{E0A0}' => Some(sign(c, cw, ch)),
        _ => box_drawing(c, cw, ch),
    }
}

/// Light line thickness for a cell height: 2px at the default 19px cell.
fn light(ch: f32) -> f32 {
    (ch / 11.0).round().max(1.0)
}

fn heavy(ch: f32) -> f32 {
    (light(ch) * 1.8).round().max(light(ch) + 1.0)
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Op {
    Op::Rect([x, y, w, h])
}

/// `(up, down, left, right, rounded)` arm weights for a box-drawing glyph.
fn box_arms(c: char) -> Option<(Weight, Weight, Weight, Weight, bool)> {
    use Weight::*;
    let spec = match c {
        // Light.
        '─' => (Nil, Nil, Light, Light, false),
        '│' => (Light, Light, Nil, Nil, false),
        '┌' => (Nil, Light, Nil, Light, false),
        '┐' => (Nil, Light, Light, Nil, false),
        '└' => (Light, Nil, Nil, Light, false),
        '┘' => (Light, Nil, Light, Nil, false),
        '├' => (Light, Light, Nil, Light, false),
        '┤' => (Light, Light, Light, Nil, false),
        '┬' => (Nil, Light, Light, Light, false),
        '┴' => (Light, Nil, Light, Light, false),
        '┼' => (Light, Light, Light, Light, false),
        // Heavy.
        '━' => (Nil, Nil, Heavy, Heavy, false),
        '┃' => (Heavy, Heavy, Nil, Nil, false),
        '┏' => (Nil, Heavy, Nil, Heavy, false),
        '┓' => (Nil, Heavy, Heavy, Nil, false),
        '┗' => (Heavy, Nil, Nil, Heavy, false),
        '┛' => (Heavy, Nil, Heavy, Nil, false),
        '┣' => (Heavy, Heavy, Nil, Heavy, false),
        '┫' => (Heavy, Heavy, Heavy, Nil, false),
        '┳' => (Nil, Heavy, Heavy, Heavy, false),
        '┻' => (Heavy, Nil, Heavy, Heavy, false),
        '╋' => (Heavy, Heavy, Heavy, Heavy, false),
        // Double.
        '═' => (Nil, Nil, Double, Double, false),
        '║' => (Double, Double, Nil, Nil, false),
        '╔' => (Nil, Double, Nil, Double, false),
        '╗' => (Nil, Double, Double, Nil, false),
        '╚' => (Double, Nil, Nil, Double, false),
        '╝' => (Double, Nil, Double, Nil, false),
        '╠' => (Double, Double, Nil, Double, false),
        '╣' => (Double, Double, Double, Nil, false),
        '╦' => (Nil, Double, Double, Double, false),
        '╩' => (Double, Nil, Double, Double, false),
        '╬' => (Double, Double, Double, Double, false),
        // Rounded corners.
        '╭' => (Nil, Light, Nil, Light, true),
        '╮' => (Nil, Light, Light, Nil, true),
        '╯' => (Light, Nil, Light, Nil, true),
        '╰' => (Light, Nil, Nil, Light, true),
        _ => return Option::None,
    };
    Some(spec)
}

fn box_drawing(c: char, cw: f32, ch: f32) -> Option<Vec<Op>> {
    let cx = cw * 0.5;
    let cy = ch * 0.5;
    let t = light(ch);
    match c {
        '╱' => return Some(vec![Op::Line([0.0, ch], [cw, 0.0], t)]),
        '╲' => return Some(vec![Op::Line([0.0, 0.0], [cw, ch], t)]),
        '╳' => {
            return Some(vec![
                Op::Line([0.0, ch], [cw, 0.0], t),
                Op::Line([0.0, 0.0], [cw, ch], t),
            ]);
        }
        _ => {}
    }
    let (up, down, left, right, rounded) = box_arms(c)?;
    let mut out = Vec::new();
    if rounded {
        // Quarter-circle radius: as wide as the half cell allows.
        let r = cx.min(cy) * 0.92;
        let (center, a0, a1) = match c {
            '╭' => ([cx + r, cy + r], PI, 1.5 * PI),
            '╮' => ([cx - r, cy + r], 0.0, -FRAC_PI_2),
            '╯' => ([cx - r, cy - r], FRAC_PI_2, PI),
            _ => ([cx + r, cy - r], FRAC_PI_2, 0.0), // ╰
        };
        arc(center[0], center[1], r, a0, a1, t, &mut out);
        if down != Weight::Nil {
            out.push(rect(cx - t * 0.5, cy + r, t, ch - (cy + r)));
        } else {
            out.push(rect(cx - t * 0.5, 0.0, t, cy - r));
        }
        if right != Weight::Nil {
            out.push(rect(cx + r, cy - t * 0.5, cw - (cx + r), t));
        } else {
            out.push(rect(0.0, cy - t * 0.5, cx - r, t));
        }
        return Some(out);
    }
    if [up, down, left, right].contains(&Weight::Double) {
        double_ops(
            (
                up != Weight::Nil,
                down != Weight::Nil,
                left != Weight::Nil,
                right != Weight::Nil,
            ),
            cw,
            ch,
            t,
            &mut out,
        );
        return Some(out);
    }
    let hw = heavy(ch);
    // Pure horizontals/verticals are one rect (no center overdraw).
    let both_h =
        left != Weight::Nil && right != Weight::Nil && up == Weight::Nil && down == Weight::Nil;
    let both_v =
        up != Weight::Nil && down != Weight::Nil && left == Weight::Nil && right == Weight::Nil;
    if both_h || both_v {
        let weight = if both_h { left } else { up };
        let tw = if weight == Weight::Heavy { hw } else { t };
        let half = tw * 0.5;
        out.push(if both_h {
            rect(0.0, cy - half, cw, tw)
        } else {
            rect(cx - half, 0.0, tw, ch)
        });
        return Some(out);
    }
    for (weight, dir) in [(up, 0), (down, 1), (left, 2), (right, 3)] {
        let tw = match weight {
            Weight::Nil => continue,
            Weight::Heavy => hw,
            _ => t,
        };
        let half = tw * 0.5;
        out.push(match dir {
            0 => rect(cx - half, 0.0, tw, cy + half),
            1 => rect(cx - half, cy - half, tw, ch - cy + half),
            2 => rect(0.0, cy - half, cx + half, tw),
            _ => rect(cx - half, cy - half, cw - cx + half, tw),
        });
    }
    Some(out)
}

/// Quarter arc approximated by four round-capped chords.
fn arc(cx: f32, cy: f32, r: f32, a0: f32, a1: f32, width: f32, out: &mut Vec<Op>) {
    const STEPS: usize = 4;
    let pt = |a: f32| [cx + r * a.cos(), cy + r * a.sin()];
    let mut prev = pt(a0);
    for i in 1..=STEPS {
        let a = a0 + (a1 - a0) * (i as f32 / STEPS as f32);
        let p = pt(a);
        out.push(Op::Line(prev, p, width));
        prev = p;
    }
}

/// Double-line glyphs: rails sit at `center ± t`, each `t` thick, leaving a `t` gap.
/// `arms` is `(up, down, left, right)`.
fn double_ops(arms: (bool, bool, bool, bool), cw: f32, ch: f32, t: f32, out: &mut Vec<Op>) {
    let (u, d, l, r) = arms;
    let cx = cw * 0.5;
    let cy = ch * 0.5;
    let off = t;
    let h = |y: f32, x0: f32, x1: f32, out: &mut Vec<Op>| {
        if x1 > x0 {
            out.push(rect(x0, y - t * 0.5, x1 - x0, t));
        }
    };
    let v = |x: f32, y0: f32, y1: f32, out: &mut Vec<Op>| {
        if y1 > y0 {
            out.push(rect(x - t * 0.5, y0, t, y1 - y0));
        }
    };
    let (top, bot) = (cy - off, cy + off);
    let (left, right) = (cx - off, cx + off);
    let half = t * 0.5;
    // Straights: two rails right across the cell.
    if (u, d, l, r) == (false, false, true, true) {
        h(top, 0.0, cw, out);
        h(bot, 0.0, cw, out);
        return;
    }
    if (u, d, l, r) == (true, true, false, false) {
        v(left, 0.0, ch, out);
        v(right, 0.0, ch, out);
        return;
    }
    // Joints: each arm's rail turns into the near rail of the arm beside it, or, with no arm
    // there, runs on to the far rail and closes the outside of the corner.
    if u {
        v(left, 0.0, if l { top } else { bot } + half, out);
        v(right, 0.0, if r { top } else { bot } + half, out);
    }
    if d {
        v(left, if l { bot } else { top } - half, ch, out);
        v(right, if r { bot } else { top } - half, ch, out);
    }
    if l {
        h(top, 0.0, if u { left } else { right } + half, out);
        h(bot, 0.0, if d { left } else { right } + half, out);
    }
    if r {
        h(top, if u { right } else { left } - half, cw, out);
        h(bot, if d { right } else { left } - half, cw, out);
    }
}

fn block(c: char, cw: f32, ch: f32) -> Option<Vec<Op>> {
    let mut out = Vec::new();
    match c {
        '▀' => out.push(rect(0.0, 0.0, cw, ch * 0.5)),
        // Lower n/8 blocks: ▁ (1/8) … █ (full).
        '\u{2581}'..='\u{2588}' => {
            let n = (c as u32 - 0x2580) as f32 / 8.0;
            out.push(rect(0.0, ch - ch * n, cw, ch * n));
        }
        // Left n/8 blocks: ▉ (7/8) … ▏ (1/8).
        '\u{2589}'..='\u{258F}' => {
            let n = (0x2590 - c as u32) as f32 / 8.0;
            out.push(rect(0.0, 0.0, cw * n, ch));
        }
        '▐' => out.push(rect(cw * 0.5, 0.0, cw * 0.5, ch)),
        '░' => out.push(Op::Shade([0.0, 0.0, cw, ch], 0.25)),
        '▒' => out.push(Op::Shade([0.0, 0.0, cw, ch], 0.5)),
        '▓' => out.push(Op::Shade([0.0, 0.0, cw, ch], 0.75)),
        '▔' => out.push(rect(0.0, 0.0, cw, ch * 0.125)),
        '▕' => out.push(rect(cw * 0.875, 0.0, cw * 0.125, ch)),
        // Quadrants: bits UL=1, UR=2, LL=4, LR=8.
        '\u{2596}'..='\u{259F}' => {
            const MASKS: [u8; 10] = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14];
            let mask = MASKS[(c as u32 - 0x2596) as usize];
            let (hw, hh) = (cw * 0.5, ch * 0.5);
            if mask & 1 != 0 {
                out.push(rect(0.0, 0.0, hw, hh));
            }
            if mask & 2 != 0 {
                out.push(rect(hw, 0.0, hw, hh));
            }
            if mask & 4 != 0 {
                out.push(rect(0.0, hh, hw, hh));
            }
            if mask & 8 != 0 {
                out.push(rect(hw, hh, hw, hh));
            }
        }
        _ => return None,
    }
    Some(out)
}

fn braille(c: char, cw: f32, ch: f32) -> Vec<Op> {
    // Bit → (column, row): dots 1-3 left top→bottom, 4-6 right top→bottom, 7 left bottom, 8 right bottom.
    const POS: [(usize, usize); 8] = [
        (0, 0),
        (0, 1),
        (0, 2),
        (1, 0),
        (1, 1),
        (1, 2),
        (0, 3),
        (1, 3),
    ];
    let bits = c as u32 - 0x2800;
    let r = (cw * 0.11).min(ch * 0.055).max(0.5);
    let xs = [cw * 0.25, cw * 0.75];
    let ys = [ch * 0.125, ch * 0.375, ch * 0.625, ch * 0.875];
    let mut out = Vec::new();
    for (dot, &(col, row)) in POS.iter().enumerate() {
        if bits & (1 << dot) != 0 {
            out.push(Op::Dot([xs[col], ys[row]], r));
        }
    }
    out
}

fn powerline(c: char, cw: f32, ch: f32) -> Vec<Op> {
    let t = light(ch);
    let half = ch * 0.5;
    match c {
        '\u{E0B0}' => vec![Op::Tri([[0.0, 0.0], [cw, half], [0.0, ch]])],
        '\u{E0B2}' => vec![Op::Tri([[cw, 0.0], [0.0, half], [cw, ch]])],
        '\u{E0B1}' => vec![
            Op::Line([0.0, 0.0], [cw, half], t),
            Op::Line([cw, half], [0.0, ch], t),
            Op::Line([0.0, ch], [0.0, 0.0], t),
        ],
        _ => vec![
            // E0B3: outlined left-pointing separator.
            Op::Line([cw, 0.0], [0.0, half], t),
            Op::Line([0.0, half], [cw, ch], t),
            Op::Line([cw, ch], [cw, 0.0], t),
        ],
    }
}

/// The signs of prompts, which fonts draw small or squeezed: the mark `❯` and a git branch.
fn sign(c: char, cw: f32, ch: f32) -> Vec<Op> {
    let t = ch * 0.09;
    let at = |x: f32, y: f32| [cw * x, ch * y];
    if c == '\u{276F}' {
        let tip = at(0.78, 0.5);
        return vec![
            Op::Line(at(0.25, 0.29), tip, t),
            Op::Line(tip, at(0.25, 0.71), t),
        ];
    }
    // A stem, and a branch that leaves it for the upper right.
    let (t, r) = (ch * 0.065, ch * 0.075);
    vec![
        Op::Line(at(0.22, 0.26), at(0.22, 0.76), t),
        Op::Line(at(0.22, 0.62), at(0.8, 0.46), t),
        Op::Line(at(0.8, 0.46), at(0.8, 0.3), t),
        Op::Dot(at(0.22, 0.26), r),
        Op::Dot(at(0.22, 0.76), r),
        Op::Dot(at(0.8, 0.28), r),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    fn rect_is(op: &Op, x: f32, y: f32, w: f32, h: f32) -> bool {
        match op {
            Op::Rect([rx, ry, rw, rh]) => {
                close(*rx, x) && close(*ry, y) && close(*rw, w) && close(*rh, h)
            }
            _ => false,
        }
    }

    #[test]
    fn supported_matches_ops_for_every_range() {
        for c in ('\u{2500}'..='\u{257F}')
            .chain('\u{2580}'..='\u{259F}')
            .chain('\u{2800}'..='\u{28FF}')
            .chain('\u{E0B0}'..='\u{E0B3}')
            .chain(['a', ' ', '漢', 'é', '\u{276F}', '\u{E0A0}'])
        {
            assert_eq!(
                supported(c),
                ops(c, 8.0, 19.0).is_some(),
                "mismatch for U+{:04X}",
                c as u32
            );
        }
        // Unsupported box glyphs stay with the font; blank braille is a space.
        for c in ['┄', '╼', '╒', '\u{2800}'] {
            assert!(!supported(c), "U+{:04X} should fall back", c as u32);
        }
        assert!(supported('\u{2801}'));
        assert!(supported('█'));
        // Zero-sized cells never produce geometry.
        assert!(ops('─', 0.0, 19.0).is_none());
    }

    #[test]
    fn light_cross_and_heavy_lines() {
        // 8 × 19 cell: center (4, 9.5), light thickness 2, heavy thickness 4.
        let v = ops('┼', 8.0, 19.0).unwrap();
        assert_eq!(v.len(), 4);
        assert!(rect_is(&v[0], 3.0, 0.0, 2.0, 10.5)); // up
        assert!(rect_is(&v[1], 3.0, 8.5, 2.0, 10.5)); // down
        assert!(rect_is(&v[2], 0.0, 8.5, 5.0, 2.0)); // left
        assert!(rect_is(&v[3], 3.0, 8.5, 5.0, 2.0)); // right
        let v = ops('━', 8.0, 19.0).unwrap();
        assert_eq!(v.len(), 1);
        assert!(rect_is(&v[0], 0.0, 7.5, 8.0, 4.0));
        let v = ops('┗', 8.0, 19.0).unwrap();
        assert_eq!(v.len(), 2);
        assert!(rect_is(&v[0], 2.0, 0.0, 4.0, 11.5)); // up (heavy)
        assert!(rect_is(&v[1], 2.0, 7.5, 6.0, 4.0)); // right (heavy)
    }

    #[test]
    fn double_corner_tee_and_cross() {
        // ╔: the outer rails meet at the outside corner (1, 6.5), the inner ones at (5, 10.5).
        let v = ops('╔', 8.0, 19.0).unwrap();
        assert_eq!(v.len(), 4);
        assert!(rect_is(&v[0], 1.0, 6.5, 2.0, 12.5)); // outer vertical
        assert!(rect_is(&v[1], 5.0, 10.5, 2.0, 8.5)); // inner vertical
        assert!(rect_is(&v[2], 1.0, 6.5, 7.0, 2.0)); // outer horizontal
        assert!(rect_is(&v[3], 5.0, 10.5, 3.0, 2.0)); // inner horizontal
        // ═ / ║: two rails each.
        let v = ops('═', 8.0, 19.0).unwrap();
        assert_eq!(v.len(), 2);
        assert!(rect_is(&v[0], 0.0, 6.5, 8.0, 2.0));
        assert!(rect_is(&v[1], 0.0, 10.5, 8.0, 2.0));
        let v = ops('║', 8.0, 19.0).unwrap();
        assert!(rect_is(&v[0], 1.0, 0.0, 2.0, 19.0));
        assert!(rect_is(&v[1], 5.0, 0.0, 2.0, 19.0));
        // No joint draws past its rails on a side with no arm, or fills the space between them.
        for (c, arms) in [
            ('╗', "dl"),
            ('╚', "ur"),
            ('╝', "ul"),
            ('╠', "udr"),
            ('╣', "udl"),
            ('╦', "dlr"),
            ('╩', "ulr"),
            ('╬', "udlr"),
        ] {
            let covers = |x: f32, y: f32| {
                ops(c, 8.0, 19.0).unwrap().iter().any(|op| {
                    matches!(op, Op::Rect([rx, ry, w, h])
                        if x > *rx && x < rx + w && y > *ry && y < ry + h)
                })
            };
            for (arm, x, y) in [
                ('u', 2.0, 0.5),
                ('d', 6.0, 18.5),
                ('l', 0.5, 7.5),
                ('r', 7.5, 11.5),
            ] {
                assert_eq!(covers(x, y), arms.contains(arm), "{c} toward {arm}");
            }
            assert!(!covers(4.0, 9.5), "{c} is open in the middle");
        }
    }

    #[test]
    fn rounded_corners_and_diagonals() {
        let v = ops('╭', 8.0, 19.0).unwrap();
        // Four arc chords + vertical arm + horizontal arm.
        assert_eq!(v.len(), 6);
        assert!(v[..4].iter().all(|o| matches!(o, Op::Line(..))));
        let r = 4.0 * 0.92;
        assert!(rect_is(&v[4], 3.0, 9.5 + r, 2.0, 19.0 - (9.5 + r)));
        assert!(rect_is(&v[5], 4.0 + r, 8.5, 8.0 - (4.0 + r), 2.0));
        assert!(matches!(
            ops('╱', 8.0, 19.0).unwrap().as_slice(),
            [Op::Line(..)]
        ));
        assert_eq!(ops('╳', 8.0, 19.0).unwrap().len(), 2);
    }

    #[test]
    fn blocks_shades_and_quadrants() {
        let full = ops('█', 8.0, 19.0).unwrap();
        assert!(rect_is(&full[0], 0.0, 0.0, 8.0, 19.0));
        let upper = ops('▀', 8.0, 19.0).unwrap();
        assert!(rect_is(&upper[0], 0.0, 0.0, 8.0, 9.5));
        let lower = ops('▄', 8.0, 19.0).unwrap();
        assert!(rect_is(&lower[0], 0.0, 9.5, 8.0, 9.5));
        let eighth = ops('▁', 8.0, 19.0).unwrap();
        assert!(rect_is(&eighth[0], 0.0, 19.0 - 19.0 / 8.0, 8.0, 19.0 / 8.0));
        let left_half = ops('▌', 8.0, 19.0).unwrap();
        assert!(rect_is(&left_half[0], 0.0, 0.0, 4.0, 19.0));
        let right_half = ops('▐', 8.0, 19.0).unwrap();
        assert!(rect_is(&right_half[0], 4.0, 0.0, 4.0, 19.0));
        for (c, alpha) in [('░', 0.25), ('▒', 0.5), ('▓', 0.75)] {
            let v = ops(c, 8.0, 19.0).unwrap();
            assert!(matches!(v[0], Op::Shade([_, _, _, _], a) if close(a, alpha)));
        }
        // ▘ upper-left only; ▟ everything but upper-left.
        let ul = ops('▘', 8.0, 19.0).unwrap();
        assert_eq!(ul.len(), 1);
        assert!(rect_is(&ul[0], 0.0, 0.0, 4.0, 9.5));
        let except_ul = ops('▟', 8.0, 19.0).unwrap();
        assert_eq!(except_ul.len(), 3);
        assert!(rect_is(&except_ul[0], 4.0, 0.0, 4.0, 9.5)); // UR
        assert!(rect_is(&except_ul[1], 0.0, 9.5, 4.0, 9.5)); // LL
        assert!(rect_is(&except_ul[2], 4.0, 9.5, 4.0, 9.5)); // LR
    }

    #[test]
    fn braille_dots_follow_the_unicode_bit_layout() {
        // U+2801 = dot 1: left column, top row.
        let one = ops('\u{2801}', 8.0, 19.0).unwrap();
        assert_eq!(one.len(), 1);
        match one[0] {
            Op::Dot([x, y], r) => {
                assert!(close(x, 2.0) && close(y, 19.0 * 0.125) && r > 0.0);
            }
            _ => panic!("expected a dot"),
        }
        // U+2808 = bit 3 = dot 4: right column, top row.
        match ops('\u{2808}', 8.0, 19.0).unwrap()[0] {
            Op::Dot([x, y], _) => assert!(close(x, 6.0) && close(y, 19.0 * 0.125)),
            _ => panic!("expected a dot"),
        }
        // U+2840 = bit 6 = dot 7: left column, bottom row.
        match ops('\u{2840}', 8.0, 19.0).unwrap()[0] {
            Op::Dot([x, y], _) => assert!(close(x, 2.0) && close(y, 19.0 * 0.875)),
            _ => panic!("expected a dot"),
        }
        assert_eq!(ops('\u{28FF}', 8.0, 19.0).unwrap().len(), 8);
    }

    #[test]
    fn powerline_triangles_and_outlines() {
        let right = ops('\u{E0B0}', 8.0, 19.0).unwrap();
        assert_eq!(right[0], Op::Tri([[0.0, 0.0], [8.0, 9.5], [0.0, 19.0]]));
        let left = ops('\u{E0B2}', 8.0, 19.0).unwrap();
        assert_eq!(left[0], Op::Tri([[8.0, 0.0], [0.0, 9.5], [8.0, 19.0]]));
        assert_eq!(ops('\u{E0B1}', 8.0, 19.0).unwrap().len(), 3);
        assert!(
            ops('\u{E0B3}', 8.0, 19.0)
                .unwrap()
                .iter()
                .all(|o| matches!(o, Op::Line(..)))
        );
    }
}
