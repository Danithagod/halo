//! Rune `KeyEvent` → xterm-compatible PTY bytes, with kitty keyboard protocol enhancement.
//!
//! Multiplexer chords and clipboard shortcuts are handled in `app.rs` before this encoder runs.
//! This module only knows how to speak to the shell.

use rune::{Key, KeyEvent};

use crate::terminal::kitty::{
    DISAMBIGUATE, REPORT_ALL_KEYS, REPORT_ALTERNATE_KEYS, REPORT_ASSOCIATED_TEXT,
};

const ESC: u8 = 0x1b;

/// Encode a key event for the PTY. `app_cursor` reflects DECCKM (application cursor keys) and
/// `kitty` the active kitty keyboard protocol enhancement flags (0 = legacy encoding).
/// Returns `None` when the key has no terminal representation (e.g. a macOS Cmd chord).
pub fn encode_key(ev: &KeyEvent, app_cursor: bool, kitty: u8) -> Option<Vec<u8>> {
    let m = ev.mods;
    let mac = cfg!(target_os = "macos");
    // Off macOS the primary shortcut modifier (Ctrl) arrives as `Mods::cmd`; physical Ctrl is
    // also set. On macOS, Cmd is app-only and physical Ctrl is `Mods::ctrl`.
    let ctrl = m.ctrl || (!mac && m.cmd);
    let alt = m.alt;
    let shift = m.shift;
    // The Super/Windows key reports as `logo`; on macOS the logo key doubles as the app
    // shortcut modifier, so it is not a terminal modifier there.
    if mac && m.cmd && !m.ctrl {
        return None;
    }
    let supr = m.logo;
    if kitty != 0
        && let Some(bytes) = kitty_key(ev, kitty, ctrl, alt, shift, supr)
    {
        return Some(bytes);
    }
    legacy_key(ev, ctrl, alt, shift, supr, app_cursor)
}

/// Kitty modifier bit field: shift 1, alt 2, ctrl 4, super 8 (the escape code adds 1).
fn mods_bits(shift: bool, alt: bool, ctrl: bool, supr: bool) -> u8 {
    u8::from(shift) | u8::from(alt) << 1 | u8::from(ctrl) << 2 | u8::from(supr) << 3
}

