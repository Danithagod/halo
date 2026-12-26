//! The themes to choose from. Halo's own comes first: black, gray and white, so that a color
//! always means something. OpenCode's kit is as it comes, and the colors of all others are those of
//! Omarchy's themes of the same name (`themes/*/colors.toml` in basecamp/omarchy, MIT). Only the
//! reds of Lumon and Hackerman aren't: theirs are blue and green, and a command that failed would
//! look like one that worked.

use rune::Color;
use rune_kit::{Kit, StateColors};

/// The colors a theme is made of, as `0xRRGGBB`.
pub struct Look {
    /// What `halo.toml` calls it.
    pub name: &'static str,
    pub title: &'static str,
    /// `None` is OpenCode's own kit as it is.
    pub colors: Option<Colors>,
}

pub struct Colors {
    pub back: u32,
    /// Behind cards, and between the panes.
    pub dark: u32,
    pub darker: u32,
    pub text: u32,
    pub bright: u32,
    pub accent: u32,
    /// The 16 colors of the terminal.
    pub ansi: [u32; 16],
    /// What goes wrong, and what to look out for. Some themes have no red or yellow of their own.
    pub danger: u32,
    pub warning: u32,
}

/// Every theme, in the order they are shown.
pub static LOOKS: [Look; 8] = [
    Look {
        name: "halo",
        title: "Halo",
        colors: Some(Colors {
            back: 0x0d0d0d,
            dark: 0x070707,
            darker: 0x000000,
            text: 0xd6d6d6,
            bright: 0xf2f2f2,
            accent: 0xf2f2f2,
            ansi: [
                0x242424, 0xe5645c, 0x8fbf7f, 0xe0b45c, 0x86a9d6, 0xb79ad1, 0x84bdbd, 0xb8b8b8,
                0x7a7a7a, 0xf0837c, 0xa9d69a, 0xf0cb7e, 0xa5c1e6, 0xcdb5e2, 0xa3d4d4, 0xf2f2f2,
            ],
            danger: 0xe5645c,
            warning: 0xe0b45c,
        }),
    },
    Look {
        name: "opencode",
        title: "OpenCode",
        colors: None,
    },
    Look {
        name: "tokyo-night",
        title: "Tokyo Night",
        colors: Some(Colors {
            back: 0x1a1b26,
            dark: 0x13141c,
            darker: 0x0e0e14,
            text: 0xa9b1d6,
            bright: 0xc0caf5,
            accent: 0x7aa2f7,
            ansi: [
                0x24283b, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xad8ee6, 0x449dab, 0xb4bee6,
                0x565f89, 0xff7a93, 0xb9f27c, 0xff9e64, 0x7da6ff, 0xbb9af7, 0x0db9d7, 0xc0caf5,
            ],
            danger: 0xf7768e,
            warning: 0xe0af68,
        }),
    },
    Look {
        name: "catppuccin",
        title: "Catppuccin",
        colors: Some(Colors {
            back: 0x1e1e2e,
            dark: 0x161622,
            darker: 0x101019,
            text: 0xcdd6f4,
            bright: 0xcdd6f4,
            accent: 0x89b4fa,
            ansi: [
                0x313244, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de,
                0x6c7086, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xcdd6f4,
            ],
            danger: 0xf38ba8,
            warning: 0xf9e2af,
        }),
    },
    Look {
        name: "lumon",
        title: "Lumon",
        colors: Some(Colors {
            back: 0x16242d,
            dark: 0x101b21,
            darker: 0x0b1216,
            text: 0xd6e2ee,
            bright: 0xf2fcff,
            accent: 0x8bc9eb,
            ansi: [
                0x1b2d40, 0xf0858c, 0x5e95bc, 0x6fa4c9, 0x6fb8e3, 0x8bc9eb, 0xb4e4f6, 0xd6e2ee,
                0x4d86b0, 0xf5a9ae, 0x86b7d8, 0x9dcae5, 0xf2fcff, 0xb1d8ee, 0xd1eef8, 0xf2fcff,
            ],
            danger: 0xf0858c,
            warning: 0xe6c88a,
        }),
    },
    Look {
        name: "hackerman",
        title: "Hackerman",
        colors: Some(Colors {
            back: 0x0b0c16,
            dark: 0x080910,
            darker: 0x06060c,
            text: 0xddf7ff,
            bright: 0xddf7ff,
            accent: 0x82fb9c,
            ansi: [
                0x151828, 0xff6b81, 0x4fe88f, 0x50f7d4, 0x829dd4, 0x86a7df, 0x7cf8f7, 0xb5c5db,
                0x6a6e95, 0xff97a6, 0x9cf7c2, 0xa4ffec, 0xc4d2ed, 0xcddbf4, 0xd1fffe, 0xddf7ff,
            ],
            danger: 0xff6b81,
            warning: 0xf5e07a,
        }),
    },
    Look {
        name: "gruvbox",
        title: "Gruvbox",
        colors: Some(Colors {
            back: 0x282828,
            dark: 0x1e1e1e,
            darker: 0x161616,
            text: 0xd4be98,
            bright: 0xd4be98,
            accent: 0x7daea3,
            ansi: [
                0x3c3836, 0xea6962, 0xa9b665, 0xd8a657, 0x7daea3, 0xd3869b, 0x89b482, 0xbdae93,
                0x7c6f64, 0xea6962, 0xa9b665, 0xd8a657, 0x7daea3, 0xd3869b, 0x89b482, 0xd4be98,
            ],
            danger: 0xea6962,
            warning: 0xd8a657,
        }),
    },
    Look {
        name: "nord",
        title: "Nord",
        colors: Some(Colors {
            back: 0x2e3440,
            dark: 0x222730,
            darker: 0x191c23,
            text: 0xd8dee9,
            bright: 0xd8dee9,
            accent: 0x81a1c1,
            ansi: [
                0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xadb5c4,
                0x667080, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xd8dee9,
            ],
            danger: 0xbf616a,
            warning: 0xebcb8b,
        }),
    },
];

