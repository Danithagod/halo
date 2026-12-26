//! What must not build the window again: a mouse that passes over text, a wheel at its end, and
//! the reports of a layout. Each of them comes many times a second.

use rune::{Env, Runtime};

use super::State;
use crate::config::settings::GROUPS;
use crate::palette::Action;
use crate::theme;

const FRAME: f64 = 1.0 / 60.0;

fn settle(rt: &mut Runtime<State>) {
    let mut quiet = 0;
    for _ in 0..200 {
        let t = rt.clock();
        rt.update_if(|s, tx| super::poll(s, t, tx));
        quiet = if rt.frame(FRAME) { 0 } else { quiet + 1 };
        if quiet == 12 {
            return;
        }
    }
}

fn app(state: State) -> Runtime<State> {
    let mut rt = Runtime::new(state, crate::ui::view, (1200.0, 800.0), Env::new(true, 1.0));
    for font in theme::FONTS {
        rt.add_font(*font);
    }
    settle(&mut rt);
    rt
}

/// The rect of the pane that has the focus.
fn rect(rt: &Runtime<State>) -> [f32; 4] {
    rt.state.active_pane().unwrap().rect
}

/// How often `f` made the window build itself again. With `check`, Rune builds it all the same,
/// and says so when that shows something new.
fn rebuilds(rt: &mut Runtime<State>, check: bool, f: impl Fn(&mut Runtime<State>)) -> u64 {
    rt.check_live_only(check);
    let before = rt.stats.commits;
    f(rt);
    assert_eq!(rt.live_only_warnings(), [] as [String; 0]);
    rt.stats.commits - before
}

fn moves(rt: &mut Runtime<State>) {
    let [x, y, w, h] = rect(rt);
    for i in 0..60 {
        let at = i as f32 / 60.0;
        // Below the text, where no link is.
        rt.pointer_move(x + w * at, y + h * (0.9 + at * 0.08));
        for _ in 0..if i % 10 == 0 { 20 } else { 1 } {
            rt.frame(FRAME);
        }
    }
}

#[test]
fn a_mouse_over_text_builds_nothing() {
    for state in [State::demo_showcase(), State::demo_quad()] {
        let mut rt = app(state);
        let [x, y, _, h] = rect(&rt);
        rt.pointer_move(x + 1.0, y + h * 0.9);
        settle(&mut rt);
        assert_eq!(rebuilds(&mut rt, false, moves), 0);
        rebuilds(&mut rt, true, moves);
        // Nor when it comes and goes.
        let visits = |rt: &mut Runtime<State>| {
            let [x, y, w, h] = rect(rt);
            for i in 0..20 {
                rt.pointer_move(x + w / 2.0, y + h * 0.9 + i as f32);
                rt.frame(FRAME);
                rt.pointer_leave();
                rt.frame(FRAME);
            }
        };
        assert_eq!(rebuilds(&mut rt, false, visits), 0);
        rebuilds(&mut rt, true, visits);
    }
}

#[test]
fn another_size_builds_the_window_once() {
    let sizes = |rt: &mut Runtime<State>| {
        for i in 1..=20 {
            rt.set_viewport((1200.0 - 7.0 * i as f32, 800.0 - 5.0 * i as f32), 1.0);
            rt.frame(FRAME);
        }
    };
    for state in [State::demo_quad(), State::demo_workspaces()] {
        let mut rt = app(state);
        let n = rebuilds(&mut rt, false, sizes);
        assert!(n <= 21, "20 sizes built the window {n} times");
        settle(&mut rt);
        rt.set_viewport((1200.0, 800.0), 1.0);
        settle(&mut rt);
        rebuilds(&mut rt, true, |rt| {
            sizes(rt);
            for _ in 0..30 {
                rt.frame(FRAME);
            }
        });
    }
}

