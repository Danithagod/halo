//! Markdown to read and to write: the note of a workspace, or any other file. What is written is
//! saved by itself, and so is a box that is ticked. A file that is one diagram is drawn.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use rune::{Key, TextEdit, Waker};

use super::doc::{Doc, is_diagram};
use super::dress::{Dress, Dresser};
use super::text_file::{News, TextFile};
use super::tidy;
use super::{Ask, Block, Canvas, Found, Page, Press, Work, Writing, typing};
use crate::hints::{Hints, key};

/// How long after typing the note is saved.
const PAUSE: Duration = if cfg!(test) {
    Duration::ZERO
} else {
    Duration::from_secs(1)
};

/// Larger texts are written as they are: working out their looks would take too long.
const LIVE_MAX: usize = 256 * 1024;

/// Larger texts keep their signs: hiding them takes most of the time a letter takes.
const HIDE_MAX: usize = 64 * 1024;

/// How a text looks while it is written, and the text that is true for.
#[derive(Default)]
struct Looks {
    text: String,
    dress: Rc<Dress>,
    dresser: Dresser,
}

pub struct Note {
    file: TextFile,
    /// The note of a workspace, rather than a file somebody opened.
    own: bool,
    /// The file is one diagram, not Markdown.
    diagram: bool,
    edit: TextEdit,
    looks: RefCell<Looks>,
    /// The same text to read. It is brought up to date when it is shown.
    doc: Doc,
    /// Whether it is written in. Nothing was said about it at first.
    writing: Option<bool>,
    /// The file ends its lines as Windows does.
    crlf: bool,
    /// The text isn't in the file yet.
    unsaved: bool,
    /// Something was written since it was last read or tidied up.
    touched: bool,
    timer: Work<()>,
    waiting: bool,
    message: String,
}

impl Note {
    /// `saved` is a path, after `read ` or `edit ` when it was shown before.
    pub fn new(saved: &str, own: bool, waker: Option<Waker>) -> Self {
        let (writing, path) = if let Some(path) = saved.strip_prefix("read ") {
            (Some(false), path)
        } else if let Some(path) = saved.strip_prefix("edit ") {
            (Some(true), path)
        } else {
            (None, saved)
        };
        let diagram = is_diagram(path.as_ref());
        let mut doc = Doc::default();
        doc.is_diagram(diagram);
        Self {
            file: TextFile::new(path.into(), waker.clone()),
            own,
            diagram,
            edit: TextEdit::default(),
            looks: RefCell::default(),
            doc,
            writing,
            crlf: false,
            unsaved: false,
            touched: false,
            timer: Work::new(waker),
            waiting: false,
            message: String::new(),
        }
    }

    fn save(&mut self) {
        if std::mem::take(&mut self.unsaved) {
            self.file.save(self.as_file(&self.edit.text));
        }
    }

    /// A text with the line ends of the file.
    fn as_file(&self, text: &str) -> String {
        if self.crlf {
            text.replace('\n', "\r\n")
        } else {
            text.to_string()
        }
    }

    fn is_written(&self) -> bool {
        self.writing == Some(true)
    }

    fn write(&mut self, on: bool, asks: &mut Vec<Ask>) {
        if on && let Some(task) = self.doc.task() {
            self.edit.set_caret(task.text.end);
        }
        if !on && self.is_written() && self.touched {
            if self.own {
                self.tidy();
            } else {
                asks.push(Ask::Tidy);
            }
        }
        self.writing = Some(on);
        self.show_text();
    }

    /// Bring what is read up to date.
    fn show_text(&mut self) {
        if self.is_written() {
            // Nothing is kept twice.
            self.doc.set("");
        } else {
            self.doc.set(&self.edit.text);
            self.looks.take();
        }
    }

    /// How the text looks, unless it is too long for that.
    fn dress(&self) -> Option<Rc<Dress>> {
        let text = &self.edit.text;
        if text.len() > LIVE_MAX {
            return None;
        }
        let looks = &mut *self.looks.borrow_mut();
        if looks.text != *text {
            looks.text.clone_from(text);
            looks.dress = Rc::new(if self.diagram {
                looks.dresser.diagram(text)
            } else {
                let dress = looks.dresser.dress(text);
                if text.len() > HIDE_MAX {
                    dress.with_all_signs()
                } else {
                    dress
                }
            });
        }
        Some(looks.dress.clone())
    }