/// Kitty keyboard protocol encoding. `None` falls back to the legacy encoder: either the key
/// has no enhanced representation, or the active flags leave that key in legacy form (plain
/// text and Enter/Tab/Backspace stay legacy under plain disambiguation so a crashed program
/// can still be reset from the shell).
fn kitty_key(
    ev: &KeyEvent,
    kitty: u8,
    ctrl: bool,
    alt: bool,
    shift: bool,
    supr: bool,
) -> Option<Vec<u8>> {
    // Report-all-keys implies disambiguation (every key takes its canonical escape form).
    let dis = kitty & (DISAMBIGUATE | REPORT_ALL_KEYS) != 0;
    let all = kitty & REPORT_ALL_KEYS != 0;
    let alt_keys = kitty & REPORT_ALTERNATE_KEYS != 0;
    // Associated text is only defined together with report-all-keys.
    let with_text = all && kitty & REPORT_ASSOCIATED_TEXT != 0;
    let mods = mods_bits(shift, alt, ctrl, supr);
    let chord = ctrl || alt;
    match &ev.key {
        Key::Text(s) => {
            if s.is_empty() {
                return None;
            }
            let single = single_char(s);
            // AltGr composes text with ctrl+alt: the text is the event, not the chord —
            // unless the application asked for every key as an escape code.
            if ctrl && alt && !all {
                return None;
            }
            if !all && !chord {
                // Plain and shift-only text stay literal under plain disambiguation.
                return None;
            }
            let base = single.map(unshifted);
            // Without a single base key, only a text-reporting event is meaningful.
            let code = match base {
                Some(c) => c as u32,
                None if with_text => 0,
                None => return None,
            };
            // The shifted key sub-field (report-alternate-keys + shift, when it differs).
            let shifted = match (alt_keys, shift, single) {
                (true, true, Some(c)) if unshifted(c) != c => Some(c as u32),
                _ => None,
            };
            // Control chords never produce text (control codes are banned from the field).
            let text = if with_text && !ctrl {
                Some(s.as_str())
            } else {
                None
            };
            Some(csi_u(code, mods, shifted, None, text))
        }
        Key::Command(c) => {
            // macOS Cmd chords are app shortcuts; never leak them to the shell.
            if !ctrl {
                return None;
            }
            if !dis {
                return None;
            }
            Some(csi_u(unshifted(*c) as u32, mods, None, None, None))
        }
        Key::Enter if all => Some(csi_u(13, mods, None, None, None)),
        Key::Backspace if all || (dis && chord) => Some(csi_u(127, mods, None, None, None)),
        Key::Tab if all || (dis && chord) => Some(csi_u(9, mods, None, None, None)),
        Key::Escape if dis => Some(csi_u(27, mods, None, None, None)),
        Key::Up if dis => Some(csi_letter(b'A', mods)),
        Key::Down if dis => Some(csi_letter(b'B', mods)),
        Key::Right if dis => Some(csi_letter(b'C', mods)),
        Key::Left if dis => Some(csi_letter(b'D', mods)),
        Key::Home if dis => Some(csi_letter(b'H', mods)),
        Key::End if dis => Some(csi_letter(b'F', mods)),
        Key::PageUp if dis => Some(csi_tilde(5, mods)),
        Key::PageDown if dis => Some(csi_tilde(6, mods)),
        Key::Insert if dis => Some(csi_tilde(2, mods)),
        Key::Delete if dis => Some(csi_tilde(3, mods)),
        Key::Function(n) if dis => match n {
            1 => Some(csi_letter(b'P', mods)),
            2 => Some(csi_letter(b'Q', mods)),
            // F3 has no letter form (it would collide with the cursor position report).
            3 => Some(csi_tilde(13, mods)),
            4 => Some(csi_letter(b'S', mods)),
            5..=12 => Some(csi_tilde(F5_12_CODES[(n - 5) as usize], mods)),
            13..=24 => Some(csi_u(FUNCTION_BASE + u32::from(*n), mods, None, None, None)),
            _ => None,
        },
        _ => None,
    }
}

