//! Messages a program sends the user (OSC 9, OSC 777 and the basic form of OSC 99), progress
//! (OSC 9;4), and the commands that finished.

use crate::plain::is_hidden;
use std::time::{Duration, Instant};

use crate::terminal::clipboard::decode_base64;
use crate::terminal::osc;

/// Characters kept of a message. A program chooses it, so it can be anything.
const MAX_CHARS: usize = 200;
/// Messages taken from one pane in a second.
const MAX_PER_SECOND: usize = 4;
/// Alerts kept until the app reads them.
const MAX_WAITING: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Alert {
    /// The program has something to say.
    Message(String),
    /// A command ended.
    Finished {
        command: String,
        status: Option<i32>,
        took: Duration,
    },
}

/// How far a program says it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub kind: ProgressKind,
    pub percent: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressKind {
    Normal,
    Failed,
    /// Working, with no idea how long it takes.
    Unknown,
    Paused,
}

/// The alerts of a pane that the app hasn't read yet.
#[derive(Default)]
pub struct Alerts {
    waiting: Vec<Alert>,
    since: Option<Instant>,
    count: usize,
    /// An OSC 99 message that arrives in parts: its id, title and body.
    parts: Option<(String, String, String)>,
    pub progress: Option<Progress>,
}

impl Alerts {
    pub fn push(&mut self, alert: Alert) {
        if self
            .since
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            (self.since, self.count) = (Some(Instant::now()), 0);
        }
        // Finished commands don't use up the messages of the programs in them.
        self.count += usize::from(matches!(alert, Alert::Message(_)));
        if self.count <= MAX_PER_SECOND && self.waiting.len() < MAX_WAITING {
            self.waiting.push(alert);
        }
    }

    fn message(&mut self, title: &str, body: &str) {
        let (title, body) = (clean(title), clean(body));
        let text = match (title.is_empty(), body.is_empty()) {
            (true, true) => return,
            (false, false) => format!("{title}: {body}"),
            _ => title + &body,
        };
        self.push(Alert::Message(text.chars().take(MAX_CHARS).collect()));
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    pub fn take(&mut self) -> Vec<Alert> {
        std::mem::take(&mut self.waiting)
    }

    /// OSC 9: a message, unless it starts with a number, which makes it one of ConEmu's commands.
    pub fn osc9(&mut self, params: &[&[u8]]) {
        match params {
            [_, b"4", rest @ ..] => self.progress = progress(rest),
            [_, n, _, ..] if n.iter().all(u8::is_ascii_digit) => {}
            [_, rest @ ..] => self.message("", &osc::joined(rest)),
            _ => {}
        }
    }

    /// OSC 777: `notify;title;body`.
    pub fn osc777(&mut self, params: &[&[u8]]) {
        if let [_, b"notify", title, body @ ..] = params {
            self.message(&osc::joined(&[title]), &osc::joined(body));
        }
    }

    /// OSC 99: `key=value:key=value;text`, where a message can come in several parts.
    pub fn osc99(&mut self, params: &[&[u8]]) {
        let [_, meta, payload @ ..] = params else {
            return;
        };
        let meta = String::from_utf8_lossy(meta);
        let get = |key: &str| {
            meta.split(':')
                .filter_map(|kv| kv.split_once('='))
                .find(|(k, _)| *k == key)
        };
        let get = |key: &str| get(key).map(|(_, v)| v);
        let mut text = osc::joined(payload);
        if get("e") == Some("1") {
            let bytes = decode_base64(text.as_bytes()).unwrap_or_default();
            text = String::from_utf8_lossy(&bytes).into_owned();
        }
        let id = get("i").unwrap_or_default();
        let (_, mut title, mut body) = self.parts.take().filter(|p| p.0 == id).unwrap_or_default();
        let part = match get("p") {
            None | Some("title") => &mut title,
            Some("body") => &mut body,
            // Icons, buttons and questions about what is supported.
            _ => return,
        };
        part.extend(text.chars().take(MAX_CHARS));
        // A part that doesn't end: don't let it grow.
        *part = part.chars().take(MAX_CHARS).collect();
        if get("d") == Some("0") {
            self.parts = Some((id.chars().take(64).collect(), title, body));
        } else {
            self.message(&title, &body);
        }
    }
}

/// `4;state;percent` without the 4.
fn progress(params: &[&[u8]]) -> Option<Progress> {
    let number = |i: usize| std::str::from_utf8(params.get(i)?).ok()?.parse::<u8>().ok();
    let kind = match number(0)? {
        1 => ProgressKind::Normal,
        2 => ProgressKind::Failed,
        3 => ProgressKind::Unknown,
        4 => ProgressKind::Paused,
        _ => return None,
    };
    Some(Progress {
        kind,
        percent: number(1).unwrap_or(0).min(100),
    })
}

/// `text` on one line, without control characters or ones that reorder the text around them.
pub fn clean(text: &str) -> String {
    let text: String = text
        .chars()
        .filter(|c| c.is_control() || !is_hidden(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_CHARS)
        .collect();
    text.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(f: impl Fn(&mut Alerts)) -> Vec<String> {
        let mut alerts = Alerts::default();
        f(&mut alerts);
        alerts
            .take()
            .into_iter()
            .map(|a| match a {
                Alert::Message(text) => text,
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn messages_are_read_from_each_protocol() {
        assert_eq!(
            read(|a| a.osc9(&[b"9", b"done", b" really"])),
            ["done; really"]
        );
        assert_eq!(
            read(|a| a.osc9(&[b"9", b"3 tests failed"])),
            ["3 tests failed"]
        );
        assert_eq!(
            read(|a| a.osc777(&[b"777", b"notify", b"Build", b"ok"])),
            ["Build: ok"]
        );
        assert!(read(|a| a.osc777(&[b"777", b"precmd"])).is_empty());
        assert_eq!(read(|a| a.osc99(&[b"99", b"", b"Hello"])), ["Hello"]);
        assert_eq!(read(|a| a.osc99(&[b"99", b"e=1", b"SGk="])), ["Hi"]);
        let parts = read(|a| {
            a.osc99(&[b"99", b"i=1:d=0", b"Build"]);
            a.osc99(&[b"99", b"i=1:p=body", b"ok"]);
        });
        assert_eq!(parts, ["Build: ok"]);
        assert!(read(|a| a.osc99(&[b"99", b"i=1:p=?", b""])).is_empty());
    }

    #[test]
    fn progress_is_not_a_message() {
        let mut a = Alerts::default();
        a.osc9(&[b"9", b"4", b"1", b"40"]);
        assert_eq!(
            a.progress,
            Some(Progress {
                kind: ProgressKind::Normal,
                percent: 40
            })
        );
        a.osc9(&[b"9", b"4", b"3"]);
        assert_eq!(a.progress.unwrap().kind, ProgressKind::Unknown);
        a.osc9(&[b"9", b"4", b"0", b"0"]);
        assert_eq!(a.progress, None);
        a.osc9(&[b"9", b"2", b"a message box"]);
        assert!(a.is_empty());
    }

    #[test]
    fn a_program_cannot_flood_or_disguise_messages() {
        let many = read(|a| (0..100).for_each(|_| a.osc9(&[b"9", b"spam"])));
        assert_eq!(many.len(), MAX_PER_SECOND);
        let long = "x".repeat(5000);
        assert_eq!(
            read(|a| a.osc9(&[b"9", long.as_bytes()]))[0].len(),
            MAX_CHARS
        );
        assert_eq!(clean("a\u{202e}b\nc\u{7}"), "ab c");
    }
}