    /// A key while it is read. `false` when it means nothing.
    fn read_key(&mut self, press: &Press, asks: &mut Vec<Ask>) -> bool {
        let (done, tick) = self.doc.key(press, asks);
        if let Some(mark) = tick {
            self.tick(mark);
        }
        if done {
            return true;
        }
        match press.key {
            Key::Text(t) if press.ctrl && !press.alt && t.eq_ignore_ascii_case("z") => {
                if press.shift {
                    self.edit.redo();
                } else {
                    self.edit.undo();
                }
                self.changed();
            }
            Key::Enter if press.plain() => self.write(true, asks),
            _ => match press.typed() {
                Some("e" | "i") => self.write(true, asks),
                Some("m") if !self.own => asks.push(Ask::View {
                    path: self.file.path.clone(),
                    line: 1,
                    focus: true,
                }),
                Some("q") if !self.own => asks.push(Ask::Close),
                _ => return false,
            },
        }
        true
    }

    /// A key while it is written in. `false` leaves it to the field itself.
    fn write_key(&mut self, press: &Press, asks: &mut Vec<Ask>) -> bool {
        let e = &mut self.edit;
        let plain = !press.ctrl && !press.alt;
        let done = match press.key {
            Key::Escape if e.has_extra_carets() => return false,
            Key::Escape => {
                self.write(false, asks);
                return true;
            }
            Key::Text(t) if press.ctrl && !press.alt && !press.shift => {
                match t.to_ascii_lowercase().as_str() {
                    "v" => {
                        asks.push(Ask::Paste);
                        return true;
                    }
                    _ if self.diagram => return false,
                    "b" => typing::wrap(e, "**"),
                    "i" => typing::wrap(e, "*"),
                    "e" => typing::wrap(e, "`"),
                    "k" => typing::link(e, ""),
                    "l" => typing::task(e),
                    n => match n.parse() {
                        Ok(level @ 1..=6) => typing::heading(e, level),
                        _ => return false,
                    },
                }
                true
            }
            Key::Text(t) if press.alt && !press.ctrl && !press.shift && !self.diagram => {
                match t.to_ascii_lowercase().as_str() {
                    "b" => typing::wrap(e, "**"),
                    "i" => typing::wrap(e, "*"),
                    "s" => typing::wrap(e, "~~"),
                    _ => return false,
                }
                true
            }
            Key::Text(t) if plain && !self.diagram => typing::around(e, t),
            Key::Enter if plain && !press.shift => typing::enter(e, !self.diagram),
            Key::Backspace if plain && !self.diagram => typing::backspace(e),
            Key::Tab if plain => {
                typing::tab(e, press.shift, !self.diagram);
                true
            }
            _ => false,
        };
        if done {
            self.changed();
        }
        done
    }

    /// Show a text from the file. What was written here since goes into a file of its own.
    fn load(&mut self, text: String, lost: bool) {
        let ours = &self.edit.text;
        let lines = text.matches('\n').count();
        // One that mixes both stays as it is.
        let crlf = lines > 0 && text.matches("\r\n").count() == lines;
        let text = if crlf {
            text.replace("\r\n", "\n")
        } else {
            text
        };
        if (lost || self.unsaved) && *ours != text && !ours.trim().is_empty() {
            let ours = self.as_file(ours);
            let Some(name) = self.file.keep_aside(&ours) else {
                // Theirs is in the file, and this is the only place that has ours.
                self.message = "changed by somebody else, and yours can't be saved: copy it".into();
                self.unsaved = true;
                self.file.unsettle();
                return;
            };
            self.message = format!("changed by somebody else; yours is in {name}");
        }
        self.crlf = crlf;
        self.unsaved = false;
        // There is nothing to read in an empty one.
        self.writing.get_or_insert(text.trim().is_empty());
        if self.edit.text != text {
            let at = self.edit.focus.min(text.len());
            let at = (0..=at).rfind(|i| text.is_char_boundary(*i));
            self.edit = TextEdit::new(text);
            self.edit.set_caret(at.unwrap_or(0));
        }
        self.show_text();
    }

    fn trouble(&mut self, why: &str) {
        let what = if self.own { "the note" } else { "the file" };
        self.message = format!("{what} {why}");
    }

