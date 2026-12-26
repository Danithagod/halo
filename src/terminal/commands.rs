//! The commands a shell says it ran (OSC 133): where each one's output is, how it ended and how
//! long it took. Lines count from the first line the terminal ever wrote, so scrolling doesn't
//! touch them.

use std::collections::VecDeque;
use std::ops::Range;
use std::time::{Duration, Instant};

/// Commands kept per pane.
const MAX: usize = 512;

/// How sure it is that the text of a command is what was run. Anything that prints can draw over
/// the screen, and can say what a shell says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    /// Read from the screen.
    Screen,
    /// Something said so, and may have made it up.
    Claimed,
    /// The shell that Halo set up said so. Only this may be run without being looked at.
    Shell,
}

impl Origin {
    pub fn name(self) -> &'static str {
        match self {
            Self::Screen => "screen",
            Self::Claimed => "claimed",
            Self::Shell => "shell",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Screen, Self::Claimed, Self::Shell]
            .into_iter()
            .find(|o| o.name() == name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    /// What was typed.
    pub text: String,
    pub origin: Origin,
    pub cwd: Option<String>,
    /// The line its prompt starts on.
    pub prompt: usize,
    /// The first line of its output, and the line after the last one. `None` while it runs.
    pub start: usize,
    pub end: Option<usize>,
    pub status: Option<i32>,
    pub took: Option<Duration>,
    pub began: Instant,
}

impl Command {
    /// Ended with an exit status other than 0.
    pub fn failed(&self) -> bool {
        self.status.is_some_and(|s| s != 0)
    }
}

#[derive(Default)]
pub struct Commands(VecDeque<Command>);

impl Commands {
    pub fn begin(
        &mut self,
        text: Option<String>,
        origin: Origin,
        cwd: Option<String>,
        prompt: usize,
        line: usize,
    ) {
        if let Some(last) = self.0.back_mut().filter(|c| c.end.is_none()) {
            // Two integrations at once, Halo's and the user's: one command.
            if last.start == line {
                if origin > last.origin {
                    (last.text, last.origin) = (text.unwrap_or_default(), origin);
                }
                return;
            }
            last.end = Some(line);
        }
        if self.0.len() == MAX {
            self.0.pop_front();
        }
        self.0.push_back(Command {
            text: text.unwrap_or_default(),
            origin,
            cwd,
            prompt: prompt.min(line),
            start: line,
            end: None,
            status: None,
            took: None,
            began: Instant::now(),
        });
    }

    /// The running command ended above `line`. Returns it.
    pub fn finish(&mut self, line: usize, status: Option<i32>) -> Option<&Command> {
        let last = self.0.back_mut().filter(|c| c.end.is_none())?;
        // Clearing the screen can put the end above the start.
        last.start = last.start.min(line);
        last.prompt = last.prompt.min(line);
        last.end = Some(line);
        last.status = status;
        last.took = Some(last.began.elapsed());
        Some(last)
    }

    /// A prompt was drawn at `line`, so anything that was there or below is gone.
    pub fn prompt_at(&mut self, line: usize) {
        while self.0.back().is_some_and(|c| c.prompt >= line) {
            self.0.pop_back();
        }
    }

    /// Lines above `top` are gone.
    pub fn drop_above(&mut self, top: usize) {
        while self
            .0
            .front()
            .is_some_and(|c| c.end.is_some_and(|end| end <= top))
        {
            self.0.pop_front();
        }
    }

    /// Follow every line to where `place` says it is now, or drop it. `top` is the oldest line.
    pub fn relocate(&mut self, top: usize, place: impl Fn(usize) -> Option<usize>) {
        self.0.retain_mut(|c| {
            if let Some(end) = c.end {
                // The end can be past the last line there is.
                match place(end).or_else(|| Some(place(end.checked_sub(1)?)? + 1)) {
                    Some(end) => c.end = Some(end),
                    None => return false,
                }
            }
            c.prompt = place(c.prompt).unwrap_or(top);
            c.start = place(c.start).unwrap_or(top);
            true
        });
    }

