/// Halo patch: the longest OSC string. The clipboard takes 1 MiB.
const OSC_MAX: usize = 2 << 20;
const ESC: u8 = 0x1b;
const ENDS_OSC: [u8; 4] = [ESC, 0x07, 0x18, 0x1a];

/// Halo patch: where the output is, as far as OSC strings go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Osc {
    Outside,
    /// After an escape, which may start one.
    Escaped,
    /// In one, with this many bytes of it at most.
    Inside(usize),
    /// In one that was too long.
    Dropped,
}

impl Osc {
    fn after(self, bytes: &[u8]) -> Self {
        let (state, rest) = match memchr::memrchr(ESC, bytes) {
            Some(i) => (Self::Escaped, &bytes[i + 1..]),
            None => (self, bytes),
        };
        let (len, rest) = match state {
            Self::Outside | Self::Dropped => return state,
            Self::Inside(len) => (len, rest),
            // Control characters don't end an escape sequence.
            Self::Escaped => match rest.iter().position(|b| *b >= 0x20 && *b != 0x7f) {
                None if rest.contains(&0x18) || rest.contains(&0x1a) => {
                    return Self::Outside;
                }
                None => return Self::Escaped,
                Some(i) if rest[i] == b']' => (0, &rest[i + 1..]),
                Some(_) => return Self::Outside,
            },
        };
        if memchr::memchr3(0x07, 0x18, 0x1a, rest).is_some() {
            Self::Outside
        } else {
            Self::Inside(len + rest.len())
        }
    }
}

/// A parser for terminal output which produces an in-memory representation of
/// the terminal contents.
pub struct Parser<CB: crate::Callbacks = ()> {
    parser: vte::Parser,
    /// Halo patch: how far into an OSC string the output is.
    osc: Osc,
    screen: crate::screen::WrappedScreen<CB>,
}

impl Parser {
    /// The default number of rows used when creating a parser with
    /// [`Parser::default`].
    ///
    /// The value of this constant is 24.
    // `unwrap` is not `const` in this crate's MSRV.
    pub const DEFAULT_ROWS: core::num::NonZeroU16 =
        match core::num::NonZeroU16::new(24) {
            Some(n) => n,
            None => unreachable!(),
        };

    /// The default number of columns used when creating a parser with
    /// [`Parser::default`].
    ///
    /// The value of this constant is 80.
    pub const DEFAULT_COLS: core::num::NonZeroU16 =
        match core::num::NonZeroU16::new(80) {
            Some(n) => n,
            None => unreachable!(),
        };

    /// Creates a new terminal parser of the given size and with the given
    /// amount of scrollback.
    #[must_use]
    pub fn new(
        rows: core::num::NonZeroU16,
        cols: core::num::NonZeroU16,
        scrollback_capacity: usize,
    ) -> Self {
        Self::new_with_callbacks(rows, cols, scrollback_capacity, ())
    }
}

impl<CB: crate::Callbacks> Parser<CB> {
    /// Creates a new terminal parser of the given size and with the given
    /// amount of scrollback. Terminal events will be reported via method
    /// calls on the provided [`Callbacks`](crate::Callbacks) implementation.
    pub fn new_with_callbacks(
        rows: core::num::NonZeroU16,
        cols: core::num::NonZeroU16,
        scrollback_capacity: usize,
        callbacks: CB,
    ) -> Self {
        let screen = crate::screen::Screen::new(
            crate::grid::Size { rows, cols },
            scrollback_capacity,
        );
        Self {
            parser: vte::Parser::new(),
            osc: Osc::Outside,
            screen: crate::screen::WrappedScreen { screen, callbacks },
        }
    }

    /// Processes the contents of the given byte string, and updates the
    /// in-memory terminal state.
    ///
    /// Halo patch: an OSC string is kept whole until it ends, so one that
    /// never does is dropped once it is longer than [`OSC_MAX`].
    pub fn process(&mut self, mut bytes: &[u8]) {
        if matches!(self.osc, Osc::Dropped) {
            let Some(end) = bytes.iter().position(|b| ENDS_OSC.contains(b))
            else {
                return;
            };
            // An escape starts the next sequence as well.
            bytes = &bytes[end + usize::from(bytes[end] != ESC)..];
            self.osc = Osc::Outside;
        }
        self.parser.advance(&mut self.screen, bytes);
        self.osc = self.osc.after(bytes);
        if matches!(self.osc, Osc::Inside(len) if len > OSC_MAX) {
            self.parser = vte::Parser::new();
            self.osc = Osc::Dropped;
        }
    }

