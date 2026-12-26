//! Actions on a pane's text: size, clearing, and opening the scrollback elsewhere.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use super::State;
use crate::config::{FONT_SIZE_MAX, FONT_SIZE_MIN};
use crate::theme;

/// How long an exported scrollback file is kept.
const EXPORT_LIFE: Duration = Duration::from_secs(24 * 60 * 60);

impl State {
    /// The terminal font size in use: the configured one plus the zoom keys.
    pub fn font_size(&self) -> f32 {
        (self.config.font_size + self.font_zoom).clamp(FONT_SIZE_MIN, FONT_SIZE_MAX)
    }

    /// Make the terminal text larger or smaller by `delta`, or go back to the configured size.
    pub fn zoom_font(&mut self, delta: Option<f32>) {
        self.font_zoom = delta.map_or(0.0, |d| self.font_size() + d - self.config.font_size);
        // Keep the zoom at the limit, so the way back starts at once.
        self.font_zoom = self.font_size() - self.config.font_size;
        self.apply_font();
        self.set_toast(format!("font size {}", self.font_size()));
    }

    /// Measure the cells again for the current size, keeping the configured line spacing.
    pub(super) fn apply_font(&mut self) {
        let size = self.font_size();
        let line = self.config.line_height * size / self.config.font_size;
        self.base_style = theme::term_style(size, line);
        self.metrics_ready = false;
    }

    /// Forget the active pane's scrollback and ask its shell for a clean screen.
    pub fn clear_terminal(&mut self) {
        let Some(pane) = self.active_pane_mut().filter(|p| p.block.is_none()) else {
            return;
        };
        let (busy, alt) = pane.shared.with_parser_mut(|p| {
            p.screen_mut().clear_scrollback();
            let alt = p.screen().alternate_screen();
            let cb = p.callbacks_mut();
            if !alt {
                cb.forget_marks();
            }
            (cb.command.is_some(), alt)
        });
        pane.view.clear_selection();
        pane.view.mark_dirty();
        pane.shared.mark_dirty();
        // Shells redraw their prompt at the top on Ctrl+L. cmd has no such key.
        if !busy && !alt && pane.shell != "cmd" {
            pane.write(b"\x0c");
        }
        pane.jumped = None;
        self.set_toast("cleared");
    }

    /// Write the active pane's text to a temporary file and open it.
    pub fn open_scrollback(&mut self) {
        let Some(pane) = self.active_pane() else {
            return;
        };
        if let Some(held) = &pane.block {
            if let Some((path, line)) = held.block.file()
                && let Err(e) = open_in_editor(&self.config.editor, &path, line)
            {
                self.set_toast(format!("could not open the editor: {e}"));
            }
            return;
        }
        let text = pane.shared.with_parser(|p| p.screen().history());
        let name = format!("halo-{}-pane-{}.txt", std::process::id(), pane.id);
        let done = write_export(&export_folder(), &name, &text)
            .and_then(|path| open_in_editor(&self.config.editor, &path, 1));
        if let Err(e) = done {
            self.set_toast(format!("could not open the scrollback: {e}"));
        }
    }
}

/// Where terminal text goes that is opened in an editor. On other systems the folder for
/// temporary files is everyone's, so it is Halo's own there.
fn export_folder() -> PathBuf {
    let own = || Some(crate::session::default_path()?.parent()?.join("export"));
    let own = if cfg!(windows) { None } else { own() };
    own.unwrap_or_else(|| std::env::temp_dir().join("halo"))
}

/// Delete what was written there more than a day ago.
pub(super) fn drop_old_exports() {
    let _ = std::thread::Builder::new()
        .name("halo-exports".into())
        .spawn(|| drop_old(&export_folder()));
}

fn drop_old(dir: &Path) {
    for old in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = old.file_name();
        let ours = name
            .to_str()
            .is_some_and(|n| n.starts_with("halo-") && n.ends_with(".txt"));
        let age = old
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok());
        if ours && age.is_some_and(|a| a > EXPORT_LIFE) {
            let _ = std::fs::remove_file(old.path());
        }
    }
}

/// Write `text` into `dir`.
fn write_export(dir: &Path, name: &str, text: &str) -> std::io::Result<PathBuf> {
    drop_old(dir);
    let path = dir.join(name);
    crate::session::write(&path, text).map_err(std::io::Error::other)?;
    Ok(path)
}

