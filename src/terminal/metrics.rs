//! Monospace cell metrics for the terminal grid.
//!
//! Mirrors ghostty-web's measurement: advance of ten `M`s, snapped to whole device pixels,
//! and the style's line height (at least `ceil(size) + 2`). Cached per `(size, scale, font epoch)`.

use std::cell::RefCell;
use std::collections::HashMap;

use rune::{TextStyle, text};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellMetrics {
    /// Cell width in logical points.
    pub cell_w: f32,
    /// Cell height in logical points.
    pub cell_h: f32,
    /// Unsnapped glyph advance in logical points.
    pub advance: f32,
    /// Extra tracking needed to land glyphs on cell columns (`cell_w - advance`).
    pub tracking: f32,
}

thread_local! {
    static CACHE: RefCell<HashMap<(u32, u32, u64), CellMetrics>> = RefCell::new(HashMap::new());
}

pub fn measure(style: TextStyle, scale: f32) -> CellMetrics {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let epoch = text::font_epoch();
    let key = (style.size.to_bits(), scale.to_bits(), epoch);
    if let Some(m) = CACHE.with_borrow(|c| c.get(&key).copied()) {
        return m;
    }
    let measured = measure_uncached(style, scale);
    CACHE.with_borrow_mut(|c| {
        if c.len() >= 32 {
            c.clear();
        }
        c.insert(key, measured);
    });
    measured
}

fn measure_uncached(style: TextStyle, scale: f32) -> CellMetrics {
    // Measure without tracking so the advance is the font's own.
    let probe = TextStyle {
        tracking: 0.0,
        ..style
    };
    let advance = text::advance("MMMMMMMMMM", probe) / 10.0;
    let advance = if advance.is_finite() && advance > 1.0 {
        advance
    } else {
        (style.size * 0.6).max(6.0)
    };
    let cell_w = (advance * scale).round().max(1.0) / scale;
    let cell_h = style.line_px().max(style.size.ceil() + 2.0);
    CellMetrics {
        cell_w,
        cell_h,
        advance,
        tracking: cell_w - advance,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_are_positive_and_snapped() {
        // Without an initialized text system this falls back to 0.6 * size; the invariants hold.
        let style = TextStyle::new(13.5, 400.0).lh(19.0);
        let m = measure(style, 2.0);
        assert!(m.cell_w >= 6.0);
        assert!(m.cell_h >= 19.0);
        // Snapped to half-points at 2x.
        let twice = m.cell_w * 2.0;
        assert!((twice - twice.round()).abs() < 1e-4);
        assert_eq!(measure(style, 2.0), m);
    }
}