    /// The text was changed: keep it, in a moment.
    fn changed(&mut self) {
        self.message.clear();
        (self.unsaved, self.touched) = (true, true);
        if !self.is_written() {
            self.show_text();
        }
        if !self.waiting {
            self.waiting = true;
            self.timer.run(|send| {
                std::thread::sleep(PAUSE);
                send(());
            });
        }
    }
}

impl Block for Note {
    fn kind(&self) -> &'static str {
        if self.own { "note" } else { "text" }
    }

    fn title(&self) -> String {
        let name = self.file.path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }

    fn facts(&self) -> Vec<String> {
        match self.doc.progress() {
            (done, all) if all > 0 && !self.is_written() => vec![format!("{done} of {all} done")],
            _ => Vec::new(),
        }
    }

    fn saved(&self) -> String {
        let how = match self.writing {
            None => "",
            Some(false) => "read ",
            Some(true) => "edit ",
        };
        format!("{how}{}", self.file.path.to_string_lossy())
    }

    fn hints(&self) -> Hints {
        let mut keys = Vec::new();
        if self.is_written() {
            let long = self.edit.text.len();
            let note = if long > LIVE_MAX {
                "a long file, shown as it is"
            } else if long > HIDE_MAX && !self.diagram {
                "a long file, its signs stay in sight"
            } else {
                "saved as you write"
            };
            keys.push(key("Esc", "read"));
            if !self.diagram && long <= HIDE_MAX {
                keys.extend([
                    key("Alt+B", "bold"),
                    key("Alt+I", "italic"),
                    key("Ctrl+K", "link"),
                    key("Tab", "move in"),
                ]);
            }
            keys.push(key("Ctrl+Z", "undo"));
            return Hints { note, keys };
        }
        if self.doc.whole().is_some() {
            if self.diagram {
                keys.push(key("e", "write"));
            } else {
                keys.extend([key("Esc", "back to the page"), key("d", "next diagram")]);
            }
            keys.extend([key("+ -", "size"), key("0", "fit"), key("↑↓←→", "move")]);
            return Hints { note: "", keys };
        }
        keys.push(key("e", "write"));
        if self.doc.progress().1 > 0 {
            keys.extend([key("Space", "tick"), key("Tab", "next box")]);
        }
        if !self.doc.diagrams().is_empty() {
            keys.push(key("d", "diagram"));
        }
        keys.push(key("/", "find"));
        if !self.own {
            keys.push(key("m", "source"));
        }
        keys.extend([
            key("Ctrl+Enter", "open in the editor"),
            key("Esc", "back to the terminal"),
        ]);
        Hints { note: "", keys }
    }

    fn page(&self) -> Option<Page<'_>> {
        let message = &self.message;
        Some(if self.is_written() {
            Page::Write(Writing {
                edit: &self.edit,
                dress: self.dress(),
                diagram: self.diagram,
                message,
            })
        } else {
            Page::Text {
                doc: &self.doc,
                message,
            }
        })
    }

    fn modes(&self) -> Option<([&'static str; 2], bool)> {
        Some((["Read", "Edit"], self.is_written()))
    }

    fn set_mode(&mut self, second: bool, asks: &mut Vec<Ask>) {
        self.write(second, asks);
    }

    fn doc(&mut self) -> Option<&mut Doc> {
        (!self.is_written()).then_some(&mut self.doc)
    }

    fn field(&mut self) -> Option<&mut TextEdit> {
        // Typing into a note that can't be read would be lost.
        (self.is_written() && self.file.is_read()).then_some(&mut self.edit)
    }

    fn written(&mut self, _: &mut Vec<Ask>) {
        self.changed();
    }

    fn tidy(&mut self) -> bool {
        self.touched = false;
        if self.diagram || !self.file.is_read() {
            return false;
        }
        let new = tidy::tidy(&self.edit.text);
        if new == self.edit.text || new.trim().is_empty() {
            return false;
        }
        let at = tidy::moved(&self.edit.text, &new, self.edit.focus);
        typing::replace_all(&mut self.edit, &new, at);
        self.changed();
        self.touched = false;
        true
    }

    fn tick(&mut self, mark: usize) {
        if typing::flip(&mut self.edit, mark) {
            self.changed();
            self.doc.go_to(mark);
        }
    }

    fn draw(&mut self, _: &mut Canvas) {}

    fn key(&mut self, press: &Press, asks: &mut Vec<Ask>) -> bool {
        if *press.key == Key::Enter && press.ctrl {
            self.close();
            asks.push(Ask::Edit {
                path: self.file.path.clone(),
                line: self.edit.text[..self.edit.focus].matches('\n').count() + 1,
            });
            return true;
        }
        if self.is_written() {
            return self.write_key(press, asks);
        }
        let known = self.read_key(press, asks);
        if !known && *press.key == Key::Escape {
            asks.push(Ask::Leave);
        }
        true
    }

    fn text(&mut self, text: &str) {
        if !self.is_written() {
            self.message = "press e to write here".into();
        } else if self.file.is_read() {
            typing::paste(&mut self.edit, text, !self.diagram);
            self.changed();
        }
    }

    fn scroll(&mut self, _: isize) {}

    fn poll(&mut self, _shown: bool) -> bool {
        let mut any = false;
        while self.timer.next().is_some() {
            self.waiting = false;
            self.save();
        }
        while let Some(news) = self.file.poll() {
            any = true;
            match news {
                News::Loaded(text) => self.load(text, false),
                News::Conflict(text) => self.load(text, true),
                News::Gone => {
                    self.message = "somebody deleted the file; a change here brings it back".into();
                }
                News::Unsaved(why) => {
                    self.trouble(&why);
                    // Tried again with the next letter, and when this closes.
                    self.unsaved = true;
                }
                News::Trouble(why) => self.trouble(&why),
            }
        }
        any
    }

    fn close(&mut self) {
        // One that was deleted doesn't come back for nothing.
        if self.file.is_read() && (self.unsaved || !self.file.is_gone()) {
            self.unsaved = false;
            self.file.finish(&self.as_file(&self.edit.text));
        }
    }

    fn show(&mut self, path: &Path, line: usize) -> bool {
        line == 0 && self.file.path == path
    }

    fn file(&self) -> Option<(PathBuf, usize)> {
        Some((self.file.path.clone(), 1))
    }

    fn find(&mut self, query: &str) {
        self.doc.find(query);
    }

    fn find_step(&mut self, forward: bool, asks: &mut Vec<Ask>) {
        self.doc.find_step(forward, asks);
    }

    fn found(&self) -> Found {
        self.doc.found()
    }

    fn selectable(&self) -> bool {
        !self.is_written()
    }

    fn selected(&self) -> Option<String> {
        self.is_written().then(|| self.edit.selected().to_string())
    }
}

