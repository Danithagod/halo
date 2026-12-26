//! Processor and memory in the status bar, for those who turn them on.

use std::time::Duration;

use cpu_times::Times;
use rune::Tx;
use sysinfo::{MemoryRefreshKind, System};

use super::State;
use crate::block::Work;

const EVERY: Duration = Duration::from_secs(2);
const FIRST: Duration = Duration::from_millis(400);

#[derive(Default)]
pub struct Meters {
    work: Option<Work<(Option<Source>, Option<Reading>)>>,
    source: Option<Source>,
    busy: bool,
    pub now: Option<Reading>,
}

/// How much is in use, in percent.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    pub processor: u8,
    pub memory: u8,
}

/// What the next reading is compared with.
struct Source {
    system: System,
    times: Option<Times>,
}

impl Source {
    fn new() -> Option<Self> {
        let mut system = System::new().ok()?;
        let times = cpu_times::now();
        if times.is_none() {
            system.refresh_cpu_usage();
        }
        Some(Self { system, times })
    }

    /// How busy the processor was since the last reading, in percent.
    fn processor(&mut self) -> f64 {
        let now = cpu_times::now();
        let before = std::mem::replace(&mut self.times, now);
        if let (Some(now), Some(before)) = (now, before) {
            return now.used_since(before);
        }
        self.system.refresh_cpu_usage();
        self.system.global_cpu_usage().into()
    }

    fn memory(&mut self) -> f64 {
        let s = &mut self.system;
        s.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        s.used_memory() as f64 / s.total_memory().max(1) as f64 * 100.0
    }
}

fn read(source: Option<Source>) -> (Option<Source>, Option<Reading>) {
    // One reading alone says nothing about the processor, so there are two at the start.
    let wait = if source.is_some() { EVERY } else { FIRST };
    let Some(mut s) = source.or_else(Source::new) else {
        return (None, None);
    };
    std::thread::sleep(wait);
    let now = Reading {
        processor: s.processor().round() as u8,
        memory: s.memory().round() as u8,
    };
    (Some(s), Some(now))
}

impl State {
    /// Take in what was measured, and measure again unless nobody can see it.
    pub(super) fn poll_meters(&mut self, tx: &mut Tx) -> bool {
        let on = self.config.meters && self.live_mode;
        let m = &mut self.meters;
        let mut changed = false;
        while let Some((source, now)) = m.work.as_ref().and_then(Work::next) {
            (m.source, m.busy) = (source, false);
            changed |= m.now != now;
            m.now = now;
        }
        if !on {
            changed |= m.now.is_some();
            *m = Meters::default();
        } else if !m.busy && !self.window_hidden {
            m.busy = true;
            let (source, waker) = (m.source.take(), &self.waker);
            m.work
                .get_or_insert_with(|| Work::new(waker.clone()))
                .run(move |send| send(read(source)));
        }
        if changed {
            tx.instant();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_processor_and_the_memory() {
        let mut s = Source::new().expect("a system to read");
        std::thread::sleep(Duration::from_millis(200));
        for v in [s.processor(), s.memory()] {
            assert!((0.0..=100.0).contains(&v), "{v}");
        }
        assert!(s.memory() > 1.0);
        assert_eq!(cfg!(windows), s.times.is_some());
    }

    #[test]
    fn the_share_in_use_is_what_was_not_idle() {
        let t = |idle, total| Times { idle, total };
        assert_eq!(t(175, 300).used_since(t(100, 200)), 25.0);
        assert_eq!(t(100, 200).used_since(t(100, 200)), 0.0);
    }
}
