//! OSC 52 clipboard writes from applications: `ESC ] 52 ; <selection> ; <base64> BEL`.
//!
//! The PTY reader thread's parser callback captures the decoded text on the pane's callbacks;
//! `poll` picks it up on the UI thread and writes it to the system clipboard (`Tx::copy`).
//! Clipboard *queries* (`?`) and oversized payloads are ignored.

/// Maximum base64 payload accepted from OSC 52 (1 MiB of encoded data).
const MAX_B64: usize = 1 << 20;

/// Strict base64 decoder (standard alphabet, `=` padding optional, ASCII whitespace ignored).
pub fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for &b in input {
        if matches!(b, b'=' | b'\r' | b'\n' | b' ' | b'\t') {
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

/// Decode an OSC 52 write. `ty` is the selection: empty, `c` (clipboard) or `p` (primary) all
/// land in Halo's single clipboard; other selections are ignored. A `?` payload is a query,
/// not a write. Non-UTF-8, empty and oversized payloads yield `None`.
pub fn decode_osc52(ty: &[u8], data: &[u8]) -> Option<String> {
    let ty = std::str::from_utf8(ty).ok()?;
    if !matches!(ty, "" | "c" | "p" | "cp") {
        return None;
    }
    if data == b"?" || data.len() > MAX_B64 {
        return None;
    }
    let bytes = decode_base64(data)?;
    let text = String::from_utf8(bytes).ok()?;
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::pty::PaneShared;

    #[test]
    fn base64_decodes_padded_unpadded_and_rejects_garbage() {
        assert_eq!(decode_base64(b"aGVsbG8="), Some(b"hello".to_vec()));
        assert_eq!(decode_base64(b"aGVsbG8"), Some(b"hello".to_vec()));
        assert_eq!(decode_base64(b""), Some(Vec::new()));
        assert_eq!(decode_base64(b"5pel5pys"), Some("日本".as_bytes().to_vec()));
        // Whitespace/newlines from wrapped payloads are tolerated.
        assert_eq!(decode_base64(b"aGVs\r\nbG8="), Some(b"hello".to_vec()));
        assert_eq!(decode_base64(b"not*base64"), None);
    }

    #[test]
    fn osc52_selection_gating_query_and_limits() {
        assert_eq!(decode_osc52(b"c", b"aGVsbG8="), Some("hello".to_string()));
        assert_eq!(decode_osc52(b"", b"aGVsbG8="), Some("hello".to_string()));
        assert_eq!(decode_osc52(b"p", b"aGVsbG8="), Some("hello".to_string()));
        // Clipboard queries are not writes.
        assert_eq!(decode_osc52(b"c", b"?"), None);
        // Unknown selections are ignored.
        assert_eq!(decode_osc52(b"x", b"aGVsbG8="), None);
        // Invalid UTF-8 payload is dropped.
        assert_eq!(decode_osc52(b"c", b"/w=="), None);
        assert_eq!(decode_osc52(b"c", b""), None);
        // Oversized payloads are ignored.
        let huge = vec![b'A'; MAX_B64 + 4];
        assert_eq!(decode_osc52(b"c", &huge), None);
    }

    #[test]
    fn pane_callbacks_capture_osc52_from_the_parser() {
        let shared = PaneShared::mock(4, 20);
        shared.feed(b"\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(shared.take_clipboard().as_deref(), Some("hello"));
        // Taken once.
        assert_eq!(shared.take_clipboard(), None);
        // Non-text selection and queries are ignored.
        shared.feed(b"\x1b]52;x;aGVsbG8=\x07\x1b]52;c;?\x07");
        assert_eq!(shared.take_clipboard(), None);
        // A later write is captured.
        shared.feed(b"\x1b]52;c;5pel5pys\x1b\\");
        assert_eq!(shared.take_clipboard().as_deref(), Some("日本"));
    }
}
