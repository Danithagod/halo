//! Kitty keyboard protocol state (pure logic).
//!
//! Applications progressively enhance key reporting by pushing flag sets onto a stack
//! (`CSI > flags u`), popping (`CSI < count u`), setting (`CSI = flags ; mode u`) or querying
//! (`CSI ? u`, answered with `CSI ? flags u`). The active enhancement flags are the top of the
//! stack, or legacy mode (0) when the stack is empty. The main and alternate screens keep
//! independent stacks so an editor can enhance keys on the alternate screen without disturbing
//! the shell behind it.

/// Fix ambiguous legacy encodings: Esc, alt/ctrl/ctrl+alt/shift+alt text chords and keypad
/// keys are reported as `CSI u` sequences.
pub const DISAMBIGUATE: u8 = 0b0000_0001;
/// Report key repeat and release events in addition to presses. Halo only delivers key
/// presses, so this flag is tracked and echoed in queries but does not change the encoding.
#[allow(dead_code)]
pub const REPORT_EVENT_TYPES: u8 = 0b0000_0010;
/// Report shifted and base-layout keys alongside the primary key code.
pub const REPORT_ALTERNATE_KEYS: u8 = 0b0000_0100;
/// Report all keys — including text-producing ones — as `CSI u` escape codes.
pub const REPORT_ALL_KEYS: u8 = 0b0000_1000;
/// With `REPORT_ALL_KEYS`, append the text a key would have produced as code points.
pub const REPORT_ASSOCIATED_TEXT: u8 = 0b0001_0000;

/// Maximum entries kept per screen stack; a push onto a full stack evicts the oldest.
const STACK_CAP: usize = 16;

#[derive(Default)]
pub struct KittyKeyboard {
    main: Vec<u8>,
    alt: Vec<u8>,
}

impl KittyKeyboard {
    fn stack(&self, alt_screen: bool) -> &Vec<u8> {
        if alt_screen { &self.alt } else { &self.main }
    }

    fn stack_mut(&mut self, alt_screen: bool) -> &mut Vec<u8> {
        if alt_screen {
            &mut self.alt
        } else {
            &mut self.main
        }
    }

    /// `CSI > flags u` — push a new enhancement level onto the screen's stack.
    pub fn push(&mut self, flags: u8, alt_screen: bool) {
        let stack = self.stack_mut(alt_screen);
        stack.push(flags);
        if stack.len() > STACK_CAP {
            stack.remove(0);
        }
    }

    /// `CSI < count u` — pop `count` levels (default 1). Emptying the stack resets to legacy.
    pub fn pop(&mut self, count: u16, alt_screen: bool) {
        let stack = self.stack_mut(alt_screen);
        let keep = stack.len().saturating_sub(count as usize);
        stack.truncate(keep);
    }

    /// `CSI = flags ; mode u` — apply `flags` to the current level. Mode 1 (default) replaces,
    /// 2 sets the given bits, 3 clears the given bits. A set on an empty stack starts a level.
    pub fn set(&mut self, flags: u8, mode: u8, alt_screen: bool) {
        let stack = self.stack_mut(alt_screen);
        let applied = match stack.last_mut() {
            Some(top) => {
                *top = apply(*top, flags, mode);
                *top
            }
            None => flags,
        };
        if stack.is_empty() {
            stack.push(applied);
        }
    }

    /// What is on the main and the alternate screen's stack.
    pub fn stacks(&self) -> (&[u8], &[u8]) {
        (&self.main, &self.alt)
    }

    pub fn set_stacks(&mut self, main: Vec<u8>, alt: Vec<u8>) {
        (self.main, self.alt) = (main, alt);
        self.main.truncate(STACK_CAP);
        self.alt.truncate(STACK_CAP);
    }

    /// Active enhancement flags for the screen (top of stack, or 0 = legacy mode).
    pub fn flags(&self, alt_screen: bool) -> u8 {
        self.stack(alt_screen).last().copied().unwrap_or(0)
    }

    /// `CSI ? u` response: the active flags as `CSI ? flags u`.
    pub fn query(&self, alt_screen: bool) -> Vec<u8> {
        format!("\x1b[?{}u", self.flags(alt_screen)).into_bytes()
    }
}