impl Drop for Note {
    fn drop(&mut self) {
        self.close();
    }
}

/// `text` as the name of a file, without an ending. It starts with `kind` when it couldn't be one.
pub fn safe_name(text: &str, kind: &str) -> String {
    let safe = |c: char| {
        if c.is_alphanumeric() || c == '-' || c == '_' {
            c
        } else {
            '-'
        }
    };
    let name: String = text.trim().chars().take(40).map(safe).collect();
    // Windows has devices called `con`, `com1` and so on.
    let low = name.to_ascii_lowercase();
    let port = low.strip_prefix("com").or_else(|| low.strip_prefix("lpt"));
    let device = ["con", "prn", "aux", "nul"].contains(&low.as_str())
        || port.is_some_and(|n| n.chars().count() == 1);
    if device || name.is_empty() {
        format!("{kind}{name}")
    } else {
        name
    }
}

/// A file name for a workspace's note that none of `taken` uses.
pub fn name_for(workspace: &str, taken: &[&str]) -> String {
    let name = safe_name(workspace, "note");
    let free = |n: &String| !taken.iter().any(|t| t.eq_ignore_ascii_case(n));
    (1..)
        .map(|n| {
            if n == 1 {
                format!("{name}.md")
            } else {
                format!("{name}-{n}.md")
            }
        })
        .find(free)
        .unwrap_or_default()
}

/// Where notes are kept: beside the session.
pub fn folder(session: &Path) -> PathBuf {
    session.with_file_name("notes")
}

#[cfg(test)]
mod tests {
    use super::super::project::tests::Sample;
    use super::*;

