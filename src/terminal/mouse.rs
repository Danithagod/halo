//! xterm mouse reporting: encode pointer events for applications that enable mouse modes
//! (`CSI ? 1000 h` / `1002` / `1003`, SGR `1006` or default/UTF-8 coordinates).
//!
//! vt100 tracks the negotiated protocol mode and encoding on the screen; this module turns
//! Halo's pointer events (press/release/drag/move/wheel + modifiers + cell) into the bytes the
//! application expects on its PTY.

use vt100::{MouseProtocolEncoding, MouseProtocolMode};

/// Pointer button in xterm encoding terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    WheelUp,
    WheelDown,
    WheelLeft,
    WheelRight,
}

impl MouseButton {
    fn code(self) -> u8 {
        match self {
            MouseButton::Left => 0,
            MouseButton::Right => 2,
            MouseButton::WheelUp => 64,
            MouseButton::WheelDown => 65,
            MouseButton::WheelLeft => 66,
            MouseButton::WheelRight => 67,
        }
    }

    pub fn is_wheel(self) -> bool {
        matches!(
            self,
            MouseButton::WheelUp
                | MouseButton::WheelDown
                | MouseButton::WheelLeft
                | MouseButton::WheelRight
        )
    }
}

/// Keyboard modifiers carried with a pointer event (xterm adds 4/8/16 to the button code).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseMods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

impl MouseMods {
    pub fn from_mods(m: rune::Mods) -> Self {
        Self {
            shift: m.shift,
            alt: m.alt,
            ctrl: m.ctrl,
        }
    }

