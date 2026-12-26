//! How Halo looks: OpenCode's dark Rune theme with every corner square and nothing raised, in the
//! colors of one of the [`LOOKS`]. `ui::rules` tests that the interface keeps to that.
//!
//! Interface colors, type, metrics and motion all come from [`kit`], so the kit's components and
//! Halo's own elements can't drift apart. [`term`] holds the terminal's palette. Both are made
//! once for each theme, when it is first used.

mod looks;

use std::cell::Cell;
use std::sync::OnceLock;

#[cfg(test)]
pub use looks::contrast;
pub use looks::{LOOKS, NAMES};

use rune::{Anim, Color, Shadow, TextStyle};
use rune_kit::{ControlSize, DialogMetrics, Elevation, KeybindMetrics, Kit, Radius};
use rune_theme_opencode as opencode;

/// Embedded JetBrains Mono: the whole interface is set in it, as a terminal is.
pub const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf"),
];
pub const FONT_NAME: &str = "JetBrains Mono";

thread_local! {
    /// The theme in use, by its place in [`LOOKS`]. Only the thread of the window has colors.
    static NOW: Cell<usize> = const { Cell::new(0) };
}

/// The place in [`LOOKS`] of the theme in use, for what is kept only as long as it stays.
pub fn now() -> usize {
    NOW.get()
}

/// Use another theme from now on. Returns whether it is another.
pub fn wear(name: &str) -> bool {
    let to = NAMES.iter().position(|n| *n == name).unwrap_or(0);
    NOW.replace(to) != to
}

/// The kit of the theme in use, flattened: square corners, borders in place of shadows.
pub fn kit() -> &'static Kit {
    kit_of(now())
}

fn kit_of(look: usize) -> &'static Kit {
    static KITS: [OnceLock<Kit>; LOOKS.len()] = [const { OnceLock::new() }; LOOKS.len()];
    KITS[look].get_or_init(|| {
        let mut k = opencode::kit(true).clone();
        if let Some(colors) = &LOOKS[look].colors {
            colors.dress(&mut k);
        }
        k.radius = Radius::square();
        // One hard line around whatever floats, in place of its shadow.
        let outline = vec![Shadow {
            spread: 1.0,
            color: k.c.border_strong,
            ..Shadow::default()
        }];
        k.elevation = Elevation::default();
        k.elevation.floating = outline.clone();
        k.elevation.overlay = outline;
        // What is pointed at or pressed is lit at once, and not a moment longer.
        k.motion.hover = Some((Anim::INSTANT, Anim::INSTANT));
        k.motion.press = k.motion.hover;
        // The weights JetBrains Mono is embedded in. A heavier one would fall to Bold.
        let ty = &mut k.ty;
        for style in [&mut ty.ui_medium, &mut ty.small_medium, &mut ty.body_medium] {
            style.weight = 500.0;
        }
        k.metrics.keybind = Some(KeybindMetrics {
            height: KEY_H,
            padding_x: KEY_PAD,
            radius: 0.0,
            border_width: 1.0,
            border_color: k.c.border_base,
            label: k.ty.small,
            fill: Some(k.c.layer_02),
            text_color: Some(k.c.text_muted),
        });
        // The title of a dialog, its buttons and its cross are on one line.
        k.metrics.dialog = Some(DialogMetrics {
            title: Some(k.ty.ui_medium.lh(space::XXL)),
            close_button_size: Some(ControlSize::Regular),
            ..DialogMetrics::kit(&k)
        });
        k
    })
}

/// The terminal's colors, resolved once.
pub struct TermColors {
    pub fg: Color,
    /// The pane's own fill, which default-background cells let through.
    pub bg: Color,
    /// xterm's 256 colors: the 16 ANSI colors, the 6x6x6 cube and the gray ramp.
    pub indexed: [Color; 256],
    pub selection: Color,
    pub find: Color,
    pub find_active: Color,
}

pub fn term() -> &'static TermColors {
    term_of(now())
}