    /// Type, with the keys the note leaves to its field going there.
    fn typed(n: &mut Note, text: &str) {
        for c in text.chars() {
            let key = if c == '\n' {
                Key::Enter
            } else {
                Key::Text(c.to_string())
            };
            let press = Press {
                key: &key,
                ctrl: false,
                alt: false,
                shift: false,
            };
            if !n.key(&press, &mut Vec::new())
                && let Some(e) = n.field()
            {
                e.insert(&c.to_string());
                n.changed();
            }
        }
    }

    #[test]
    fn a_long_text_keeps_its_signs_and_a_very_long_one_has_no_look() {
        let p = Sample::new("lengths");
        let looks = |name: &str, bytes: usize| {
            let part = "## One\n\nSome **bold** words\n\n- [ ] do it\n\n---\n\n";
            let path = p.0.join(name);
            std::fs::write(&path, part.repeat(bytes / part.len() + 1)).unwrap();
            let mut n = Note::new(&path.to_string_lossy(), false, None);
            n.poll(true);
            typed(&mut n, "e");
            assert!(matches!(n.page(), Some(Page::Write(_))));
            n.dress()
        };
        let short = looks("short.md", 1000).unwrap();
        assert!(!short.signs.is_empty() && !short.rules.is_empty() && short.typed.is_none());
        let long = looks("long.md", HIDE_MAX).unwrap();
        assert!(!long.parts.is_empty() && long.typed.is_some());
        assert!(long.signs.is_empty() && long.rules.is_empty() && long.bands.is_empty());
        assert!(looks("longest.md", LIVE_MAX).is_none());
    }

    #[test]
    fn a_note_saves_itself_and_loses_nothing() {
        let p = Sample::new("note");
        let path = p.0.join("notes/core.md");
        let read = || std::fs::read_to_string(&path).unwrap();
        let mut n = Note::new(&path.to_string_lossy(), true, None);
        n.poll(true);
        assert!(!path.exists());
        typed(&mut n, "buy\nmilk");
        assert!(matches!(n.page(), Some(Page::Write(w)) if w.edit.text == "buy\nmilk"));
        while n.poll(true) {}
        assert_eq!(read(), "buy\nmilk");
        // Somebody else writes while we do.
        std::fs::write(&path, "theirs").unwrap();
        typed(&mut n, "!");
        while n.poll(true) {}
        assert_eq!(
            (read().as_str(), n.edit.text.as_str()),
            ("theirs", "theirs")
        );
        n.edit.set_caret(6);
        assert_eq!(
            std::fs::read_to_string(path.with_file_name("core-kept-1.md")).unwrap(),
            "buy\nmilk!"
        );
        // Closed before the pause is over.
        typed(&mut n, "s");
        drop(n);
        assert_eq!(read(), "theirss");
    }