fn apply(current: u8, flags: u8, mode: u8) -> u8 {
    match mode {
        2 => current | flags,
        3 => current & !flags,
        _ => flags,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_pop_and_legacy_default() {
        let mut k = KittyKeyboard::default();
        assert_eq!(k.flags(false), 0); // legacy by default
        k.push(DISAMBIGUATE, false);
        assert_eq!(k.flags(false), DISAMBIGUATE);
        k.push(REPORT_ALL_KEYS, false);
        assert_eq!(k.flags(false), REPORT_ALL_KEYS);
        k.pop(1, false);
        assert_eq!(k.flags(false), DISAMBIGUATE);
        // Emptying the stack resets all flags.
        k.pop(5, false);
        assert_eq!(k.flags(false), 0);
        // Popping an already-empty stack is a no-op.
        k.pop(1, false);
        assert_eq!(k.flags(false), 0);
    }

    #[test]
    fn set_modes_replace_or_and_clear() {
        let mut k = KittyKeyboard::default();
        // A set on an empty stack starts a level.
        k.set(DISAMBIGUATE, 1, false);
        assert_eq!(k.flags(false), DISAMBIGUATE);
        // Mode 2 (set bits): add REPORT_ALL_KEYS.
        k.set(REPORT_ALL_KEYS, 2, false);
        assert_eq!(k.flags(false), DISAMBIGUATE | REPORT_ALL_KEYS);
        // Mode 3 (clear bits): remove REPORT_ALL_KEYS again.
        k.set(REPORT_ALL_KEYS, 3, false);
        assert_eq!(k.flags(false), DISAMBIGUATE);
        // Mode 1 (default): replace wholesale.
        k.set(REPORT_EVENT_TYPES, 1, false);
        assert_eq!(k.flags(false), REPORT_EVENT_TYPES);
        // A set survives a pop of the level it started (push-on-empty).
        k.pop(1, false);
        assert_eq!(k.flags(false), 0);
    }

    #[test]
    fn main_and_alt_screens_have_independent_stacks() {
        let mut k = KittyKeyboard::default();
        k.push(DISAMBIGUATE, false);
        assert_eq!(k.flags(false), DISAMBIGUATE);
        assert_eq!(k.flags(true), 0); // alt screen untouched
        k.push(REPORT_ALL_KEYS | REPORT_ASSOCIATED_TEXT, true);
        assert_eq!(k.flags(true), REPORT_ALL_KEYS | REPORT_ASSOCIATED_TEXT);
        assert_eq!(k.flags(false), DISAMBIGUATE);
        // Popping the alt screen does not disturb the main screen.
        k.pop(1, true);
        assert_eq!(k.flags(true), 0);
        assert_eq!(k.flags(false), DISAMBIGUATE);
    }

    #[test]
    fn full_stack_evicts_oldest() {
        let mut k = KittyKeyboard::default();
        for i in 1..=STACK_CAP + 3 {
            k.push(i as u8, false);
        }
        assert_eq!(k.stack(false).len(), STACK_CAP);
        // The oldest entries (1..=3) were evicted; the top is the newest push.
        assert_eq!(k.flags(false), (STACK_CAP + 3) as u8);
        assert_eq!(k.stack(false)[0], 4);
    }

    #[test]
    fn query_reports_active_flags() {
        let mut k = KittyKeyboard::default();
        assert_eq!(k.query(false), b"\x1b[?0u");
        k.push(0b1111, false);
        assert_eq!(k.query(false), b"\x1b[?15u");
        k.pop(1, false);
        assert_eq!(k.query(false), b"\x1b[?0u");
    }

    /// What the pane has written back to the application since the last call.
    fn take_written(shared: &crate::terminal::pty::PaneShared) -> Vec<u8> {
        let written = shared.written();
        shared.clear_written();
        written
    }

    #[test]
    fn parser_captures_push_query_set_and_pop() {
        use crate::terminal::pty::PaneShared;
        let shared = PaneShared::mock(8, 20);
        // Query before any enhancement.
        shared.feed(b"\x1b[?u");
        assert_eq!(take_written(&shared), b"\x1b[?0u");
        assert!(shared.written().is_empty());
        // Push disambiguate (CSI > 1 u).
        shared.feed(b"\x1b[>1u");
        shared.feed(b"\x1b[?u");
        assert_eq!(take_written(&shared), b"\x1b[?1u");
        // Push a second level (report all keys), then set: mode 2 adds REPORT_EVENT_TYPES
        // to the top level only.
        shared.feed(b"\x1b[>8u");
        shared.feed(b"\x1b[=2;2u");
        shared.feed(b"\x1b[?u");
        assert_eq!(take_written(&shared), b"\x1b[?10u");
        // Pop (default count 1) restores the level below.
        shared.feed(b"\x1b[<u");
        shared.feed(b"\x1b[?u");
        assert_eq!(take_written(&shared), b"\x1b[?1u");
    }

    #[test]
    fn parser_keeps_alt_screen_stack_separate() {
        use crate::terminal::pty::PaneShared;
        let shared = PaneShared::mock(8, 20);
        shared.feed(b"\x1b[>15u"); // main screen: all enhancements
        // Enter the alternate screen, then push a different level there.
        shared.feed(b"\x1b[?1049h");
        shared.feed(b"\x1b[>1u");
        shared.feed(b"\x1b[?u");
        assert_eq!(take_written(&shared), b"\x1b[?1u");
        // Back on the main screen the original level is intact.
        shared.feed(b"\x1b[?1049l");
        shared.feed(b"\x1b[?u");
        assert_eq!(take_written(&shared), b"\x1b[?15u");
    }
}