/// The terminal's colors in one of the [`LOOKS`], which may not be the one in use.
pub fn term_of(look: usize) -> &'static TermColors {
    static TERMS: [OnceLock<TermColors>; LOOKS.len()] = [const { OnceLock::new() }; LOOKS.len()];
    TERMS[look].get_or_init(|| {
        let c = &kit_of(look).c;
        let scale = |name, step| opencode::scale(name, true, step);
        let own = LOOKS[look].colors.as_ref();
        let ansi = own.map(looks::Colors::terminal).unwrap_or_else(|| {
            [
                c.layer_02,
                scale("ember", 9),
                scale("apple", 11),
                scale("amber", 11),
                scale("cobalt", 11),
                scale("lilac", 11),
                scale("blue", 11),
                c.text_muted,
                c.text_faint,
                scale("ember", 11),
                scale("mint", 11),
                scale("solaris", 11),
                scale("cobalt", 12),
                scale("lilac", 12),
                scale("blue", 12),
                c.text_base,
            ]
        });
        let indexed = std::array::from_fn(|i| match i {
            0..16 => ansi[i],
            16..232 => {
                const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
                let i = i - 16;
                srgb(LEVELS[i / 36], LEVELS[i / 6 % 6], LEVELS[i % 6])
            }
            _ => {
                let v = 8 + 10 * (i - 232) as u8;
                srgb(v, v, v)
            }
        });
        let find = own.map_or_else(|| scale("amber", 9), |o| looks::color(o.warning));
        TermColors {
            fg: own.map_or_else(
                || mix(c.text_muted, c.text_base, 0.6),
                |o| looks::color(o.text),
            ),
            bg: c.bg_base,
            indexed,
            selection: c.text_accent.alpha(0.28),
            find: find.alpha(0.24),
            find_active: find.alpha(0.55),
        }
    })
}

/// sRGB bytes → color.
pub fn srgb(r: u8, g: u8, b: u8) -> Color {
    Color::srgba_u8(r, g, b, 255)
}

/// `a` blended toward `b` by `t`.
fn mix(a: Color, b: Color, t: f32) -> Color {
    let lerp = |a: f32, b: f32| a + (b - a) * t;
    Color {
        r: lerp(a.r, b.r),
        g: lerp(a.g, b.g),
        b: lerp(a.b, b.b),
        a: lerp(a.a, b.a),
    }
}

/// Sizes that change with density, and which bars are shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Chrome {
    pub slim: bool,
    pub titlebar_h: f32,
    pub header_h: f32,
    pub status_h: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    /// Whether there are workspace tabs at all, and if so, whether down the side.
    pub command_bar: bool,
    pub vertical_tabs: bool,
    pub tabs_show: TabsShow,
    pub tabs_w: f32,
    pub status_rail: bool,
    pub reduced_motion: bool,
}

/// How much of a workspace its vertical tab shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabsShow {
    Names,
    /// Its layout, and what goes on in the pane that has the keys there.
    Details,
    /// Every pane, on a line of its own.
    Panes,
}

/// The only distances between things. Bigger ones separate, smaller ones belong together.
pub mod space {
    /// Within one thing: a mark and its word.
    pub const S: f32 = 4.0;
    /// Between things of a kind in a row.
    pub const M: f32 = 8.0;
    /// Around the content of a card or a row, and between columns that belong together.
    pub const L: f32 = 12.0;
    /// Between groups.
    pub const XL: f32 = 16.0;
    /// Between parts of a page.
    pub const XXL: f32 = 24.0;
}

/// A key's box: its height, and the space beside its name.
pub const KEY_H: f32 = 18.0;
pub const KEY_PAD: f32 = 5.0;
/// The width of a letter of [`FONT_NAME`] at size 1.
pub const ADVANCE: f32 = 0.6;

/// How much of the text's color is behind the row under the pointer, and behind a selected one.
pub const POINTED: f32 = 0.05;
pub const PICKED: f32 = 0.11;

pub fn pointed() -> Color {
    kit().c.text_base.alpha(POINTED)
}

pub fn picked() -> Color {
    kit().c.text_base.alpha(PICKED)
}

/// `part` of the text's color on a pane, in the bytes a terminal takes.
pub fn on_pane(part: f32) -> [u8; 3] {
    let c = &kit().c;
    let byte = |back: f32, text: f32| {
        let (back, text) = (encode(back), encode(text));
        ((back + (text - back) * part) * 255.0).round() as u8
    };
    let (b, t) = (c.bg_base, c.text_base);
    [byte(b.r, t.r), byte(b.g, t.g), byte(b.b, t.b)]
}