    /// Resizes the terminal.
    ///
    /// When the screen height is decreased, this function does the following:
    ///
    /// * If the cursor is not at the bottom of the screen, rows from the
    ///   bottom are discarded until the cursor is at the bottom (or until the
    ///   desired height is reached, whichever is earlier).
    /// * If the screen is still too tall after that, rows from the top of the
    ///   screen are pushed into scrollback. If this would cause scrollback to
    ///   exceed the maximum size, rows from the top of scrollback are
    ///   discarded, and the [`on_scroll`] callback is called for each of them.
    ///
    /// When the screen height is increased, this function does the following:
    ///
    /// * Rows from the bottom of scrollback are pushed to the top of the
    ///   screen and removed from scrollback, until the desired height is
    ///   reached.[^1]
    /// * If, after pushing all scrollback to the top, the screen is still too
    ///   short, blank rows are added to the bottom of the screen until the
    ///   desired height is reached.
    ///
    /// When the screen width is changed, each row is naively truncated or
    /// extended with blank cells as necessary. This does not match the
    /// behavior of most terminals and may be changed in a future
    /// SemVer-incompatible version.
    ///
    /// [^1]: The parser tracks how many rows of scrollback there *would* be if
    /// the scrollback capacity were unbounded. For the purposes of determining
    /// how many rows should be pushed to the top vs. the bottom, this
    /// *theoretical scrollback length* is used rather than the actual length
    /// of the scrollback buffer, which is capped at `scrollback_capacity`.
    /// Assuming a sufficiently large change in height, once the real
    /// scrollback buffer has been emptied, blank rows will continue to be
    /// pushed to the top of the screen until the theoretical scrollback length
    /// is reached, and only then will blank rows be added to the bottom until
    /// the desired height is reached. This behavior is intended to more
    /// closely match the behavior of a real terminal emulator that this parser
    /// might be mirroring.
    ///
    /// [`on_scroll`]: crate::Callbacks::on_scroll
    pub fn set_size(
        &mut self,
        rows: core::num::NonZeroU16,
        cols: core::num::NonZeroU16,
    ) {
        self.screen.set_size_with_cb(rows, cols);
    }

    /// Returns a reference to a [`Screen`](crate::Screen) object containing
    /// the terminal state.
    #[must_use]
    pub fn screen(&self) -> &crate::Screen {
        &self.screen.screen
    }

    /// Returns a mutable reference to a [`Screen`](crate::Screen) object
    /// containing the terminal state.
    #[must_use]
    pub fn screen_mut(&mut self) -> &mut crate::Screen {
        &mut self.screen.screen
    }

    /// Returns a reference to the [`Callbacks`](crate::Callbacks) state object
    /// passed into the constructor.
    pub fn callbacks(&self) -> &CB {
        &self.screen.callbacks
    }

    /// Returns a mutable reference to the [`Callbacks`](crate::Callbacks)
    /// state object passed into the constructor.
    pub fn callbacks_mut(&mut self) -> &mut CB {
        &mut self.screen.callbacks
    }

    /// Returns mutable references to both the [screen](Self::screen_mut) and
    /// [callbacks](Self::callbacks_mut).
    pub fn screen_and_callbacks_mut(
        &mut self,
    ) -> (&mut crate::Screen, &mut CB) {
        (&mut self.screen.screen, &mut self.screen.callbacks)
    }
}

impl Default for Parser {
    /// Returns a parser with dimensions 80x24 and no scrollback.
    fn default() -> Self {
        Self::new(Self::DEFAULT_ROWS, Self::DEFAULT_COLS, 0)
    }
}

