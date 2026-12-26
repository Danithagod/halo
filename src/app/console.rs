//! The quake console: a shell of its own, dropped over the stage or shown in its own window.

use rune::{SharedWindowSpec, Tx, WindowOptions};

use super::{QUAKE_DEMO, QUAKE_ID, State};
use crate::terminal::Pane;
use crate::terminal::pty::PaneShared;
use crate::ui;

/// The key of the console's own window.
const WINDOW: &str = "quake";

impl State {
    /// Whether the console is on screen, wherever that is.
    pub fn quake_shown(&self) -> bool {
        self.quake_open || self.quake_window.is_some()
    }

    /// Whether the keys go to the console's own window.
    pub fn quake_in_front(&self) -> bool {
        self.quake_open && self.quake_window.is_some()
    }

    /// Whether one of Halo's windows has the keyboard.
    pub fn in_front(&self) -> bool {
        self.window_focused || self.quake_in_front()
    }

    pub fn toggle_quake(&mut self, tx: &mut Tx) {
        if self.quake_open {
            self.close_quake(tx);
        } else {
            self.open_quake(tx);
        }
    }

    /// Show the console and give it the keys. Its shell starts the first time.
    pub fn open_quake(&mut self, tx: &mut Tx) {
        self.ensure_quake();
        self.leader = false;
        self.move_mode = false;
        self.ime_preedit.clear();
        self.quake_open = true;
        if self.quake_window.is_some() {
            tx.focus_window(WINDOW);
        } else if self.config.quake_window {
            self.quake_window = Some(tx.open_shared_window(window()));
        } else {
            tx.focus_window("main");
        }
        self.commit_layout(tx);
    }

    /// Put the console away. Its shell keeps running.
    pub fn close_quake(&mut self, tx: &mut Tx) {
        if !self.quake_shown() {
            return;
        }
        if let Some(window) = self.quake_window.take() {
            window.close();
        }
        self.quake_open = false;
        self.leader = false;
        self.commit_layout(tx);
    }

    /// Give the console a shell in the active pane's folder, or demo output in scenes and tests.
    pub(super) fn ensure_quake(&mut self) {
        if self.quake.is_some() {
            return;
        }
        let cwd = self
            .active_pane()
            .map(Pane::current_dir)
            .unwrap_or_default();
        let (shared, shell, cwd) = if self.live_mode && self.waker.is_some() {
            self.spawn_backing(QUAKE_ID, 20, 100, Some(&cwd))
        } else {
            let shared = PaneShared::mock(20, 100);
            shared.feed(QUAKE_DEMO.as_bytes());
            (shared, "pwsh".to_string(), "~/halo".to_string())
        };
        let mut pane = Pane::new(QUAKE_ID, shared, shell, cwd);
        pane.view.bell_enabled = self.config.bell;
        self.quake = Some(pane);
    }
}

/// The console's window: over other programs, along the top of the display.
fn window() -> SharedWindowSpec<State> {
    let displays = rune::displays();
    let display = displays.iter().find(|d| d.primary).or(displays.first());
    let mut options = WindowOptions::default()
        .borderless(true)
        .always_on_top(true)
        .resizable(false)
        .min_size((0.0, 0.0))
        .windows(|w| w.tool_window(true))
        .linux(|l| l.skip_taskbar(true));
    let mut size = (1200.0, 480.0);
    if let Some(display) = display {
        let (at, (w, h)) = display.work_area();
        let scale = display.scale.max(0.5) as f32;
        size = (w as f32 / scale, ui::quake::panel_height(h as f32 / scale));
        options = options
            .position(at)
            .physical_size((w, (size.1 * scale).round() as u32));
    }
    SharedWindowSpec::new(WINDOW, "Halo console", size, ui::quake::window)
        .options(options)
        .on_key_capture(super::on_key_capture)
        .on_ime(super::on_ime)
        .on_focus(on_focus)
        .on_close(on_close)
}

fn on_focus(s: &mut State, focused: bool, tx: &mut Tx) {
    if s.quake_window.is_none() || s.quake_open == focused {
        return;
    }
    s.quake_open = focused;
    if !focused && s.config.quake_autohide {
        s.close_quake(tx);
    }
    tx.instant();
}

fn on_close(s: &mut State, tx: &mut Tx) {
    if s.quake_window.take().is_some() {
        s.quake_open = false;
        tx.instant();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_of_its_own_takes_the_keys_while_it_is_in_front() {
        let mut s = State::demo_showcase();
        let mut tx = Tx::default();
        s.config.quake_window = true;
        s.config.quake_autohide = false;
        s.window_focused = true;
        let tile = s.active_pane().unwrap().id;

        s.toggle_quake(&mut tx);
        assert!(s.quake_in_front());
        assert_eq!(s.active_pane().unwrap().id, QUAKE_ID);

        // Another window in front: the console stays on screen, the keys go to the tiles.
        on_focus(&mut s, false, &mut tx);
        assert!(s.quake_shown() && !s.quake_in_front());
        assert_eq!(s.active_pane().unwrap().id, tile);

        // The keys bring it back to the front, then put it away.
        s.toggle_quake(&mut tx);
        assert!(s.quake_in_front());
        s.toggle_quake(&mut tx);
        assert!(!s.quake_shown());
        assert!(s.quake.is_some(), "its shell keeps running");

        // It can hide by itself.
        s.config.quake_autohide = true;
        s.toggle_quake(&mut tx);
        on_focus(&mut s, false, &mut tx);
        assert!(!s.quake_shown());

        // Closed by the system.
        s.toggle_quake(&mut tx);
        on_close(&mut s, &mut tx);
        assert!(!s.quake_shown());
    }
}