#[test]
fn a_wheel_with_nothing_to_scroll_builds_nothing() {
    let mut rt = app(State::demo_showcase());
    let [x, y, w, h] = rect(&rt);
    rt.pointer_move(x + w / 2.0, y + h * 0.9);
    settle(&mut rt);
    let wheel = move |rt: &mut Runtime<State>| {
        for _ in 0..20 {
            rt.wheel(x + w / 2.0, y + h * 0.9, -96.0);
            rt.frame(FRAME);
        }
    };
    assert_eq!(rebuilds(&mut rt, false, wheel), 0);
}

/// How many frames `f` leaves the window with after the one that shows it.
fn frames_after(rt: &mut Runtime<State>, f: impl FnOnce(&mut Runtime<State>)) -> usize {
    f(rt);
    rt.frame(FRAME);
    let frames = (0..100).take_while(|_| rt.frame(FRAME)).count();
    settle(rt);
    frames
}

#[test]
fn windows_and_lists_open_at_once() {
    let mut rt = app(State::demo_quad());
    for action in [
        Action::Settings,
        Action::Palette,
        Action::Keys,
        Action::Overview,
        Action::ToggleHelp,
    ] {
        for part in ["opens", "closes"] {
            let frames = frames_after(&mut rt, |rt| {
                rt.update(|s, tx| match part {
                    "opens" => _ = s.run_action(action, tx),
                    _ => {
                        s.leave_cards();
                        s.help = None;
                        s.commit_layout(tx);
                    }
                });
            });
            assert!(frames <= 2, "{action:?} {part} over {frames} more frames");
        }
    }
    rt.update(|s, tx| s.open_settings(tx));
    settle(&mut rt);
    for i in 0..GROUPS.len() {
        let (x, y) = rt.find(&format!("section-{i}")).unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        for _ in 0..6 {
            rt.frame(FRAME);
        }
        let frames = frames_after(&mut rt, |rt| rt.pointer_up(x, y));
        assert_eq!(rt.state.settings_section, i);
        assert!(frames <= 2, "section {i} came over {frames} more frames");
    }
}

#[test]
fn panes_still_glide_to_their_places() {
    let mut rt = app(State::demo_quad());
    let zoom = |rt: &mut Runtime<State>| {
        frames_after(rt, |rt| {
            rt.update(|s, tx| {
                s.run_action(Action::Zoom, tx);
            });
        })
    };
    assert!(zoom(&mut rt) > 5);
    rt.state.chrome.reduced_motion = true;
    assert!(zoom(&mut rt) <= 2);
}

#[test]
fn a_row_under_the_mouse_is_lit_at_once_and_builds_nothing() {
    let mut rt = app(State::demo_quad());
    rt.update(|s, tx| s.open_settings(tx));
    settle(&mut rt);
    for section in 0..GROUPS.len() {
        rt.update(|s, tx| {
            s.settings_section = section;
            tx.instant();
        });
        settle(&mut rt);
        let builds = rt.stats.commits;
        for i in 0..40 {
            // Down the list of sections, and then down the settings.
            let x = if i < 20 { 220.0 } else { 700.0 };
            let y = 120.0 + 28.0 * (i % 20) as f32;
            let frames = frames_after(&mut rt, |rt| rt.pointer_move(x, y));
            assert!(frames <= 1, "{frames} more frames at {x}, {y}");
        }
        assert_eq!(rt.stats.commits, builds, "in section {section}");
    }
}

#[test]
fn files_and_folders_under_the_mouse_are_lit_at_once() {
    for kind in ["browse", "files"] {
        let mut rt = super::ui_bench::block(kind, 20);
        let [x, y, w, _] = rect(&rt);
        let builds = rt.stats.commits;
        for i in 0..20 {
            let at = y + 80.0 + 24.0 * i as f32;
            let frames = frames_after(&mut rt, |rt| rt.pointer_move(x + w / 2.0, at));
            assert!(frames <= 1, "{kind}: {frames} more frames at row {i}");
        }
        assert_eq!(rt.stats.commits, builds, "in {kind}");
    }
}
