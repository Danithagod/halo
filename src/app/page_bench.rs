//! Benchmarks of Markdown pages, through the whole interface: a key press or a wheel step, and
//! the frame it makes. Ignored by default; run them optimized:
//!
//! ```text
//! cargo test --profile measure page_bench -- --ignored --nocapture --test-threads=1
//! ```

use std::path::PathBuf;
use std::time::Instant;

use rune::{Env, Key, KeyEvent, Mods, Runtime};

use super::State;
use crate::theme;

#[global_allocator]
static ALLOC: procwatch::alloc::Counting = procwatch::alloc::Counting::system();

pub const FRAME: f64 = 1.0 / 60.0;

fn heap() -> f64 {
    procwatch::alloc::heap().map_or(0.0, |h| h.live as f64 / (1024.0 * 1024.0))
}

pub fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

/// Median, the slowest of twenty, and the slowest.
pub fn show(name: &str, mut all: Vec<f64>) {
    all.sort_by(f64::total_cmp);
    let at = |p: f64| all[((all.len() - 1) as f64 * p).round() as usize];
    println!(
        "BENCH   {name:<26} median {:>8.2} ms   p95 {:>8.2} ms   max {:>8.2} ms",
        at(0.5),
        at(0.95),
        at(1.0)
    );
}

/// A long guide with a bit of everything.
pub fn guide(sections: usize) -> String {
    let mut out = String::from("# A long guide\n\n");
    for i in 0..sections {
        out.push_str(&format!(
            "## Section {i}\n\nA paragraph with **bold**, *italic*, `code {i}` and a \
             [link](https://example.com/{i}). It goes on for a while, so that it takes more than \
             one line on any screen, as text in a guide does.\n\n\
             - [ ] open {i}\n- [x] done with **bold**\n  - nested item {i}\n\n\
             1. first\n2. second\n\n> A quote about {i}.\n\n"
        ));
        if i % 3 == 0 {
            out.push_str(&format!(
                "| Name | Value | Note |\n|---|---:|---|\n| a{i} | {i} | text |\n| b | 2 | more `code` |\n\n"
            ));
        }
        if i % 4 == 0 {
            out.push_str(&format!(
                "```rust\nfn f{i}(x: usize) -> usize {{\n    // A comment\n    let y = x + {i};\n    y * 2\n}}\n```\n\n"
            ));
        }
        if i % 20 == 0 {
            out.push_str(&format!(
                "```mermaid\nflowchart TD\n  A{i}[Start {i}] --> B{{Is it?}}\n  B -->|yes| C[Go]\n  B -->|no| D[Stop]\n  C --> E[End]\n```\n\n"
            ));
        }
    }
    out
}

/// The app with a page on `text`, as large as a window on a laptop.
fn app(name: &str, text: &str) -> (Runtime<State>, PathBuf) {
    let path = std::env::temp_dir().join(format!("halo-bench-{}-{name}.md", std::process::id()));
    std::fs::write(&path, text).unwrap();
    let mut rt = Runtime::new(
        State::demo_showcase(),
        crate::ui::view,
        (1440.0, 900.0),
        Env::new(true, 1.5),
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
    (rt, path)
}

fn key(rt: &mut Runtime<State>, key: Key, mods: Mods) {
    let ev = KeyEvent { key, mods };
    let mut taken = false;
    rt.update(|s, tx| taken = super::on_key_capture(s, &ev, tx));
    if !taken {
        rt.key(ev);
    }
}

pub fn settle(rt: &mut Runtime<State>) -> usize {
    (0..240).take_while(|_| rt.frame(FRAME)).count()
}

fn run(name: &str, text: &str) {
    let (mut rt, path) = app(name, text);
    println!(
        "BENCH {name}: {} KB, {} lines",
        text.len() / 1024,
        text.lines().count()
    );
    let before = heap();
    let t = Instant::now();
    rt.update(|s, tx| {
        s.view_file(&path, 0, true, tx);
        s.toggle_zoom();
        s.poll_blocks(tx);
    });
    rt.frame(FRAME);
    let open = ms(t);
    let frames = settle(&mut rt);
    println!(
        "BENCH   open {open:.1} ms, {frames} frames to settle, {:.1} MB, {} elements",
        heap() - before,
        rt.stats.layout_nodes
    );

    let each =
        |rt: &mut Runtime<State>, n: usize, f: &mut dyn FnMut(&mut Runtime<State>, usize)| {
            let mut all = Vec::with_capacity(n);
            for i in 0..n {
                let t = Instant::now();
                f(rt, i);
                rt.frame(FRAME);
                all.push(ms(t));
            }
            all
        };
    let letter = |c: &str| Key::Text(c.into());
    let plain = Mods::default();

    let all = each(&mut rt, 120, &mut |rt, _| rt.wheel(700.0, 450.0, -480.0));
    show("scroll a step", all);
    println!("BENCH   after scrolling {:.1} MB", heap() - before);
    settle(&mut rt);
    let all = each(&mut rt, 20, &mut |rt, _| key(rt, letter(" "), plain));
    show("tick a box", all);
    let all = each(&mut rt, 10, &mut |rt, i| {
        rt.update(|s, tx| {
            let id = s.active_pane().unwrap().id;
            s.with_block(id, tx, |b, _| {
                b.find(["para", "parag", "bold"][i % 3]);
                true
            });
        });
    });
    show("search", all);
    rt.update(|s, tx| {
        let id = s.active_pane().unwrap().id;
        s.with_block(id, tx, |b, _| {
            b.find("");
            true
        });
    });
    settle(&mut rt);

    let all = each(&mut rt, 1, &mut |rt, _| key(rt, letter("e"), plain));
    show("start to write", all);
    settle(&mut rt);
    println!("BENCH   while writing {:.1} MB", heap() - before);
    let words = "type **bold** words, ".split("").filter(|c| !c.is_empty());
    let words: Vec<&str> = words.collect();
    let all = each(&mut rt, 120, &mut |rt, i| {
        key(rt, letter(words[i % words.len()]), plain);
    });
    show("type a letter", all);
    let all = each(&mut rt, 60, &mut |rt, _| key(rt, Key::Down, plain));
    show("cursor down", all);
    let all = each(&mut rt, 10, &mut |rt, _| key(rt, Key::Enter, plain));
    show("new line", all);
    let ctrl = Mods {
        ctrl: true,
        ..Mods::default()
    };
    let all = each(&mut rt, 10, &mut |rt, _| key(rt, letter("z"), ctrl));
    show("undo", all);
    let all = each(&mut rt, 60, &mut |rt, _| rt.wheel(700.0, 450.0, -480.0));
    show("scroll while writing", all);
    println!("BENCH   after writing {:.1} MB", heap() - before);
    let all = each(&mut rt, 1, &mut |rt, _| key(rt, Key::Escape, plain));
    show("back to reading", all);
    let _ = std::fs::remove_file(path);
}

#[test]
#[ignore = "a benchmark"]
fn page_bench_small() {
    run("small", &guide(8));
}

#[test]
#[ignore = "a benchmark"]
fn page_bench_large() {
    run("large", &guide(500));
}

#[test]
#[ignore = "a benchmark"]
fn page_bench_huge() {
    run("huge", &guide(2_000));
}