#[cfg(feature = "std")]
impl std::io::Write for Parser {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.process(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(feature = "embedded-io")]
impl embedded_io::ErrorType for Parser {
    type Error = core::convert::Infallible;
}

#[cfg(feature = "embedded-io")]
impl embedded_io::Write for Parser {
    fn write(
        &mut self,
        buf: &[u8],
    ) -> core::result::Result<usize, Self::Error> {
        self.process(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> core::result::Result<(), Self::Error> {
        Ok(())
    }
}

#[cfg(feature = "embedded-io")]
impl embedded_io::WriteReady for Parser {
    fn write_ready(&mut self) -> core::result::Result<bool, Self::Error> {
        Ok(true)
    }
}

#[cfg(test)]
mod halo_tests {
    use super::*;

    fn n(n: u16) -> core::num::NonZeroU16 {
        core::num::NonZeroU16::new(n).unwrap()
    }

    fn parser() -> Parser {
        Parser::new(n(4), n(20), 10)
    }

    #[test]
    fn an_osc_string_that_never_ends_is_dropped() {
        for start in [&b"\x1b]0;"[..], b"\x1b\x01]52;c;", b"text\x1b]"] {
            let mut p = parser();
            for part in start.chunks(1) {
                p.process(part);
            }
            let part = [b'x'; 1 << 16];
            for _ in 0..64 {
                p.process(&part);
            }
            assert_eq!(p.osc, Osc::Dropped, "{start:?}");
            p.process(b"still in it\x07shown");
            assert_eq!(p.osc, Osc::Outside);
            assert!(p.screen().contents().ends_with("shown"));
            assert!(!p.screen().contents().contains("still"));
        }
    }

    #[test]
    fn long_text_and_strings_that_end_are_left_alone() {
        let mut p = parser();
        p.process(b"\x1b[1m");
        for _ in 0..64 {
            p.process(&[b'x'; 1 << 16]);
        }
        assert_eq!(p.osc, Osc::Outside);
        p.process(b"\x1b]0;a\x07\x1b]0;b\x1b\\\x1b]0;c\x18");
        assert_eq!(p.osc, Osc::Outside);
        p.process(b"\x1b]0;half");
        assert_eq!(p.osc, Osc::Inside(6));
        p.process(b"\x1b[31mred");
        assert_eq!(p.osc, Osc::Outside);
    }

    #[test]
    fn a_character_is_repeated_for_a_screen_at_most() {
        let mut p = parser();
        p.process(b"x\x1b[65535b");
        // A screen of 80, and what was there.
        assert!(p.screen().scrollback_len() <= 1);
    }

    #[test]
    fn what_a_program_switched_on_can_be_switched_off() {
        let mut p = parser();
        p.process(b"\x1b[?2004h\x1b[?1003h\x1b[?1006h\x1b[?1h\x1b=");
        assert!(p.screen().bracketed_paste());
        p.screen_mut().forget_modes();
        let screen = p.screen();
        assert!(!screen.bracketed_paste() && !screen.application_cursor());
        assert!(!screen.application_keypad());
        assert_eq!(
            screen.mouse_protocol_mode(),
            crate::MouseProtocolMode::None
        );
    }

    #[test]
    fn wide_characters_are_whole_or_gone() {
        for (rows, cols, text, to) in [
            // Made wide in the last column of the last row, which scrolls.
            (2, 3, "2026h\u{2764}\x1bD\u{fe0f}", (5, 5)),
            (3, 6, "\u{2764}\x1b[3f\x1b[6b\u{fe0f}", (3, 6)),
            // Wrapped again for a single column, and widened in one.
            (5, 5, "\u{65e5}\u{65e5}", (5, 1)),
            (2, 1, "\u{2764}\u{fe0f}a", (2, 1)),
            // Pushed over the edge, and cut in half.
            (2, 4, "ab\u{65e5}\x1b[H\x1b[@", (2, 4)),
            (2, 4, "a\u{65e5}\x1b[1;3H\x1b[2@b", (2, 4)),
            (2, 4, "\u{65e5}\u{65e5}\x1b[1;2H\x1b[P\x1b[1;4Hx", (2, 4)),
        ] {
            let mut p = Parser::new(n(rows), n(cols), 5);
            p.process(text.as_bytes());
            p.screen_mut().set_size(n(to.0), n(to.1));
            for row in 0..to.0 {
                for col in 0..to.1 {
                    let cell = |col| p.screen().cell(row, col);
                    assert_eq!(
                        cell(col).is_some_and(crate::Cell::is_wide),
                        cell(col + 1)
                            .is_some_and(crate::Cell::is_wide_continuation),
                        "{text:?} {row}:{col}"
                    );
                }
            }
        }
    }
}