    #[test]
    fn a_file_is_read_ticked_and_written_with_its_own_line_ends() {
        let p = Sample::new("notemodes");
        let path = p.0.join("plan.md");
        let read = || std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, "# Plan\r\n\r\n- [ ] one\r\n- [x] two\r\n").unwrap();
        let saved = path.to_string_lossy().into_owned();
        let mut n = Note::new(&saved, false, None);
        n.poll(true);
        assert!(!n.is_written() && n.facts() == ["1 of 2 done"]);
        // Letters do nothing while it is read, and closing it writes nothing.
        typed(&mut n, "xyz");
        n.close();
        assert!(read().starts_with("# Plan\r\n\r\n- [ ] one\r\n"));
        typed(&mut n, "  ");
        while n.poll(true) {}
        assert_eq!(read(), "# Plan\r\n\r\n- [x] one\r\n- [x] two\r\n");
        // Writing goes on where the reading was.
        typed(&mut n, "e!");
        assert!(n.is_written() && n.edit.text.contains("- [x] one!\n"));
        assert_eq!(n.saved(), format!("edit {saved}"));
        drop(n);
        assert_eq!(read(), "# Plan\r\n\r\n- [x] one!\r\n- [x] two\r\n");
        let mut again = Note::new(&format!("edit {saved}"), false, None);
        again.poll(true);
        assert!(again.is_written());
        again.set_mode(false, &mut Vec::new());
        assert_eq!(again.saved(), format!("read {saved}"));
    }

    #[test]
    fn a_note_is_tidied_up_when_it_is_left_and_other_files_only_if_asked() {
        let p = Sample::new("notetidy");
        let mut n = Note::new(&p.0.join("a.md").to_string_lossy(), true, None);
        n.poll(true);
        typed(&mut n, "# A\nb\n* c\nd");
        let mut asks = Vec::new();
        n.set_mode(false, &mut asks);
        assert_eq!(n.edit.text, "# A\n\nb\n\n- c\n- d\n");
        assert_eq!((asks.len(), &**n.doc.text()), (0, n.edit.text.as_str()));
        // One step back is what was typed.
        n.edit.undo();
        assert_eq!(n.edit.text, "# A\nb\n* c\n* d");
        drop(n);

        let path = p.0.join("b.md");
        std::fs::write(&path, "* a").unwrap();
        let mut n = Note::new(&path.to_string_lossy(), false, None);
        n.poll(true);
        n.set_mode(true, &mut asks);
        n.set_mode(false, &mut asks);
        assert!(asks.is_empty(), "nothing was written");
        n.set_mode(true, &mut asks);
        n.edit.set_caret(3);
        typed(&mut n, "b");
        n.set_mode(false, &mut asks);
        assert_eq!((asks, n.edit.text.as_str()), (vec![Ask::Tidy], "* ab"));
        assert!(n.tidy() && !n.tidy());
        assert_eq!(n.edit.text, "- ab\n");
    }

    #[test]
    fn a_diagram_file_is_drawn_and_written_as_it_is() {
        let p = Sample::new("notediagram");
        let path = p.0.join("flow.mmd");
        std::fs::write(&path, "flowchart LR\n  A --> B\n").unwrap();
        let mut n = Note::new(&path.to_string_lossy(), false, None);
        n.poll(true);
        assert_eq!(
            n.doc.whole().map(|w| &**w.0),
            Some("flowchart LR\n  A --> B\n")
        );
        n.set_mode(true, &mut Vec::new());
        n.edit.set_caret(n.edit.text.len() - 1);
        // Neither lists nor signs around words: this isn't Markdown.
        typed(&mut n, "\n* C");
        assert!(
            n.edit.text.ends_with("  A --> B\n  * C\n"),
            "{}",
            n.edit.text
        );
        assert!(!n.tidy());
    }

    #[test]
    fn file_names_are_safe_and_not_used_twice() {
        assert_eq!(name_for("core", &[]), "core.md");
        assert_eq!(name_for("core", &["Core.md", "core-2.md"]), "core-3.md");
        assert_eq!(name_for("../a b", &[]), "---a-b.md");
        assert_eq!(name_for("con", &[]), "notecon.md");
        assert_eq!(name_for("COM1", &[]), "noteCOM1.md");
        assert_eq!(name_for("", &[]), "note.md");
    }

    #[test]
    fn a_note_that_cannot_be_saved_is_kept_when_it_closes() {
        let p = Sample::new("notefail");
        let path = p.0.join("a.md");
        std::fs::write(&path, "one").unwrap();
        let mut n = Note::new(&path.to_string_lossy(), false, None);
        n.poll(true);
        typed(&mut n, "e");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        n.edit.set_caret(3);
        typed(&mut n, " two");
        n.save();
        n.poll(true);
        assert!(n.message.starts_with("the file can't"), "{}", n.message);
        assert_eq!(n.edit.text, "one two");
        drop(n);
        let kept = std::fs::read_to_string(p.0.join("a-kept-1.md")).unwrap();
        assert_eq!(kept, "one two");
        assert!(!p.0.join("a-kept-2.md").exists());
    }

    #[test]
    fn a_closed_note_does_not_write_a_second_time() {
        let p = Sample::new("noteclosed");
        let path = p.0.join("a.md");
        let mut n = Note::new(&path.to_string_lossy(), true, None);
        n.poll(true);
        typed(&mut n, "mine");
        n.close();
        std::fs::write(&path, "theirs").unwrap();
        drop(n);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs");
    }

    #[test]
    fn a_deleted_file_keeps_its_text_on_show() {
        let p = Sample::new("notegone");
        let path = p.0.join("a.md");
        std::fs::write(&path, "one").unwrap();
        let mut n = Note::new(&path.to_string_lossy(), false, None);
        n.poll(true);
        std::fs::remove_file(&path).unwrap();
        n.file.reload();
        n.poll(true);
        assert!(n.edit.text == "one" && n.message.contains("deleted"));
        drop(n);
        assert!(!path.exists());
    }
}