    fn bits(self) -> u8 {
        u8::from(self.shift) * 4 + u8::from(self.alt) * 8 + u8::from(self.ctrl) * 16
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    /// Motion while a button is held.
    Drag,
    /// Motion with no button held.
    Move,
}

/// True when `mode` asks the terminal to forward pointer events to the application.
pub fn enabled(mode: MouseProtocolMode) -> bool {
    mode != MouseProtocolMode::None
}

/// Encode one pointer event for the application. `button` is `None` only for
/// [`MouseAction::Move`]. Returns `None` when the negotiated mode does not report this event.
pub fn encode(
    mode: MouseProtocolMode,
    encoding: MouseProtocolEncoding,
    button: Option<MouseButton>,
    action: MouseAction,
    col: u16,
    row: u16,
    mods: MouseMods,
) -> Option<Vec<u8>> {
    if !enabled(mode) {
        return None;
    }
    // Wheels are press-only and reported in every enabled mode.
    let wheel = button.is_some_and(MouseButton::is_wheel);
    let action = if wheel { MouseAction::Press } else { action };
    match action {
        MouseAction::Press => {}
        MouseAction::Release => {
            if mode == MouseProtocolMode::Press {
                return None;
            }
        }
        MouseAction::Drag => {
            if !matches!(
                mode,
                MouseProtocolMode::ButtonMotion | MouseProtocolMode::AnyMotion
            ) {
                return None;
            }
        }
        MouseAction::Move => {
            if mode != MouseProtocolMode::AnyMotion {
                return None;
            }
        }
    }
    let base = if action == MouseAction::Move {
        3
    } else {
        button?.code()
    };
    let mut code = base + mods.bits();
    if matches!(action, MouseAction::Drag | MouseAction::Move) {
        code += 32;
    }
    let col = u32::from(col);
    let row = u32::from(row);
    match encoding {
        MouseProtocolEncoding::Sgr => {
            let fin = if action == MouseAction::Release {
                'm'
            } else {
                'M'
            };
            Some(format!("\x1b[<{code};{};{}{fin}", col + 1, row + 1).into_bytes())
        }
        MouseProtocolEncoding::Default | MouseProtocolEncoding::Utf8 => {
            // X10-style: `ESC [ M` + CB + CX + CY, each offset by 32. Release always uses
            // button code 3 in this encoding (the real button is not recoverable).
            let cb = if action == MouseAction::Release {
                3 + mods.bits()
            } else {
                code
            };
            let mut out = vec![0x1b, b'[', b'M', 32u8.saturating_add(cb)];
            let cx = col + 33;
            let cy = row + 33;
            match encoding {
                MouseProtocolEncoding::Utf8 => {
                    for v in [cx, cy] {
                        if let Some(c) = char::from_u32(v) {
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                        }
                    }
                }
                _ => {
                    out.push(cx.min(255) as u8);
                    out.push(cy.min(255) as u8);
                }
            }
            Some(out)
        }
    }
}

/// Map an element-local point to a terminal cell, clamped to the grid.
pub fn cell_at(x: f32, y: f32, cell_w: f32, cell_h: f32, cols: u16, rows: u16) -> (u16, u16) {
    let cw = cell_w.max(1.0);
    let ch = cell_h.max(1.0);
    let cols = i64::from(cols.max(1));
    let rows = i64::from(rows.max(1));
    let col = ((x.max(0.0) / cw).floor() as i64).clamp(0, cols - 1) as u16;
    let row = ((y.max(0.0) / ch).floor() as i64).clamp(0, rows - 1) as u16;
    (col, row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use MouseProtocolEncoding::{Default as X10, Sgr, Utf8};
    use MouseProtocolMode::{AnyMotion, ButtonMotion, None as Off, Press, PressRelease};

    const NONE: MouseMods = MouseMods {
        shift: false,
        alt: false,
        ctrl: false,
    };

    #[test]
    fn sgr_press_release_and_modifiers() {
        assert_eq!(
            encode(
                PressRelease,
                Sgr,
                Some(MouseButton::Left),
                MouseAction::Press,
                0,
                0,
                NONE
            ),
            Some(b"\x1b[<0;1;1M".to_vec())
        );
        assert_eq!(
            encode(
                PressRelease,
                Sgr,
                Some(MouseButton::Left),
                MouseAction::Release,
                9,
                4,
                NONE
            ),
            Some(b"\x1b[<0;10;5m".to_vec())
        );
        // Right button = 2; ctrl (16) + shift (4) add to the code.
        let mods = MouseMods {
            shift: true,
            alt: false,
            ctrl: true,
        };
        assert_eq!(
            encode(
                PressRelease,
                Sgr,
                Some(MouseButton::Right),
                MouseAction::Press,
                3,
                2,
                mods
            ),
            Some(b"\x1b[<22;4;3M".to_vec())
        );
    }

    #[test]
    fn x10_default_bytes_and_release_code() {
        assert_eq!(
            encode(
                PressRelease,
                X10,
                Some(MouseButton::Left),
                MouseAction::Press,
                0,
                0,
                NONE
            ),
            Some(vec![0x1b, b'[', b'M', 32, 33, 33])
        );
        // Release is button code 3 (32 + 3 = 35) in the default encoding.
        assert_eq!(
            encode(
                PressRelease,
                X10,
                Some(MouseButton::Left),
                MouseAction::Release,
                9,
                4,
                NONE
            ),
            Some(vec![0x1b, b'[', b'M', 35, 42, 37])
        );
        // Press-only mode (X10) drops releases entirely.
        assert_eq!(
            encode(
                Press,
                X10,
                Some(MouseButton::Left),
                MouseAction::Release,
                0,
                0,
                NONE
            ),
            None
        );
        // Modifiers survive on a default-encoding release.
        let shift = MouseMods {
            shift: true,
            ..NONE
        };
        assert_eq!(
            encode(
                PressRelease,
                X10,
                Some(MouseButton::Left),
                MouseAction::Release,
                0,
                0,
                shift
            ),
            Some(vec![0x1b, b'[', b'M', 39, 33, 33])
        );
    }

    #[test]
    fn wheel_is_reported_in_every_enabled_mode() {
        for mode in [Press, PressRelease, ButtonMotion, AnyMotion] {
            assert_eq!(
                encode(
                    mode,
                    Sgr,
                    Some(MouseButton::WheelUp),
                    MouseAction::Press,
                    5,
                    6,
                    NONE
                ),
                Some(b"\x1b[<64;6;7M".to_vec())
            );
            assert_eq!(
                encode(
                    mode,
                    Sgr,
                    Some(MouseButton::WheelDown),
                    MouseAction::Press,
                    5,
                    6,
                    NONE
                ),
                Some(b"\x1b[<65;6;7M".to_vec())
            );
        }
        assert_eq!(
            encode(
                Off,
                Sgr,
                Some(MouseButton::WheelUp),
                MouseAction::Press,
                0,
                0,
                NONE
            ),
            None
        );
        // Horizontal wheels: 66 / 67.
        assert_eq!(
            encode(
                Press,
                Sgr,
                Some(MouseButton::WheelLeft),
                MouseAction::Press,
                0,
                0,
                NONE
            ),
            Some(b"\x1b[<66;1;1M".to_vec())
        );
        assert_eq!(
            encode(
                Press,
                Sgr,
                Some(MouseButton::WheelRight),
                MouseAction::Press,
                0,
                0,
                NONE
            ),
            Some(b"\x1b[<67;1;1M".to_vec())
        );
    }

    #[test]
    fn motion_and_drag_follow_mode_rules() {
        let drag = encode(
            ButtonMotion,
            Sgr,
            Some(MouseButton::Left),
            MouseAction::Drag,
            2,
            2,
            NONE,
        );
        assert_eq!(drag, Some(b"\x1b[<32;3;3M".to_vec()));
        // Motion with a held button needs ButtonMotion or AnyMotion.
        assert_eq!(
            encode(
                PressRelease,
                Sgr,
                Some(MouseButton::Left),
                MouseAction::Drag,
                2,
                2,
                NONE
            ),
            None
        );
        assert_eq!(
            encode(
                Press,
                Sgr,
                Some(MouseButton::Left),
                MouseAction::Drag,
                2,
                2,
                NONE
            ),
            None
        );
        // Buttonless motion only in AnyMotion (code 35).
        assert_eq!(
            encode(ButtonMotion, Sgr, None, MouseAction::Move, 0, 0, NONE),
            None
        );
        assert_eq!(
            encode(AnyMotion, Sgr, None, MouseAction::Move, 0, 0, NONE),
            Some(b"\x1b[<35;1;1M".to_vec())
        );
        // A drag with no button is rejected.
        assert_eq_none(encode(AnyMotion, Sgr, None, MouseAction::Drag, 0, 0, NONE));
    }

    fn assert_eq_none(v: Option<Vec<u8>>) {
        assert_eq!(v, None);
    }

    #[test]
    fn utf8_coordinates_and_default_clamp() {
        // Default encoding clamps coordinates to one byte (col 300 → 255).
        let clamped = encode(
            Press,
            X10,
            Some(MouseButton::Left),
            MouseAction::Press,
            300,
            400,
            NONE,
        )
        .unwrap();
        assert_eq!(clamped, vec![0x1b, b'[', b'M', 32, 255, 255]);
        // UTF-8 encoding writes the code point as UTF-8 (col 300 → 333 = U+014D, 2 bytes).
        let wide = encode(
            Press,
            Utf8,
            Some(MouseButton::Left),
            MouseAction::Press,
            300,
            0,
            NONE,
        )
        .unwrap();
        let mut expect = vec![0x1b, b'[', b'M', 32];
        expect.extend_from_slice("\u{014d}".as_bytes());
        expect.push(33);
        assert_eq!(wide, expect);
        // Small coordinates are identical in both encodings.
        assert_eq!(
            encode(
                Press,
                Utf8,
                Some(MouseButton::Left),
                MouseAction::Press,
                4,
                7,
                NONE
            ),
            encode(
                Press,
                X10,
                Some(MouseButton::Left),
                MouseAction::Press,
                4,
                7,
                NONE
            )
        );
    }

    #[test]
    fn cell_at_maps_and_clamps_to_grid() {
        assert_eq!(cell_at(0.0, 0.0, 8.0, 19.0, 80, 24), (0, 0));
        assert_eq!(cell_at(8.0, 19.0, 8.0, 19.0, 80, 24), (1, 1));
        assert_eq!(
            cell_at(8.0 * 79.9, 19.0 * 23.9, 8.0, 19.0, 80, 24),
            (79, 23)
        );
        assert_eq!(cell_at(9999.0, 9999.0, 8.0, 19.0, 80, 24), (79, 23));
        assert_eq!(cell_at(-5.0, -5.0, 8.0, 19.0, 80, 24), (0, 0));
        // Degenerate metrics never divide by zero or return out-of-range cells.
        assert_eq!(cell_at(1.0, 1.0, 0.0, 0.0, 0, 0), (0, 0));
    }
}