/// The program and arguments for `editor`, a command with `{file}` and `{line}` in it. Without
/// `{file}` the path goes last. Quotes keep words with spaces together.
pub fn editor_command(editor: &str, path: &Path, line: usize) -> Option<(String, Vec<String>)> {
    let mut words: Vec<String> = Vec::new();
    let (mut word, mut quoted, mut started) = (String::new(), false, false);
    for c in editor.chars() {
        match c {
            '"' => (quoted, started) = (!quoted, true),
            c if c.is_whitespace() && !quoted => {
                if started {
                    words.push(std::mem::take(&mut word));
                }
                started = false;
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    let file = path.to_string_lossy();
    if !editor.contains("{file}") {
        words.push("{file}".into());
    }
    let mut words = words.into_iter().map(|w| {
        w.replace("{line}", &line.to_string())
            .replace("{file}", &file)
    });
    let program = words
        .next()
        .filter(|p| !p.is_empty() && !editor.trim().is_empty())?;
    Some((program, words.collect()))
}

/// Open `path` in the configured editor, or in whatever the system uses for it.
pub fn open_in_editor(editor: &str, path: &Path, line: usize) -> std::io::Result<()> {
    if cfg!(test) || rune::is_headless() {
        return Ok(());
    }
    let mut command = match editor_command(editor, path, line) {
        Some((program, args)) => {
            let mut c = crate::terminal::pty::on_path(&program);
            c.args(args);
            c
        }
        None => {
            let (opener, args) = default_editor(path);
            if opener == "explorer" {
                return super::browse::open_outside(path, false);
            }
            let mut c = crate::terminal::pty::on_path(opener);
            c.args(args).arg(path);
            c
        }
    };
    hide_console(&mut command);
    command.spawn().map(drop)
}

/// What opens a file when no editor is set. The system's own choice for a script or a program
/// would be to run it, so that is asked only about plain text.
fn default_editor(path: &Path) -> (&'static str, &'static [&'static str]) {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if cfg!(target_os = "macos") {
        ("open", &["-t"])
    } else if cfg!(windows) {
        let text = matches!(
            ext.as_str(),
            "txt" | "md" | "log" | "json" | "toml" | "yaml" | "yml"
        );
        (if text { "explorer" } else { "notepad" }, &[])
    } else {
        ("xdg-open", &[])
    }
}

/// Don't flash a console window for a program started in the background.
pub fn hide_console(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_size_follows_the_keys_and_stops_at_the_limits() {
        let mut s = State::demo_quad();
        s.zoom_font(Some(1.0));
        assert_eq!(s.font_size(), s.config.font_size + 1.0);
        assert!(!s.metrics_ready);
        for _ in 0..50 {
            s.zoom_font(Some(1.0));
        }
        assert_eq!(s.font_size(), FONT_SIZE_MAX);
        s.zoom_font(Some(-1.0));
        assert_eq!(s.font_size(), FONT_SIZE_MAX - 1.0);
        s.zoom_font(None);
        assert_eq!(
            s.base_style,
            theme::term_style(s.config.font_size, s.config.line_height)
        );
    }

    #[test]
    fn clearing_drops_the_scrollback_and_redraws_the_prompt() {
        let mut s = State::demo_quad();
        let shared = s.active_pane().unwrap().shared.clone();
        shared.feed(b"\x1b]133;A\x07$ \r\n");
        shared.feed("line\r\n".repeat(200).as_bytes());
        shared.clear_written();
        s.clear_terminal();
        assert_eq!(shared.with_parser(|p| p.screen().scrollback_len()), 0);
        assert!(shared.prompts().is_empty());
        assert_eq!(shared.written(), b"\x0c");
        // A running command gets no stray key.
        shared.feed(b"\x1b]133;C;cmdline=top\x07");
        shared.clear_written();
        s.clear_terminal();
        assert!(shared.written().is_empty());
    }

    #[test]
    fn the_editor_command_fills_in_file_and_line() {
        let path = Path::new("C:/my code/a.rs");
        let run = |e: &str| editor_command(e, path, 12);
        assert_eq!(
            run("code -g {file}:{line}"),
            Some((
                "code".into(),
                vec!["-g".into(), "C:/my code/a.rs:12".into()]
            ))
        );
        assert_eq!(
            run("\"C:/Program Files/ed.exe\" -n"),
            Some((
                "C:/Program Files/ed.exe".into(),
                vec!["-n".into(), "C:/my code/a.rs".into()]
            ))
        );
        assert_eq!(run("  "), None);
    }

    #[cfg(windows)]
    #[test]
    fn without_an_editor_nothing_is_run() {
        assert_eq!(default_editor(Path::new("a.TXT")).0, "explorer");
        for name in ["a.bat", "a.exe", "a.ps1", "a.js", "a", "a.txt.lnk"] {
            assert_eq!(default_editor(Path::new(name)).0, "notepad", "{name}");
        }
    }

    #[test]
    fn exports_replace_the_last_one_and_leave_other_files() {
        let dir = std::env::temp_dir().join(format!("halo-export-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mine.txt"), "keep").unwrap();
        write_export(&dir, "halo-1.txt", "one").unwrap();
        let path = write_export(&dir, "halo-1.txt", "two").unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "two");
        assert!(dir.join("mine.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
