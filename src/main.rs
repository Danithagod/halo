//! Halo bootstrap. The real app lives in the modules below; this file stays thin.

#![forbid(unsafe_code)]

#[cfg(panic = "abort")]
compile_error!("a file that Rune can't color would end Halo: build with `panic = \"unwind\"`");

mod app;
mod block;
mod cli;
mod config;
mod control;
mod hints;
mod host;
#[cfg(test)]
mod hostile;
mod keymap;
mod notify;
mod palette;
mod pipe;
mod plain;
mod preset;
mod prompt;
mod secret;
mod session;
#[cfg(windows)]
mod setup;
mod terminal;
mod theme;
mod tiling;
mod ui;

use rune::{App, AppSpec};

fn main() {
    // Before anything can load a library.
    let _ = guard::only_system_libraries();
    // Whatever started Halo may have switched it off for all that follows.
    ctrl_c::enable();
    #[cfg(windows)]
    if setup::main() {
        return;
    }
    if let Some(code) = cli::main() {
        std::process::exit(code);
    }
    // Tools that draw without a window take arguments.
    if std::env::args_os().len() == 1 {
        // Launch Services starts the app at the filesystem root. Use the user's
        // home for fresh workspaces, before loading any saved pane directories.
        #[cfg(target_os = "macos")]
        if std::env::current_dir().is_ok_and(|p| p == std::path::Path::new("/"))
            && std::env::current_exe().is_ok_and(|p| p.ends_with("Contents/MacOS/halo"))
            && let Some(home) = std::env::home_dir()
        {
            let _ = std::env::set_current_dir(home);
        }
        notify::register();
    }
    #[cfg(windows)]
    guard::leave_empty_console();
    // From `build.rs`.
    #[cfg(windows)]
    rune::set_app_icon_resource(1);
    let spec = AppSpec::<app::State> {
        title: "Halo".into(),
        size: (1440.0, 900.0),
        min_size: Some((860.0, 560.0)),
        init: app::State::init,
        view: ui::view,
        scenes: app::SCENES,
        fonts: theme::FONTS,
        families: (theme::FONT_NAME, theme::FONT_NAME),
        setup: Some(app::setup),
        poll: Some(app::poll),
        on_key: None,
    };
    let app = App::new(spec)
        .color_scheme(rune::ColorScheme::Dark)
        .titlebar(rune::Titlebar::new(theme::TITLEBAR_H))
        .cpu_first(app::drawn_by())
        .release_gpu_when_minimized(std::time::Duration::from_secs(30))
        .on_key_capture(app::on_key_capture)
        .on_ime(app::on_ime)
        .on_window_event(app::on_window_event)
        .on_close_request(app::on_close_request)
        .on_quit(app::on_quit)
        .global_shortcut(&app::quake_hotkey(), app::on_quake_shortcut);
    let handle = app.handle();
    app::watch_shortcuts(move || handle.take_shortcut_errors());
    app.run();
}