/// [`LOOKS`] by name, for the setting.
pub static NAMES: [&str; LOOKS.len()] = {
    let mut names = [""; LOOKS.len()];
    let mut i = 0;
    while i < names.len() {
        names[i] = LOOKS[i].name;
        i += 1;
    }
    names
};

pub fn color(rgb: u32) -> Color {
    let [_, r, g, b] = rgb.to_be_bytes();
    super::srgb(r, g, b)
}

/// `a` with `t` of `b`, as the eye sees the steps.
fn blend(a: u32, b: u32, t: f32) -> u32 {
    let (a, b) = (a.to_be_bytes(), b.to_be_bytes());
    let step = |i: usize| (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * t).round() as u8;
    u32::from_be_bytes([0, step(1), step(2), step(3)])
}

/// WCAG contrast of two opaque colors.
pub fn contrast(a: Color, b: Color) -> f32 {
    let lum = |c: Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    let (a, b) = (lum(a), lum(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

impl Colors {
    /// `rgb`, made lighter until it can be read on the background. It stays the same color.
    fn readable(&self, rgb: u32, least: f32) -> Color {
        let (back, rgb) = (color(self.back), color(rgb));
        let [light, a, b, alpha] = rgb.to_oklab();
        (0..100)
            .map(|i| match i {
                0 => rgb,
                _ => Color::from_oklab([light + i as f32 / 100.0, a, b, alpha]),
            })
            .map(|c| Color {
                r: c.r.clamp(0.0, 1.0),
                g: c.g.clamp(0.0, 1.0),
                b: c.b.clamp(0.0, 1.0),
                a: c.a,
            })
            .find(|c| contrast(*c, back) >= least)
            .unwrap_or(color(self.bright))
    }

    /// The colors of the terminal. Only those too dark to read differ from the theme.
    pub fn terminal(&self) -> [Color; 16] {
        // The first is a fill, which only has to stand out from the background.
        std::array::from_fn(|i| self.readable(self.ansi[i], if i == 0 { 1.35 } else { 4.5 }))
    }

    /// Dress OpenCode's kit in these colors. Its grays become steps from the background to the
    /// text, as far apart as they were.
    pub fn dress(&self, k: &mut Kit) {
        let step = |t: f32| color(blend(self.back, self.bright, t));
        let faded = |a: f32| color(self.bright).alpha(a);
        let (back, bright) = (color(self.back), color(self.bright));
        let state = |rgb: u32| StateColors {
            bg: color(blend(self.back, rgb, 0.2)),
            fg: self.readable(rgb, 4.5),
            border: color(blend(self.back, rgb, 0.5)),
            icon: color(rgb),
        };
        let accent = self.readable(self.accent, 4.5);
        let faint = self.readable(blend(self.back, self.bright, 0.465), 4.5);
        let muted = self.readable(blend(self.back, self.bright, 0.667), 6.0);

        let c = &mut k.c;
        c.page = color(self.dark);
        c.bg_base = back;
        c.bg_deep = color(self.darker);
        c.layer_01 = step(0.06);
        c.layer_02 = step(0.105);
        c.layer_03 = step(0.16);
        c.layer_04 = step(0.31);
        c.bg_inverse = bright;
        c.bg_contrast = step(0.31);
        c.bg_button_neutral = faded(0.06);
        c.bg_icon_button_contrast = step(0.865);
        c.bg_accent = color(blend(self.back, self.accent, 0.5));
        c.submit_fg = back;
        c.submit_icon = back;

        c.text_base = bright;
        c.text_muted = muted;
        c.text_faint = faint;
        c.text_inverse = back;
        c.text_contrast = bright;
        c.text_accent = accent;
        c.icon_base = step(0.865);
        c.icon_muted = faint;
        c.icon_faint = step(0.31);
        c.icon_inverse = back;
        c.icon_contrast = bright;
        c.icon_accent = accent;

        c.border_muted = faded(0.08);
        c.border_base = faded(0.10);
        c.border_strong = faded(0.20);
        c.border_focus = accent;
        c.hover = faded(0.06);
        c.pressed = faded(0.10);

        c.success = state(self.ansi[2]);
        c.warning = state(self.warning);
        c.danger = state(self.danger);
        c.info = state(self.ansi[4]);

        // The older components of the kit.
        c.surface_base = step(0.03);
        c.surface_weak = step(0.08);
        c.surface_raised = step(0.013);
        c.surface_raised_base = step(0.057);
        c.surface_raised_hover = step(0.08);
        c.surface_float = back;
        c.border_weak = step(0.08);
        c.border_hover = step(0.28);
        c.border_active = step(0.32);
        c.border_disabled = step(0.20);
        c.text_strong = step(0.94);
        c.text_weak = step(0.40);
        c.text_invert_strong = step(0.93);
        c.icon_weaker = step(0.60);
        c.std_border = step(0.236);
        c.std_icon = step(0.456);
        c.std_icon_invert = c.page;
        c.std_icon_strong = step(0.93);
        c.std_text = step(0.60);
        k.blend_over = Some(back);
    }
}