/// Legacy xterm encoding (also the fallback for keys the active flags leave unenhanced).
fn legacy_key(
    ev: &KeyEvent,
    ctrl: bool,
    alt: bool,
    shift: bool,
    supr: bool,
    app_cursor: bool,
) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(8);

    match &ev.key {
        Key::Text(s) => {
            if s.is_empty() {
                return None;
            }
            // AltGr on Windows/Linux types text with Ctrl+Alt held: send it literally, with no
            // Meta prefix (Alt was spent composing the character, not acting as Meta).
            if ctrl && alt && s.chars().any(|c| !c.is_control()) {
                out.extend_from_slice(s.as_bytes());
                return Some(out);
            }
            // Unknown Ctrl chords on text fall through and send the text literally only when no
            // control mapping exists (e.g. Ctrl+Shift+punctuation layouts).
            if ctrl && let Some(byte) = single_char(s).and_then(control_byte) {
                if alt {
                    out.push(ESC);
                }
                out.push(byte);
                return Some(out);
            }
            if alt {
                out.push(ESC);
            }
            out.extend_from_slice(s.as_bytes());
            Some(out)
        }
        Key::Command(c) => {
            if !ctrl {
                // macOS Cmd chords are app shortcuts; never leak them to the shell.
                return None;
            }
            if alt {
                out.push(ESC);
            }
            if let Some(byte) = control_byte(*c) {
                out.push(byte);
            } else if !c.is_control() {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
            Some(out)
        }
        Key::Enter => {
            if alt || shift {
                out.push(ESC);
            }
            out.push(b'\r');
            Some(out)
        }
        Key::Backspace => {
            if alt {
                out.push(ESC);
                out.push(0x7f);
            } else if ctrl {
                out.push(0x08);
            } else {
                out.push(0x7f);
            }
            Some(out)
        }
        Key::Tab => {
            if shift {
                out.extend_from_slice(b"\x1b[Z");
            } else {
                if alt {
                    out.push(ESC);
                }
                out.push(b'\t');
            }
            Some(out)
        }
        Key::Escape => {
            out.push(ESC);
            if alt {
                out.push(ESC);
            }
            Some(out)
        }
        Key::Up => Some(cursor_key(b'A', shift, alt, ctrl, app_cursor)),
        Key::Down => Some(cursor_key(b'B', shift, alt, ctrl, app_cursor)),
        Key::Right => Some(cursor_key(b'C', shift, alt, ctrl, app_cursor)),
        Key::Left => Some(cursor_key(b'D', shift, alt, ctrl, app_cursor)),
        Key::Home => Some(home_end(b'H', shift, alt, ctrl, app_cursor)),
        Key::End => Some(home_end(b'F', shift, alt, ctrl, app_cursor)),
        Key::PageUp => Some(tilde_key(5, shift, alt, ctrl)),
        Key::PageDown => Some(tilde_key(6, shift, alt, ctrl)),
        Key::Insert => Some(tilde_key(2, shift, alt, ctrl)),
        Key::Delete => Some(tilde_key(3, shift, alt, ctrl)),
        Key::Function(n @ 1..=4) => {
            let fin = b'P' + (n - 1);
            let m = mod_param(shift, alt, ctrl);
            if m > 1 {
                Some(format!("\x1b[1;{m}{}", fin as char).into_bytes())
            } else {
                Some(vec![ESC, b'O', fin])
            }
        }
        Key::Function(n @ 5..=12) => {
            Some(tilde_key(F5_12_CODES[(n - 5) as usize], shift, alt, ctrl))
        }
        Key::Function(n @ 13..=24) => {
            // F13+ have no legacy encoding: report them with kitty private-use codes
            // (57376–57387), which modern applications accept in legacy mode too.
            Some(csi_u(
                FUNCTION_BASE + u32::from(*n),
                mods_bits(shift, alt, ctrl, supr),
                None,
                None,
                None,
            ))
        }
        _ => None,
    }
}

/// Tilde codes for F5–F12 in both the legacy and kitty encodings.
const F5_12_CODES: [u8; 8] = [15, 17, 18, 19, 20, 21, 23, 24];
/// Kitty private-use code base for F-keys: F(n) = `FUNCTION_BASE + n` (F13 = 57376).
const FUNCTION_BASE: u32 = 57363;

/// The un-shifted version of a key character (ASCII letters lowercased; other layouts are
/// unknown to us, so the character stands in for its base key).
fn unshifted(c: char) -> char {
    if c.is_ascii_uppercase() {
        c.to_ascii_lowercase()
    } else {
        c
    }
}

/// `CSI key[:shifted[:base]] [; mods] [; text-codepoints] u` — kitty protocol form. Empty
/// fields are omitted; a text report without modifiers keeps an empty modifier field (`;;`).
fn csi_u(
    code: u32,
    mods: u8,
    shifted: Option<u32>,
    base: Option<u32>,
    text: Option<&str>,
) -> Vec<u8> {
    let mut s = String::with_capacity(16);
    s.push_str("\x1b[");
    s.push_str(&code.to_string());
    if shifted.is_some() || base.is_some() {
        if let Some(sh) = shifted {
            s.push(':');
            s.push_str(&sh.to_string());
        } else {
            s.push(':');
        }
        if let Some(b) = base {
            s.push(':');
            s.push_str(&b.to_string());
        }
    }
    if mods > 0 || text.is_some() {
        s.push(';');
        if mods > 0 {
            s.push_str(&(mods + 1).to_string());
        }
    }
    if let Some(t) = text {
        s.push(';');
        for (i, c) in t.chars().enumerate() {
            if i > 0 {
                s.push(':');
            }
            s.push_str(&(c as u32).to_string());
        }
    }
    s.push('u');
    s.into_bytes()
}

