//! Numbers that nobody else can guess.

use std::fmt;
use std::io;

/// 32 bytes from the system's random numbers, as text. It never gets into a message by accident,
/// and comparing it doesn't tell how much was right.
#[derive(Clone)]
pub struct Secret(Box<str>);

/// The length of one as text.
const LEN: usize = 64;

impl Secret {
    pub fn new() -> io::Result<Self> {
        use fmt::Write as _;
        let mut text = String::with_capacity(LEN);
        for byte in guard::random()? {
            let _ = write!(text, "{byte:02x}");
        }
        Ok(Self(text.into()))
    }

    /// One that was written down with [`Self::text`]. Nothing else is taken for one.
    pub fn read(text: &str) -> Option<Self> {
        let fits = text.len() == LEN && text.bytes().all(|b| b.is_ascii_hexdigit());
        fits.then(|| Self(text.into()))
    }

    pub fn text(&self) -> &str {
        &self.0
    }

    /// For the two ends of a connection, which each show the other one half.
    pub fn halves(&self) -> (&str, &str) {
        self.0.split_at(LEN / 2)
    }

    pub fn is(&self, text: &[u8]) -> bool {
        same(self.0.as_bytes(), text)
    }
}

/// Compare without telling, by the time it takes, how much was right.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

impl PartialEq for Secret {
    fn eq(&self, other: &Self) -> bool {
        self.is(other.0.as_bytes())
    }
}

impl Eq for Secret {}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_differ_and_stay_secret() {
        let (a, b) = (Secret::new().unwrap(), Secret::new().unwrap());
        assert!(a != b && a == a.clone());
        assert!(a.is(a.text().as_bytes()) && !a.is(b.text().as_bytes()) && !a.is(b""));
        assert_eq!(Secret::read(a.text()), Some(a.clone()));
        assert_eq!(a.halves().0.len(), a.halves().1.len());
        assert!(!format!("{a:?}").contains(a.halves().0));
        for bad in ["", "abc", &"g".repeat(LEN), &"a".repeat(LEN / 2)] {
            assert_eq!(Secret::read(bad), None, "{bad}");
        }
    }
}
