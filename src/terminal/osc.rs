//! Shell-integration and hyperlink OSC parsing: OSC 7 (working directory), OSC 8 (explicit
//! hyperlinks) and OSC 133 (prompt / command marks), captured through vt100's
//! `unhandled_osc` callback since it does not model them itself.
//!
//! All functions are pure byte-slice parsers so they can be unit-tested without a screen.

use crate::block::paths::is_remote;

/// One explicit OSC 8 hyperlink span on the primary screen, by absolute line
/// (0 = oldest scrollback line, `scrollback_len()` = first live row).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Osc8Span {
    pub line: usize,
    /// Inclusive start column.
    pub col: u16,
    /// Number of columns the link covers.
    pub len: u16,
    pub url: String,
    /// What it was put on. Once that is overwritten or erased, the link is gone.
    pub text: String,
}

/// The longest address of a link and folder that are taken, in bytes, and command, in characters.
/// Longer ones aren't meant for anybody to read.
pub const URL_MAX: usize = 8 << 10;
const FOLDER_MAX: usize = 4 << 10;
pub const COMMAND_MAX: usize = 2000;

/// Take the shell's key ([`crate::terminal::integration`]) out of a report. It is in front of
/// everything that can hold text from elsewhere, at `at`.
pub fn take_key<'a>(params: &[&'a [u8]], at: usize) -> (Option<&'a [u8]>, Vec<&'a [u8]>) {
    let mut params = params.to_vec();
    let key = params.get(at).and_then(|p| p.strip_prefix(b"halo="));
    if key.is_some() {
        params.remove(at);
    }
    (key, params)
}

/// What an `OSC 8 ; params ; uri` sequence asks Halo to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Osc8Action {
    /// Start attributing following cells to this URL.
    Open(String),
    /// Close the currently open link.
    Close,
    /// Not a usable hyperlink (unknown form or scheme Halo can't open).
    Ignore,
}

/// Parse an OSC 8 dispatch. Only `http://`, `https://` and `mailto:` URIs are accepted —
/// the schemes Rune's `Tx::open_url` can open. `OSC 8 ; ; ST` (empty URI) closes the link.
pub fn osc8(params: &[&[u8]]) -> Osc8Action {
    if params.first().copied() != Some(b"8".as_slice()) {
        return Osc8Action::Ignore;
    }
    // `OSC 8 ; id=… ; URI` — the id/params field is ignored; the URI is the third field.
    // An address may have semicolons of its own.
    let Some(uri) = params.get(2..).filter(|p| !p.is_empty()) else {
        return Osc8Action::Ignore;
    };
    let uri = uri.join(&b';');
    if uri.is_empty() {
        return Osc8Action::Close;
    }
    if uri.len() > URL_MAX {
        return Osc8Action::Ignore;
    }
    match String::from_utf8(uri).ok() {
        Some(uri)
            if uri.starts_with("http://")
                || uri.starts_with("https://")
                || uri.starts_with("mailto:") =>
        {
            Osc8Action::Open(uri)
        }
        _ => Osc8Action::Ignore,
    }
}

/// OSC 133 shell-integration marks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellMark {
    /// `133;A` — the start of a prompt (a scroll-to-prompt target).
    PromptStart,
    /// `133;B` — the prompt ended; what follows is typed.
    InputStart,
    /// `133;C` — command execution started, with the command text when the shell sent one.
    CommandRun(Option<String>),
    /// The same from Halo's own bash script, when the text may be an older command's.
    CommandMaybe(String),
    /// `133;D` — the command finished, with its exit status when the shell sent one.
    CommandDone(Option<i32>),
}

/// Parse an OSC 133 dispatch. The command text comes percent-encoded as `cmdline_url=…`, as in
/// kitty, or as it is.
pub fn osc133(params: &[&[u8]]) -> Option<ShellMark> {
    if params.first().copied() != Some(b"133".as_slice()) {
        return None;
    }
    match params.get(1).copied() {
        Some(b"A") => Some(ShellMark::PromptStart),
        Some(b"B") => Some(ShellMark::InputStart),
        Some(b"C") => {
            let text = joined(&params[2..]);
            if let Some(url) = text.strip_prefix("maybe_url=") {
                return Some(ShellMark::CommandMaybe(command(&percent_decode(url))));
            }
            let text = match text.strip_prefix("cmdline_url=") {
                Some(url) => percent_decode(url),
                None if text.starts_with("aid=") || text.starts_with("cl=") => String::new(),
                None => text,
            };
            let text = command(&text);
            Some(ShellMark::CommandRun((!text.is_empty()).then_some(text)))
        }
        Some(b"D") => {
            let status = params.get(2).and_then(|&p| std::str::from_utf8(p).ok());
            Some(ShellMark::CommandDone(status.and_then(|s| {
                // Windows reports crashes as unsigned numbers.
                s.parse()
                    .ok()
                    .or_else(|| s.parse::<u32>().ok().map(|n| n as i32))
            })))
        }
        _ => None,
    }
}