/// `CSI [1 ; mods] letter` — kitty extended form for arrows, Home/End and F1/F2/F4 (the
/// leading 1 is omitted without modifiers, as in the legacy encoding).
fn csi_letter(fin: u8, mods: u8) -> Vec<u8> {
    if mods > 0 {
        format!("\x1b[1;{}{}", mods + 1, fin as char).into_bytes()
    } else {
        format!("\x1b[{}", fin as char).into_bytes()
    }
}

/// `CSI code [; mods] ~` — kitty extended form for PageUp/PageDown, Insert/Delete, F3 and
/// F5–F12 (identical to the legacy tilde encoding, plus the super modifier bit).
fn csi_tilde(code: u8, mods: u8) -> Vec<u8> {
    if mods > 0 {
        format!("\x1b[{code};{}~", mods + 1).into_bytes()
    } else {
        format!("\x1b[{code}~").into_bytes()
    }
}

fn single_char(s: &str) -> Option<char> {
    let mut chars = s.chars();
    let c = chars.next()?;
    chars.next().is_none().then_some(c)
}

/// xterm control mapping for a single character.
pub fn control_byte(c: char) -> Option<u8> {
    match c {
        'a'..='z' => Some((c as u8) & 0x1f),
        'A'..='Z' => Some((c as u8) & 0x1f),
        '@' | ' ' | '2' => Some(0x00),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '7' | '/' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

/// xterm modifier parameter: 1 + Shift + 2*Alt + 4*Ctrl.
fn mod_param(shift: bool, alt: bool, ctrl: bool) -> u8 {
    1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl)
}

fn cursor_key(fin: u8, shift: bool, alt: bool, ctrl: bool, app_cursor: bool) -> Vec<u8> {
    let m = mod_param(shift, alt, ctrl);
    if m > 1 {
        format!("\x1b[1;{m}{}", fin as char).into_bytes()
    } else if app_cursor {
        vec![ESC, b'O', fin]
    } else {
        vec![ESC, b'[', fin]
    }
}

fn home_end(fin: u8, shift: bool, alt: bool, ctrl: bool, app_cursor: bool) -> Vec<u8> {
    let m = mod_param(shift, alt, ctrl);
    if m > 1 {
        format!("\x1b[1;{m}{}", fin as char).into_bytes()
    } else if app_cursor {
        vec![ESC, b'O', fin]
    } else {
        vec![ESC, b'[', fin]
    }
}

fn tilde_key(code: u8, shift: bool, alt: bool, ctrl: bool) -> Vec<u8> {
    let m = mod_param(shift, alt, ctrl);
    if m > 1 {
        format!("\x1b[{code};{m}~").into_bytes()
    } else {
        format!("\x1b[{code}~").into_bytes()
    }
}

/// Normalize pasted text for a PTY: CRLF/CR/LF → CR, control characters dropped. With bracketed paste, wrap in CSI 200~/201~.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let mut normalized = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                normalized.push('\r');
            }
            '\n' => normalized.push('\r'),
            c if crate::terminal::paste::is_unsafe(c) => {}
            _ => normalized.push(c),
        }
    }
    if bracketed {
        let mut out = Vec::with_capacity(normalized.len() + 12);
        out.extend_from_slice(b"\x1b[200~");
        out.extend_from_slice(normalized.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        normalized.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::kitty::REPORT_EVENT_TYPES;
    use rune::{Key, KeyEvent, Mods};

    fn ev(key: Key, mods: Mods) -> KeyEvent {
        KeyEvent { key, mods }
    }

    fn ctrl(c: char) -> KeyEvent {
        ev(
            Key::Command(c),
            Mods {
                cmd: true,
                ctrl: true,
                ..Mods::NONE
            },
        )
    }

    fn bytes(e: &KeyEvent, app_cursor: bool) -> Vec<u8> {
        encode_key(e, app_cursor, 0).expect("encoded")
    }

    #[test]
    fn plain_text_and_enter() {
        assert_eq!(bytes(&ev(Key::Text("hi".into()), Mods::NONE), false), b"hi");
        assert_eq!(bytes(&ev(Key::Enter, Mods::NONE), false), b"\r");
        assert_eq!(bytes(&ev(Key::Tab, Mods::NONE), false), b"\t");
        assert_eq!(bytes(&ev(Key::Backspace, Mods::NONE), false), b"\x7f");
        assert_eq!(bytes(&ev(Key::Escape, Mods::NONE), false), b"\x1b");
        assert_eq!(bytes(&ev(Key::Tab, Mods::SHIFT), false), b"\x1b[Z");
        assert_eq!(bytes(&ev(Key::Enter, Mods::SHIFT), false), b"\x1b\r");
    }

    #[test]
    fn ctrl_letters_and_punctuation() {
        assert_eq!(bytes(&ctrl('c'), false), vec![0x03]);
        assert_eq!(bytes(&ctrl('d'), false), vec![0x04]);
        assert_eq!(bytes(&ctrl('z'), false), vec![0x1a]);
        assert_eq!(bytes(&ctrl(' '), false), vec![0x00]);
        assert_eq!(bytes(&ctrl('['), false), vec![0x1b]);
        assert_eq!(bytes(&ctrl('?'), false), vec![0x7f]);
        // Ctrl+Shift+C still encodes as 0x03.
        let e = ev(
            Key::Command('c'),
            Mods {
                cmd: true,
                ctrl: true,
                shift: true,
                ..Mods::NONE
            },
        );
        assert_eq!(bytes(&e, false), vec![0x03]);
    }

    #[test]
    fn alt_prefixes_escape() {
        assert_eq!(
            bytes(&ev(Key::Text("b".into()), Mods::ALT), false),
            b"\x1bb"
        );
        assert_eq!(
            bytes(&ev(Key::Text("f".into()), Mods::ALT), false),
            b"\x1bf"
        );
        assert_eq!(bytes(&ev(Key::Backspace, Mods::ALT), false), b"\x1b\x7f");
        assert_eq!(bytes(&ev(Key::Escape, Mods::ALT), false), b"\x1b\x1b");
    }

    #[test]
    fn altgr_text_is_literal() {
        // Windows AltGr: Key::Text("@") with ctrl+alt.
        let e = ev(
            Key::Text("@".into()),
            Mods {
                ctrl: true,
                alt: true,
                cmd: true,
                ..Mods::NONE
            },
        );
        assert_eq!(bytes(&e, false), b"@");
        let e = ev(
            Key::Text("€".into()),
            Mods {
                ctrl: true,
                alt: true,
                cmd: true,
                ..Mods::NONE
            },
        );
        assert_eq!(bytes(&e, false), "€".as_bytes());
    }

    #[test]
    fn arrows_normal_and_application_cursor() {
        assert_eq!(bytes(&ev(Key::Up, Mods::NONE), false), b"\x1b[A");
        assert_eq!(bytes(&ev(Key::Up, Mods::NONE), true), b"\x1bOA");
        assert_eq!(bytes(&ev(Key::Left, Mods::NONE), true), b"\x1bOD");
        assert_eq!(bytes(&ev(Key::Right, Mods::CTRL), false), b"\x1b[1;5C");
        assert_eq!(
            bytes(
                &ev(
                    Key::Up,
                    Mods {
                        shift: true,
                        alt: true,
                        ctrl: true,
                        ..Mods::NONE
                    }
                ),
                false
            ),
            b"\x1b[1;8A"
        );
    }

    #[test]
    fn home_end_paging_and_function_keys() {
        assert_eq!(bytes(&ev(Key::Home, Mods::NONE), false), b"\x1b[H");
        assert_eq!(bytes(&ev(Key::Home, Mods::NONE), true), b"\x1bOH");
        assert_eq!(bytes(&ev(Key::End, Mods::NONE), true), b"\x1bOF");
        assert_eq!(bytes(&ev(Key::PageUp, Mods::NONE), false), b"\x1b[5~");
        assert_eq!(bytes(&ev(Key::PageDown, Mods::NONE), false), b"\x1b[6~");
        assert_eq!(bytes(&ev(Key::Delete, Mods::NONE), false), b"\x1b[3~");
        assert_eq!(bytes(&ev(Key::Insert, Mods::NONE), false), b"\x1b[2~");
        assert_eq!(bytes(&ev(Key::Delete, Mods::CTRL), false), b"\x1b[3;5~");
        assert_eq!(bytes(&ev(Key::Function(1), Mods::NONE), false), b"\x1bOP");
        assert_eq!(bytes(&ev(Key::Function(4), Mods::NONE), false), b"\x1bOS");
        assert_eq!(bytes(&ev(Key::Function(5), Mods::NONE), false), b"\x1b[15~");
        assert_eq!(
            bytes(&ev(Key::Function(12), Mods::NONE), false),
            b"\x1b[24~"
        );
        assert_eq!(
            bytes(&ev(Key::Function(5), Mods::CTRL), false),
            b"\x1b[15;5~"
        );
    }

    #[test]
    fn mac_cmd_chords_are_not_sent() {
        // On non-macOS `cmd` implies ctrl, so this test is only meaningful on macOS builds.
        if cfg!(target_os = "macos") {
            let e = ev(
                Key::Command('c'),
                Mods {
                    cmd: true,
                    logo: true,
                    ..Mods::NONE
                },
            );
            assert_eq!(encode_key(&e, false, 0), None);
        }
    }

    #[test]
    fn paste_normalizes_newlines_and_brackets() {
        assert_eq!(encode_paste("a\nb\r\nc", false), b"a\rb\rc");
        assert_eq!(encode_paste("x", true), b"\x1b[200~x\x1b[201~");
    }

    fn kb(key: Key, mods: Mods) -> KeyEvent {
        KeyEvent { key, mods }
    }

    fn ctrl_mods() -> Mods {
        Mods {
            cmd: true,
            ctrl: true,
            ..Mods::NONE
        }
    }

    /// Kitty protocol, plain disambiguation (flag 1): ambiguous text chords and Esc become
    /// `CSI u`; plain text, Enter, Tab and Backspace stay legacy so `reset` still works.
    #[test]
    fn kitty_disambiguate() {
        let d = DISAMBIGUATE;
        // ctrl+c is no longer 0x03 but its canonical escape form.
        assert_eq!(
            encode_key(&kb(Key::Command('c'), ctrl_mods()), false, d),
            Some(b"\x1b[99;5u".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Text("b".into()), Mods::ALT), false, d),
            Some(b"\x1b[98;3u".to_vec())
        );
        // ctrl+shift+i keeps the unshifted key code (spec: never the shifted version).
        assert_eq!(
            encode_key(
                &kb(
                    Key::Text("i".into()),
                    Mods {
                        shift: true,
                        ctrl: true,
                        cmd: true,
                        ..Mods::NONE
                    }
                ),
                false,
                d
            ),
            Some(b"\x1b[105;6u".to_vec())
        );
        // Esc disambiguates from a stray escape code.
        assert_eq!(
            encode_key(&kb(Key::Escape, Mods::NONE), false, d),
            Some(b"\x1b[27u".to_vec())
        );
        // Plain text, shifted text, Enter, Tab, Backspace stay legacy.
        assert_eq!(
            encode_key(&kb(Key::Text("hi".into()), Mods::NONE), false, d),
            Some(b"hi".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Text("A".into()), Mods::SHIFT), false, d),
            Some(b"A".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Enter, Mods::NONE), false, d),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Tab, Mods::NONE), false, d),
            Some(b"\t".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Backspace, Mods::NONE), false, d),
            Some(b"\x7f".to_vec())
        );
        // Modified Backspace/Tab disambiguate, too.
        assert_eq!(
            encode_key(&kb(Key::Backspace, Mods::ALT), false, d),
            Some(b"\x1b[127;3u".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Tab, ctrl_mods()), false, d),
            Some(b"\x1b[9;5u".to_vec())
        );
        // Arrows take the CSI 1 form (cursor-key mode no longer applies); F3 becomes 13~.
        assert_eq!(
            encode_key(&kb(Key::Up, Mods::NONE), true, d),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Left, ctrl_mods()), false, d),
            Some(b"\x1b[1;5D".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Function(1), Mods::NONE), false, d),
            Some(b"\x1b[P".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Function(3), Mods::NONE), false, d),
            Some(b"\x1b[13~".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Function(3), ctrl_mods()), false, d),
            Some(b"\x1b[13;5~".to_vec())
        );
        // AltGr text stays literal (the text is the event, not the chord).
        assert_eq!(
            encode_key(
                &kb(
                    Key::Text("@".into()),
                    Mods {
                        ctrl: true,
                        alt: true,
                        cmd: true,
                        ..Mods::NONE
                    }
                ),
                false,
                d
            ),
            Some(b"@".to_vec())
        );
    }

    /// Kitty protocol, report-all-keys (flag 8, implies disambiguation): every key takes its
    /// escape form; flag 16 additionally reports the text the key would have produced.
    #[test]
    fn kitty_report_all_keys_and_text() {
        let all = REPORT_ALL_KEYS;
        let all_text = REPORT_ALL_KEYS | REPORT_ASSOCIATED_TEXT;
        // Plain text becomes an escape code; with the text flag the text rides along.
        assert_eq!(
            encode_key(&kb(Key::Text("a".into()), Mods::NONE), false, all),
            Some(b"\x1b[97u".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Text("a".into()), Mods::NONE), false, all_text),
            Some(b"\x1b[97;;97u".to_vec())
        );
        // shift+a: modifier 2 (shift) and the shifted text as code point 65 (spec example).
        assert_eq!(
            encode_key(&kb(Key::Text("A".into()), Mods::SHIFT), false, all_text),
            Some(b"\x1b[97;2;65u".to_vec())
        );
        // Enter, Tab, Backspace and Escape all take their canonical forms.
        assert_eq!(
            encode_key(&kb(Key::Enter, Mods::NONE), false, all),
            Some(b"\x1b[13u".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Tab, Mods::SHIFT), false, all),
            Some(b"\x1b[9;2u".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Backspace, Mods::CTRL), false, all),
            Some(b"\x1b[127;5u".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Escape, Mods::NONE), false, all),
            Some(b"\x1b[27u".to_vec())
        );
        // With alternate keys (flag 4), shift+a reports the shifted key sub-field.
        let all_alt_text = all_text | REPORT_ALTERNATE_KEYS;
        assert_eq!(
            encode_key(&kb(Key::Text("A".into()), Mods::SHIFT), false, all_alt_text),
            Some(b"\x1b[97:65;2;65u".to_vec())
        );
        // Super (the Windows key) counts as modifier 8.
        assert_eq!(
            encode_key(
                &kb(
                    Key::Text("a".into()),
                    Mods {
                        logo: true,
                        ..Mods::NONE
                    }
                ),
                false,
                all
            ),
            Some(b"\x1b[97;9u".to_vec())
        );
    }

    /// Kitty protocol with only non-encoding flags (event types, alternate keys) leaves keys
    /// in legacy form; F13+ fall back to kitty private-use codes even in legacy mode.
    #[test]
    fn kitty_partial_flags_stay_legacy() {
        let other = REPORT_EVENT_TYPES | REPORT_ALTERNATE_KEYS;
        assert_eq!(
            encode_key(&kb(Key::Command('c'), ctrl_mods()), false, other),
            Some(vec![0x03])
        );
        assert_eq!(
            encode_key(&kb(Key::Escape, Mods::NONE), false, other),
            Some(b"\x1b".to_vec())
        );
        // F13 has no legacy encoding: kitty private-use code 57376 in every mode.
        assert_eq!(
            encode_key(&kb(Key::Function(13), Mods::NONE), false, 0),
            Some(b"\x1b[57376u".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Function(13), ctrl_mods()), false, 0),
            Some(b"\x1b[57376;5u".to_vec())
        );
        assert_eq!(
            encode_key(&kb(Key::Function(24), Mods::NONE), false, 0),
            Some(b"\x1b[57387u".to_vec())
        );
    }
}