    pub fn clear(&mut self) {
        // A running command goes on; its output starts over.
        let running = self.0.pop_back().filter(|c| c.end.is_none());
        self.0.clear();
        self.0.extend(running);
    }

    pub fn from_list(list: impl Iterator<Item = Command>) -> Self {
        let ordered = |mut c: Command| {
            c.start = c.start.max(c.prompt);
            c.end = c.end.map(|end| end.max(c.start));
            c
        };
        Self(list.take(MAX).map(ordered).collect())
    }

    /// Oldest first.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Command> {
        self.0.iter()
    }

    pub fn last(&self) -> Option<&Command> {
        self.0.back()
    }

    /// The command `line` belongs to: its prompt or its output.
    pub fn at(&self, line: usize) -> Option<&Command> {
        let i = self.0.partition_point(|c| c.prompt <= line);
        let command = self.0.get(i.checked_sub(1)?)?;
        command.end.is_none_or(|end| line < end).then_some(command)
    }

    /// The commands whose prompts are on `lines`.
    pub fn prompts_in(&self, lines: Range<usize>) -> impl Iterator<Item = &Command> {
        let from = self.0.partition_point(|c| c.prompt < lines.start);
        self.0
            .range(from..)
            .take_while(move |c| c.prompt < lines.end)
    }
}

/// `1.2s`, `4m 05s`, `2h 10m`.
pub fn duration_label(took: Duration) -> String {
    let secs = took.as_secs();
    match secs {
        0..60 => format!("{:.1}s", (took.as_secs_f64() * 10.0).floor() / 10.0),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ran(list: &mut Commands, text: &str, prompt: usize, end: usize) {
        list.begin(Some(text.into()), Origin::Shell, None, prompt, prompt + 1);
        list.finish(end, Some(0));
    }

    #[test]
    fn a_line_finds_its_command() {
        let mut list = Commands::default();
        ran(&mut list, "ls", 0, 4);
        ran(&mut list, "make", 6, 9);
        assert_eq!(list.at(0).unwrap().text, "ls");
        assert_eq!(list.at(3).unwrap().text, "ls");
        assert!(list.at(4).is_none());
        assert_eq!(list.at(8).unwrap().text, "make");
        assert!(list.at(9).is_none());
        assert_eq!(list.prompts_in(1..7).count(), 1);
        list.begin(Some("top".into()), Origin::Shell, None, 9, 10);
        assert_eq!(list.at(500).unwrap().text, "top");
    }

    #[test]
    fn two_integrations_make_one_command() {
        let mut list = Commands::default();
        list.begin(Some("make".into()), Origin::Screen, None, 0, 1);
        list.begin(Some("make -j".into()), Origin::Claimed, None, 0, 1);
        list.begin(Some("older".into()), Origin::Screen, None, 0, 1);
        assert_eq!(list.finish(5, Some(2)).unwrap().text, "make -j");
        assert!(list.finish(5, Some(0)).is_none());
        assert_eq!(list.0.len(), 1);
        assert!(list.last().unwrap().failed());
    }

    #[test]
    fn commands_follow_their_lines() {
        let mut list = Commands::default();
        ran(&mut list, "a", 0, 3);
        ran(&mut list, "b", 3, 6);
        ran(&mut list, "c", 6, 9);
        list.drop_above(3);
        assert_eq!(list.0.len(), 2);
        // Every line now takes two, and there is no line 9 yet.
        list.relocate(3, |l| (l < 9).then_some(l * 2));
        let c = list.last().unwrap();
        assert_eq!((c.prompt, c.start, c.end), (12, 14, Some(17)));
        // A cleared screen puts the next prompt at the top again.
        list.prompt_at(3);
        assert!(list.0.is_empty());
    }

    #[test]
    fn durations_read_well() {
        let label = |s: f64| duration_label(Duration::from_secs_f64(s));
        assert_eq!(label(2.96), "2.9s");
        assert_eq!(label(59.99), "59.9s");
        assert_eq!(label(245.0), "4m 05s");
        assert_eq!(label(7800.0), "2h 10m");
    }
}
