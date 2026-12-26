//! Terminal hot-path benchmarks. Ignored by default; run them in release:
//!
//! ```text
//! cargo test --release bench_ -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Each scenario times `TerminalView::sync_if_dirty`, the work Halo does on the UI thread for a
//! dirty pane, on a 50x200 screen with every cell drawn. Parsing is excluded.

use std::time::{Duration, Instant};

use crate::terminal::TerminalView;
use crate::terminal::pty::PaneShared;
use crate::theme;

const ROWS: u16 = 50;
const COLS: u16 = 200;
const ITERS: u32 = 400;

/// A dense, colorful log line that fills the row (`n` keeps every line distinct).
fn line(n: usize) -> String {
    let mut s = format!("\x1b[32m{n:08}\x1b[0m \x1b[1;34mINFO\x1b[0m ");
    let mut col = 14;
    let mut k = n;
    while col + 9 <= COLS as usize {
        s.push_str(&format!(
            "\x1b[3{}m{:08x}\x1b[0m ",
            1 + k % 6,
            k.wrapping_mul(2_654_435_761) as u32
        ));
        k += 1;
        col += 9;
    }
    s
}

fn filled() -> (std::sync::Arc<PaneShared>, TerminalView) {
    let shared = PaneShared::mock(ROWS, COLS);
    for n in 0..ROWS as usize * 2 {
        shared.feed(format!("\r\n{}", line(n)).as_bytes());
    }
    let mut view = TerminalView::new();
    view.sync_if_dirty(&shared, theme::TERM_STYLE);
    (shared, view)
}

fn run(name: &str, mut feed: impl FnMut(&PaneShared, usize)) {
    let (shared, mut view) = filled();
    let mut samples: Vec<Duration> = Vec::with_capacity(ITERS as usize);
    for i in 0..ITERS as usize {
        feed(&shared, i);
        let t = Instant::now();
        view.sync_if_dirty(&shared, theme::TERM_STYLE);
        samples.push(t.elapsed());
    }
    samples.sort();
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    println!(
        "BENCH {name:<22} median {:>9.1} us   p99 {:>9.1} us",
        us(samples[samples.len() / 2]),
        us(samples[samples.len() * 99 / 100]),
    );
}

#[test]
#[ignore = "benchmark"]
fn bench_sync_scenarios() {
    run("no visible change", |s, _| s.mark_dirty());
    run("cursor move", |s, i| {
        s.feed(format!("\x1b[10;{}H", 1 + i % 100).as_bytes())
    });
    run("type one character", |s, i| {
        s.feed(
            format!(
                "\x1b[25;{}H{}",
                1 + i % 150,
                (b'a' + (i % 26) as u8) as char
            )
            .as_bytes(),
        )
    });
    run("scroll one line", |s, i| {
        s.feed(format!("\r\n{}", line(1000 + i)).as_bytes())
    });
    run("scroll five lines", |s, i| {
        for k in 0..5 {
            s.feed(format!("\r\n{}", line(1000 + i * 5 + k)).as_bytes());
        }
    });
    run("full repaint", |s, i| {
        for r in 0..ROWS as usize {
            s.feed(format!("\x1b[{};1H{}", r + 1, line(5000 + i * 50 + r)).as_bytes());
        }
    });
}