fn command(text: &str) -> String {
    text.trim().chars().take(COMMAND_MAX).collect()
}

/// The folder in an OSC 7 or OSC 9;9 report, if it is one to go to. Halo looks into it on its own,
/// so one on another computer has to come from the `shell` itself: looking there gives that
/// computer the user's name and a chance at their password, and can take long. The shell of a Linux
/// system (`linux`) isn't set up by Halo and may name the folders of that system.
pub fn folder(params: &[&[u8]], shell: bool, linux: bool) -> Option<String> {
    let folder = match params {
        [b"7", uri, ..] => cwd_from_file_uri(std::str::from_utf8(uri).ok()?)?,
        [b"9", b"9", path @ ..] => joined(path).trim_matches('"').to_string(),
        _ => return None,
    };
    let fits = (1..=FOLDER_MAX).contains(&folder.len()) && !folder.contains(char::is_control);
    (fits && (shell || !is_remote(&folder) || (linux && is_wsl(&folder)))).then_some(folder)
}

/// Windows shows the files of its Linux systems as if they were on another computer.
fn is_wsl(folder: &str) -> bool {
    let folder = folder.replace('\\', "/").to_ascii_lowercase();
    folder.starts_with("//wsl.localhost/") || folder.starts_with("//wsl$/")
}

/// The parameters from here on as one string: a `;` in the text splits it.
pub fn joined(params: &[&[u8]]) -> String {
    String::from_utf8_lossy(&params.join(&b';')).into_owned()
}

/// Decode `%XX` escapes; malformed escapes are kept as-is.
pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse an OSC 7 `file://` URI into a path. An empty or `localhost` host is dropped;
/// any other host yields a UNC path (`//host/share/…`).
fn cwd_from_file_uri(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let path = match rest.find('/') {
        Some(0) => rest,
        Some(i) => {
            let host = &rest[..i];
            if host.eq_ignore_ascii_case("localhost") {
                &rest[i..]
            } else {
                // `file://server/share` → `//server/share`
                return Some(percent_decode(&format!("//{rest}")));
            }
        }
        // `file://host` with no path at all is not a directory we can show.
        None => return None,
    };
    let path = percent_decode(path);
    // `/C:/Users` is how a Windows path looks in a URI.
    // `/\\server\share` is one that a shell escaped as a whole.
    let drive = matches!(path.as_bytes(), [b'/', letter, b':', ..] if letter.is_ascii_alphabetic())
        || path.starts_with("/\\\\");
    (!path.is_empty()).then(|| path[usize::from(drive)..].to_string())
}