/// Linear light as sRGB has it.
fn encode(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// The titlebar's height, which the window is created with. Density doesn't change it: Windows
/// centers the caption buttons in it.
pub const TITLEBAR_H: f32 = 36.0;
/// The space between tiles, and between them and the window's edge.
pub const GAP: f32 = 8.0;
/// The width, centered on a gap, that takes a resize drag.
pub const DIVIDER: f32 = 8.0;

impl Chrome {
    pub const COMFORTABLE: Chrome = Chrome {
        slim: false,
        titlebar_h: TITLEBAR_H,
        header_h: 28.0,
        status_h: 28.0,
        pad_x: 12.0,
        pad_y: 8.0,
        command_bar: true,
        vertical_tabs: false,
        tabs_show: TabsShow::Details,
        tabs_w: 208.0,
        status_rail: true,
        reduced_motion: false,
    };

    pub const SLIM: Chrome = Chrome {
        slim: true,
        header_h: 22.0,
        status_h: 24.0,
        pad_x: 8.0,
        pad_y: 4.0,
        ..Chrome::COMFORTABLE
    };

    /// The workspace tabs are down the side.
    pub fn side_tabs(&self) -> bool {
        self.command_bar && self.vertical_tabs
    }

    pub fn from_config(cfg: &crate::config::Config) -> Chrome {
        Chrome {
            command_bar: cfg.show_command_bar,
            vertical_tabs: cfg.tabs == "vertical",
            tabs_show: match cfg.tabs_show.as_str() {
                "names" => TabsShow::Names,
                "panes" => TabsShow::Panes,
                _ => TabsShow::Details,
            },
            tabs_w: cfg.tabs_width as f32,
            status_rail: cfg.show_status_rail,
            reduced_motion: cfg.reduced_motion,
            ..if cfg.density == "slim" {
                Chrome::SLIM
            } else {
                Chrome::COMFORTABLE
            }
        }
    }

    #[cfg(test)]
    pub fn name(&self) -> &'static str {
        if self.slim { "slim" } else { "comfortable" }
    }
}

pub const TERM_STYLE: TextStyle = term_style(13.5, 19.0);

/// The terminal's base style for a configured size and line height.
pub const fn term_style(size: f32, line_height: f32) -> TextStyle {
    TextStyle::new(size, 400.0).mono().lh(line_height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kit_is_flat_and_square() {
        let k = kit();
        assert!(k.dark);
        assert_eq!(k.radius, Radius::square());
        let e = &k.elevation;
        for layers in [
            &e.raised,
            &e.floating,
            &e.overlay,
            &e.button_neutral,
            &e.elements,
            &e.md,
        ] {
            assert!(layers.iter().all(|s| s.blur == 0.0 && s.y == 0.0));
        }
        assert!(e.input().is_empty());
    }

    #[test]
    fn every_theme_can_be_read() {
        for (look, l) in LOOKS.iter().enumerate() {
            let (c, t) = (&kit_of(look).c, term_of(look));
            assert!(contrast(t.fg, t.bg) > 7.0, "{}", l.name);
            for (i, color) in t.indexed.iter().enumerate().take(16) {
                let ratio = contrast(*color, t.bg);
                let least = if i == 0 { 1.3 } else { 4.5 };
                assert!(
                    ratio >= least,
                    "{}: ANSI {i} has contrast {ratio:.2}",
                    l.name
                );
            }
            for (what, color, least) in [
                ("base", c.text_base, 7.0),
                ("muted", c.text_muted, 6.0),
                ("faint", c.text_faint, 4.5),
                ("accent", c.text_accent, 4.5),
                ("danger", c.danger.fg, 4.5),
                ("warning", c.warning.fg, 4.5),
            ] {
                let ratio = contrast(color, c.bg_base);
                assert!(ratio >= least, "{}: {what} has contrast {ratio:.2}", l.name);
            }
            for red in [c.danger.icon, c.danger.fg, t.indexed[1], t.indexed[9]] {
                assert!(red.r > red.g && red.r > red.b, "{}", l.name);
            }
        }
    }

    #[test]
    fn the_colors_of_rows_are_steps_from_the_pane() {
        assert_eq!(on_pane(0.0), [0x0d; 3]);
        assert_eq!(on_pane(1.0), [0xf2; 3]);
        assert_eq!(on_pane(0.5), [0x80; 3]);
    }

    #[test]
    fn a_theme_is_worn_by_name() {
        assert_eq!(now(), 0);
        assert!(!wear("halo"));
        assert!(wear("nord") && !wear("nord"));
        assert_eq!(LOOKS[now()].title, "Nord");
        assert_eq!(kit().c.bg_base, srgb(0x2e, 0x34, 0x40));
        assert_eq!(kit().radius, Radius::square());
        assert!(wear("no such theme"));
        assert_eq!(now(), 0);
    }
}
