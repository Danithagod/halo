//! Benchmarks of what should feel instant: the settings, the palette, and the highlight under the
//! mouse. Each is one input and the frame it makes, without drawing its pixels. Ignored by
//! default; run them optimized:
//!
//! ```text
//! cargo test --profile measure ui_bench -- --ignored --nocapture --test-threads=1
//! ```

use std::time::Instant;

use rune::{Env, Runtime};

use super::State;
use super::page_bench::{FRAME, ms, settle, show};
use crate::config::settings::GROUPS;
use crate::palette::Action;
use crate::theme;
use crate::tiling::Side;

fn app() -> Runtime<State> {
    let mut rt = Runtime::new(
        State::demo_showcase(),
        crate::ui::view,
        (1440.0, 900.0),
        Env::new(true, 1.0),
    );
    for font in theme::FONTS {
        rt.add_font(*font);
    }
    for i in 0..20 {
        rt.update(|s, tx| {
            super::poll(s, f64::from(i) * FRAME, tx);
        });
        rt.frame(FRAME);
    }
    settle(&mut rt);
    rt
}

/// Time `f` and its first frame, `n` times. `between` and what is left to move aren't counted.
fn each(
    rt: &mut Runtime<State>,
    name: &str,
    n: usize,
    f: &mut dyn FnMut(&mut Runtime<State>, usize),
    between: &mut dyn FnMut(&mut Runtime<State>),
) {
    let (mut all, mut builds, mut frames) = (Vec::with_capacity(n), 0, 0);
    for i in 0..n {
        let before = rt.stats.commits;
        let t = Instant::now();
        f(rt, i);
        rt.frame(FRAME);
        all.push(ms(t));
        builds += rt.stats.commits - before;
        frames += settle(rt);
        between(rt);
        settle(rt);
    }
    show(name, all);
    println!(
        "BENCH     {:.1} views built, {:.1} frames after it, {} elements",
        builds as f64 / n as f64,
        frames as f64 / n as f64,
        rt.stats.layout_nodes
    );
}

/// Move the mouse down over a pane's rows, or a dialog's, a row at a time.
fn hover(rt: &mut Runtime<State>, name: &str, [x, y, w, h]: [f32; 4]) {
    let rows = (h / 24.0).floor().max(1.0) as usize;
    rt.pointer_move(x + w * 0.5, y + 1.0);
    settle(rt);
    each(
        rt,
        name,
        100,
        &mut |rt, i| rt.pointer_move(x + w * 0.5, y + 12.0 + 24.0 * (i % rows) as f32),
        &mut |_| {},
    );
}

/// The app with a pane of a kind on a folder with 40 folders and as many files as asked for.
pub fn block(kind: &str, files: usize) -> Runtime<State> {
    let name = format!("halo-ui-bench-{kind}-{files}-{}", std::process::id());
    let folder = std::env::temp_dir().join(name);
    for i in 0..40 {
        std::fs::create_dir_all(folder.join(format!("folder {i}"))).unwrap();
    }
    for i in 0..files {
        std::fs::write(folder.join(format!("file {i}.rs")), "x").unwrap();
    }
    let mut rt = app();
    rt.update(|s, tx| {
        let pane = s.block_pane(kind, &folder.to_string_lossy()).unwrap();
        let id = pane.id;
        s.attach(pane, None, Side::Right);
        s.focus_pane(id);
        s.commit_layout(tx);
    });
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        let t = rt.clock();
        rt.update_if(|s, tx| super::poll(s, t, tx));
        rt.frame(FRAME);
    }
    settle(&mut rt);
    let _ = std::fs::remove_dir_all(folder);
    rt
}

#[test]
#[ignore = "a benchmark"]
fn ui_bench_settings() {
    let mut rt = app();
    let close = &mut |rt: &mut Runtime<State>| rt.update(|s, tx| s.close_settings(tx));
    each(
        &mut rt,
        "open the palette",
        20,
        &mut |rt, _| {
            rt.update(|s, tx| {
                s.run_action(Action::Palette, tx);
            });
        },
        &mut |rt| {
            rt.update(|s, tx| {
                s.palette = false;
                s.commit_layout(tx);
            });
        },
    );
    for (i, (title, _)) in GROUPS.iter().enumerate() {
        each(
            &mut rt,
            &format!("open at {title}"),
            10,
            &mut |rt, _| {
                rt.update(|s, tx| {
                    s.settings_section = i;
                    s.open_settings(tx);
                });
            },
            close,
        );
    }
    rt.update(|s, tx| s.open_settings(tx));
    settle(&mut rt);
    each(
        &mut rt,
        "another section",
        5 * GROUPS.len(),
        &mut |rt, i| {
            let (x, y) = rt.find(&format!("section-{}", i % GROUPS.len())).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
        },
        &mut |_| {},
    );
    for (i, (title, _)) in GROUPS.iter().enumerate() {
        rt.update(|s, tx| {
            s.settings_section = i;
            tx.instant();
        });
        settle(&mut rt);
        hover(
            &mut rt,
            &format!("hover in {title}"),
            [420.0, 150.0, 760.0, 600.0],
        );
    }
    hover(&mut rt, "hover over sections", [226.0, 150.0, 150.0, 300.0]);
}

#[test]
#[ignore = "a benchmark"]
fn ui_bench_hover() {
    for kind in ["browse", "files"] {
        let mut rt = block(kind, 600);
        let rect = rt.state.active_pane().unwrap().rect;
        println!("BENCH {kind}: {rect:?}");
        hover(&mut rt, &format!("hover in {kind}"), rect);
    }
}