/// Compact label for the running-command chip: the command text capped for the header.
pub fn command_label(cmd: &str) -> String {
    let cmd = cmd.trim();
    let mut label: String = cmd.chars().take(16).collect();
    if cmd.chars().count() > 16 {
        label.push('…');
    }
    label
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_on_another_computer_is_only_taken_from_the_shell() {
        let of = |params: &[&[u8]], shell| folder(params, shell, false);
        let here = Some("C:/x".to_string());
        assert_eq!(of(&[b"7", b"file:///C:/x"], false), here);
        assert_eq!(of(&[b"9", b"9", b"C:/x"], false), here);
        assert_eq!(
            of(&[b"9", b"9", b"\"/a", b"b\""], false),
            Some("/a;b".into())
        );
        for away in [
            &[b"7", &b"file://evil/share"[..]][..],
            &[b"7", b"file:////evil/share"],
            &[b"7", b"file:///%5C%5Cevil%5Cshare"],
            &[b"9", b"9", b"\\\\evil\\share"],
            &[b"9", b"9", b"\\\\?\\UNC\\evil\\share"],
            &[b"9", b"9", b"\\??\\UNC\\evil\\share"],
        ] {
            assert_eq!(of(away, false), None, "{away:?}");
            assert!(of(away, true).is_some(), "{away:?}");
        }
        // Windows takes seconds to find that there is no such system.
        let linux: [&[u8]; 3] = [b"9", b"9", b"\\\\wsl.localhost\\Ubuntu\\home"];
        assert!(of(&linux, false).is_none() && folder(&linux, false, true).is_some());
        assert!(folder(&[b"9", b"9", b"\\\\a.b\\c"], false, true).is_none());
        // Nothing that a folder can't be called, or that nobody could read.
        assert_eq!(of(&[b"7", b"file:///a%0Ab"], true), None);
        assert_eq!(
            of(
                &[b"7", format!("file:///{}", "a".repeat(5000)).as_bytes()],
                true
            ),
            None
        );
        assert_eq!(of(&[b"7"], true), None);
        assert_eq!(of(&[b"9", b"9"], true), None);
    }

    #[test]
    fn the_key_is_taken_out_of_a_report() {
        let (key, rest) = take_key(&[b"133", b"D", b"halo=ab", b"0"], 2);
        assert_eq!(
            (key, &rest[..]),
            (Some(&b"ab"[..]), &[&b"133"[..], b"D", b"0"][..])
        );
        // Only in its own place, where no text can come from elsewhere.
        assert_eq!(take_key(&[b"133", b"C", b"x", b"halo=ab"], 2).0, None);
        assert_eq!(take_key(&[b"7"], 1).0, None);
    }

    #[test]
    fn osc8_opens_supported_schemes_and_closes_on_empty_uri() {
        assert_eq!(
            osc8(&[b"8", b"id=1", b"https://example.com/a"]),
            Osc8Action::Open("https://example.com/a".into())
        );
        // No id field (two params only) is not a well-formed open; the close form is.
        assert_eq!(osc8(&[b"8", b"", b""]), Osc8Action::Close);
        assert_eq!(osc8(&[b"8", b"id=x", b""]), Osc8Action::Close);
        // Schemes Halo cannot open, or garbage, are ignored.
        assert_eq!(osc8(&[b"8", b"", b"ftp://x.test"]), Osc8Action::Ignore);
        assert_eq!(osc8(&[b"8", b"", b"\xff\xfe"]), Osc8Action::Ignore);
        assert_eq!(osc8(&[b"8"]), Osc8Action::Ignore);
        assert_eq!(osc8(&[b"7", b"", b""]), Osc8Action::Ignore);
    }

    #[test]
    fn osc133_parses_marks_and_command_text() {
        assert_eq!(osc133(&[b"133", b"A"]), Some(ShellMark::PromptStart));
        assert_eq!(osc133(&[b"133", b"C"]), Some(ShellMark::CommandRun(None)));
        assert_eq!(
            osc133(&[b"133", b"C", b"cargo build --release"]),
            Some(ShellMark::CommandRun(Some("cargo build --release".into())))
        );
        assert_eq!(
            osc133(&[b"133", b"D", b"0"]),
            Some(ShellMark::CommandDone(Some(0)))
        );
        assert_eq!(osc133(&[b"133", b"D"]), Some(ShellMark::CommandDone(None)));
        assert_eq!(
            osc133(&[b"133", b"D", b"3221225786"]),
            Some(ShellMark::CommandDone(Some(-1073741510)))
        );
        // A `;` in the command splits it, and Halo's own scripts escape it.
        for text in [
            &[b"133".as_slice(), b"C", b"ls", b" pwd"][..],
            &[b"133", b"C", b"cmdline_url=ls%3B%20pwd"],
        ] {
            assert_eq!(
                osc133(text),
                Some(ShellMark::CommandRun(Some("ls; pwd".into())))
            );
        }
        assert_eq!(osc133(&[b"133", b"B"]), Some(ShellMark::InputStart));
        // Unknown marks carry nothing.
        assert_eq!(osc133(&[b"133", b"Z"]), None);
        assert_eq!(osc133(&[b"7", b"A"]), None);
    }

    #[test]
    fn file_uris_parse_local_unc_and_percent_paths() {
        assert_eq!(
            cwd_from_file_uri("file:///home/dev/halo"),
            Some("/home/dev/halo".into())
        );
        assert_eq!(
            cwd_from_file_uri("file://localhost/tmp"),
            Some("/tmp".into())
        );
        // Non-localhost hosts become UNC paths.
        assert_eq!(
            cwd_from_file_uri("file://server/share/x"),
            Some("//server/share/x".into())
        );
        // Windows drive letters and escaped spaces.
        assert_eq!(
            cwd_from_file_uri("file:///C:/Users/dev/halo"),
            Some("C:/Users/dev/halo".into())
        );
        assert_eq!(
            cwd_from_file_uri("file:///home/a%20b/c%2Fd"),
            Some("/home/a b/c/d".into())
        );
        // Malformed escapes are kept, other schemes and bare hosts are rejected.
        assert_eq!(cwd_from_file_uri("file:///x%zz"), Some("/x%zz".into()));
        assert_eq!(cwd_from_file_uri("https://example.com"), None);
        assert_eq!(cwd_from_file_uri("file://host"), None);
        // The filesystem root is a valid directory.
        assert_eq!(cwd_from_file_uri("file:///"), Some("/".into()));
    }

    #[test]
    fn command_label_trims_and_truncates() {
        assert_eq!(command_label("cargo build --release"), "cargo build --re…");
        assert_eq!(command_label("  cargo  "), "cargo");
        let long = "a".repeat(20);
        assert_eq!(command_label(&long), format!("{}…", "a".repeat(16)));
        assert_eq!(command_label(""), "");
    }

    #[test]
    fn parser_callbacks_capture_cwd_prompts_command_and_osc8() {
        use crate::terminal::pty::PaneShared;
        let shared = PaneShared::mock_with_scrollback(4, 40, 100);
        shared.feed(b"\x1b]7;file:///home/dev/halo\x07");
        // Prompt at row 0 (absolute line 0), command runs, then finishes.
        shared.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07cargo test\r\n");
        shared.feed(b"\x1b]133;C;cargo test\x07running\r\n\x1b]133;D;0\x07");
        // Second prompt at row 2 (absolute line 2) with an OSC 8 link (cols 6-9, after `$ see `).
        shared.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07see \x1b]8;;https://rune.test/docs\x07docs\x1b]8;;\x07 ok\r\n");
        shared.with_parser(|p| {
            let cb = p.callbacks();
            assert_eq!(cb.cwd.as_deref(), Some("/home/dev/halo"));
            assert!(cb.command.is_none(), "133;D clears the running command");
            assert_eq!(cb.prompts(), vec![0, 2]);
            assert_eq!(
                cb.osc8_spans().collect::<Vec<_>>(),
                vec![Osc8Span {
                    line: 2,
                    col: 6,
                    len: 4,
                    url: "https://rune.test/docs".into(),
                    text: "docs".into(),
                }]
            );
        });
    }

    #[test]
    fn prompt_and_link_lines_shift_when_scrollback_overflows() {
        use crate::terminal::pty::PaneShared;
        // 2-row screen, 6-row scrollback capacity.
        let shared = PaneShared::mock_with_scrollback(2, 24, 6);
        // Prompt + link1 on the first row (absolute line 0).
        shared.feed(b"\x1b]133;A\x07$ \x1b]8;;https://a.test\x07link1\x1b]8;;\x07 x\r\n");
        // Two filler lines push rows into scrollback (len 2); cursor sits on the bottom row.
        shared.feed(b"filler\r\nfiller\r\n");
        // Second prompt + link2 on the bottom row: absolute line 2 + 1 = 3.
        shared.feed(b"\x1b]133;A\x07$ \x1b]8;;https://b.test\x07link2\x1b]8;;\x07\r\n");
        // Fill until the capacity overflows by exactly one row.
        for i in 0..4 {
            shared.feed(format!("more {i}\r\n").as_bytes());
        }
        shared.with_parser(|p| {
            let cb = p.callbacks();
            // The oldest row (prompt + link1, line 0) was discarded; everything shifted down.
            assert_eq!(cb.prompts(), vec![2]);
            assert_eq!(
                cb.osc8_spans().collect::<Vec<_>>(),
                vec![Osc8Span {
                    line: 2,
                    col: 2,
                    len: 5,
                    url: "https://b.test".into(),
                    text: "link2".into(),
                }]
            );
        });
    }
}
