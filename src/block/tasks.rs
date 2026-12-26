//! The task manager: programs by the processor time and memory they take. It is read every two
//! seconds while it is on show, and not at all otherwise.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use rune::{Key, Waker};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use super::{
    Ask, Block, Canvas, Fill, Paint, Press, Span, Tone, Work, fit, keep_in_view, span, text_width,
};
use crate::hints::{Hints, key};

const EVERY: Duration = Duration::from_secs(2);
/// The time between the first two readings: one alone says nothing about the processor.
const FIRST: Duration = Duration::from_millis(400);

#[derive(Clone, Debug, PartialEq)]
struct Program {
    id: u32,
    parent: u32,
    name: String,
    /// Share of the whole processor, in percent.
    cpu: f32,
    memory: u64,
    /// When it was started: ids are used again.
    start: u64,
}

struct Sample {
    system: Option<System>,
    programs: Vec<Program>,
    used: u64,
    total: u64,
}

enum Read {
    Sample(Box<Sample>),
    Ended(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sort {
    Cpu,
    Memory,
    Name,
}

pub struct Tasks {
    work: Work<Read>,
    /// Kept between readings, and dropped when out of sight.
    system: Option<System>,
    readings: u32,
    reading: bool,
    programs: Vec<Program>,
    memory: (u64, u64),
    sort: Sort,
    tree: bool,
    /// Only what the shell of the terminal used last has started.
    own: bool,
    shell: Option<u32>,
    filter: String,
    filtering: bool,
    /// What is listed: the program's place, and how deep it is in the tree.
    rows: Vec<(usize, usize)>,
    /// `None` until somebody chooses: the first row, whatever program is there.
    selected: Option<u32>,
    top: usize,
    height: usize,
    /// The program to end, if the answer is yes.
    ending: Option<Program>,
    note: String,
}

fn sample(mut system: Option<System>, wait: Duration) -> Sample {
    std::thread::sleep(wait);
    if system.is_none() {
        system = System::new().ok();
    }
    let Some(s) = &mut system else {
        return Sample {
            system,
            programs: Vec::new(),
            used: 0,
            total: 0,
        };
    };
    let what = ProcessRefreshKind::nothing().with_cpu().with_memory();
    s.refresh_processes_specifics(ProcessesToUpdate::All, true, what);
    s.refresh_memory();
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f32;
    let programs = (s.processes().values())
        // Threads, as Linux lists them, and what Windows calls the idle process.
        .filter(|p| p.pid().as_u32() != 0 && p.thread_kind().is_none())
        .map(|p| Program {
            id: p.pid().as_u32(),
            parent: p.parent().map_or(0, Pid::as_u32),
            name: p.name().to_string_lossy().into_owned(),
            cpu: p.cpu_usage() / cores,
            memory: p.memory(),
            start: p.start_time(),
        })
        .collect();
    Sample {
        used: s.used_memory(),
        total: s.total_memory(),
        programs,
        system,
    }
}

/// End a program, if the id still is the one that was chosen.
fn end(program: &Program) -> String {
    let id = Pid::from_u32(program.id);
    let what = format!("{} ({})", program.name, program.id);
    let Ok(mut s) = System::new() else {
        return format!("{what} can't be ended");
    };
    s.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[id]),
        true,
        ProcessRefreshKind::nothing(),
    );
    match s.process(id) {
        Some(p) if p.start_time() == program.start && *p.name() == *program.name => {
            if p.kill() {
                format!("ended {what}")
            } else {
                format!("{what} can't be ended: it may belong to somebody else")
            }
        }
        _ => format!("{what} has ended already"),
    }
}

/// Bytes, for people.
pub fn bytes(n: u64) -> String {
    let mb = n as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{mb:.0} MB")
    }
}

impl Tasks {
    pub fn new(waker: Option<Waker>) -> Self {
        Self {
            work: Work::new(waker),
            system: None,
            readings: 0,
            reading: false,
            programs: Vec::new(),
            memory: (0, 0),
            sort: Sort::Cpu,
            tree: false,
            own: false,
            shell: None,
            filter: String::new(),
            filtering: false,
            rows: Vec::new(),
            selected: None,
            top: 0,
            height: 1,
            ending: None,
            note: String::new(),
        }
    }

    fn read(&mut self) {
        self.reading = true;
        let system = self.system.take();
        let wait = match self.readings {
            0 => Duration::ZERO,
            1 => FIRST,
            _ => EVERY,
        };
        self.work
            .run(move |send| send(Read::Sample(Box::new(sample(system, wait)))));
    }

    /// The children of each program. One that is younger than its child has only got the id.
    fn children(&self) -> HashMap<u32, Vec<usize>> {
        let start: HashMap<u32, u64> = self.programs.iter().map(|p| (p.id, p.start)).collect();
        let mut out: HashMap<u32, Vec<usize>> = HashMap::new();
        for (i, p) in self.programs.iter().enumerate() {
            let real = p.parent != p.id && start.get(&p.parent).is_some_and(|s| *s <= p.start);
            out.entry(if real { p.parent } else { 0 })
                .or_default()
                .push(i);
        }
        out
    }

    fn refresh(&mut self) {
        let old = self.at();
        let order = self.sort;
        self.programs.sort_by(|a, b| {
            let name = || (a.name.to_lowercase(), a.id).cmp(&(b.name.to_lowercase(), b.id));
            match order {
                Sort::Cpu => b
                    .cpu
                    .total_cmp(&a.cpu)
                    .then(b.memory.cmp(&a.memory))
                    .then_with(name),
                Sort::Memory => b.memory.cmp(&a.memory).then_with(name),
                Sort::Name => name(),
            }
        });
        let children = self.children();
        let root = if self.own { self.shell } else { None };
        let mut rows = Vec::new();
        if self.tree || self.own {
            let from = match root {
                Some(id) => self
                    .programs
                    .iter()
                    .position(|p| p.id == id)
                    .into_iter()
                    .collect(),
                None if self.own => Vec::new(),
                None => children.get(&0).cloned().unwrap_or_default(),
            };
            let mut stack: Vec<(usize, usize)> = from.iter().rev().map(|i| (*i, 0)).collect();
            let mut seen = HashSet::new();
            while let Some((i, depth)) = stack.pop() {
                let id = self.programs[i].id;
                if seen.insert(id) {
                    rows.push((i, depth));
                    let below = children.get(&id).into_iter().flatten().rev();
                    stack.extend(below.map(|i| (*i, depth + 1)));
                }
            }
            if !self.tree {
                rows.sort_unstable();
            }
        } else {
            rows = (0..self.programs.len()).map(|i| (i, 0)).collect();
        }
        let filter = self.filter.to_lowercase();
        if !filter.is_empty() {
            rows.retain(|(i, _)| {
                let p = &self.programs[*i];
                p.name.to_lowercase().contains(&filter) || p.id.to_string() == filter
            });
        }
        if !self.tree || !filter.is_empty() {
            rows.iter_mut().for_each(|r| r.1 = 0);
        }
        self.rows = rows;
        // The selected program is gone: stay about here.
        if self.selected.is_some()
            && !self
                .rows
                .iter()
                .any(|(i, _)| Some(self.programs[*i].id) == self.selected)
        {
            self.select(old);
        }
    }

    fn at(&self) -> usize {
        let is = |(i, _): &(usize, usize)| self.programs.get(*i).map(|p| p.id) == self.selected;
        self.rows.iter().position(is).unwrap_or(0)
    }

    fn select(&mut self, row: usize) {
        let row = row.min(self.rows.len().saturating_sub(1));
        self.selected = self.rows.get(row).map(|(i, _)| self.programs[*i].id);
    }

    fn step(&mut self, by: isize) {
        self.select(self.at().saturating_add_signed(by));
    }

    fn ask_to_end(&mut self) {
        self.step(0);
        let id = self.selected;
        let program = self.programs.iter().find(|p| Some(p.id) == id).cloned();
        if program.as_ref().is_some_and(|p| p.id == std::process::id()) {
            self.note = "that is Halo itself".into();
        } else {
            self.ending = program;
        }
    }

    fn head(&self, cols: usize) -> Vec<Span> {
        if let Some(p) = &self.ending {
            let text = format!("End {} ({})? What it hasn't saved is lost.", p.name, p.id);
            return vec![span(text, Tone::Yellow), span(" y yes · n no", Tone::Muted)];
        }
        if !self.note.is_empty() {
            return vec![span(crate::hints::sentence(&self.note), Tone::Yellow)];
        }
        if self.filtering || !self.filter.is_empty() {
            let cursor = Paint {
                reverse: self.filtering,
                ..Tone::Accent.into()
            };
            return vec![
                span("/", Tone::Accent),
                span(self.filter.as_str(), Tone::Strong),
                span(" ", cursor),
            ];
        }
        let cpu: f32 = self.programs.iter().map(|p| p.cpu).sum();
        let (used, total) = self.memory;
        let own = if self.own { " of this terminal" } else { "" };
        let text = format!(
            "CPU {:.0}% · memory {} of {} · {} programs{own}",
            cpu.min(100.0),
            bytes(used),
            bytes(total),
            self.rows.len()
        );
        vec![span(fit(&text, cols), Tone::Muted)]
    }
}

/// `name` at the left and the numbers at the right.
fn cells(name: &str, cols: usize, [id, cpu, memory]: [&str; 3]) -> (String, String) {
    let right = if cols >= 44 {
        format!("{id:>8}{cpu:>8}{memory:>10}")
    } else {
        format!("{cpu:>7}{memory:>9}")
    };
    let room = cols.saturating_sub(right.len());
    let name = fit(name, room.saturating_sub(1));
    let gap = " ".repeat(room.saturating_sub(text_width(&name)));
    (name, gap + &right)
}

impl Block for Tasks {
    fn kind(&self) -> &'static str {
        "tasks"
    }

    fn title(&self) -> String {
        String::new()
    }

    fn saved(&self) -> String {
        String::new()
    }

    fn hints(&self) -> Hints {
        if self.ending.is_some() {
            return [key("y", "end it"), key("Esc", "cancel")].into();
        }
        if self.filtering {
            return [key("Enter", "keep"), key("Esc", "clear")].into();
        }
        [
            key("x", "end"),
            key("/", "filter"),
            key("p", "this terminal's"),
            key("c", "sort by processor"),
            key("m", "sort by memory"),
            key("n", "sort by name"),
            key("t", "as a tree"),
            key("q", "close"),
        ]
        .into()
    }

    fn draw(&mut self, c: &mut Canvas) {
        if self.programs.is_empty() {
            return c.line(0, Fill::None, &[span("Reading…", Tone::Faint)]);
        }
        let head = self.head(c.cols);
        c.line(0, Fill::None, &head);
        let mark = |s: Sort, name: &str| {
            if s == self.sort {
                format!("{name}↓")
            } else {
                name.into()
            }
        };
        let (name, rest) = cells(
            &mark(Sort::Name, "name"),
            c.cols,
            ["id", &mark(Sort::Cpu, "cpu"), &mark(Sort::Memory, "memory")],
        );
        c.line(
            1,
            Fill::None,
            &[span(name, Tone::Faint), span(rest, Tone::Faint)],
        );
        self.height = c.rows.saturating_sub(2).max(1);
        let at = self.at();
        self.top = keep_in_view(self.top, at, self.height)
            .min(self.rows.len().saturating_sub(self.height));
        for (n, (i, depth)) in self
            .rows
            .iter()
            .enumerate()
            .skip(self.top)
            .take(self.height)
        {
            let p = &self.programs[*i];
            let selected = n == at;
            let fill = if selected { Fill::Selected } else { Fill::None };
            let name = format!("{}{}", "  ".repeat((*depth).min(12)), p.name);
            let cpu = format!("{:.1}%", p.cpu);
            // Of programs with other rights Windows tells next to nothing.
            let memory = if p.memory == 0 {
                "–".into()
            } else {
                bytes(p.memory)
            };
            let (name, rest) = cells(&name, c.cols, [&p.id.to_string(), &cpu, &memory]);
            let tone = if selected { Tone::Strong } else { Tone::Text };
            let numbers = if p.cpu >= 10.0 {
                Tone::Yellow
            } else {
                Tone::Muted
            };
            c.line(
                2 + n - self.top,
                fill,
                &[span(name, tone), span(rest, numbers)],
            );
        }
    }

    fn key(&mut self, press: &Press, asks: &mut Vec<Ask>) -> bool {
        self.note.clear();
        if let Some(program) = self.ending.take() {
            if press.typed() == Some("y") {
                self.work.run(move |send| send(Read::Ended(end(&program))));
            }
            return true;
        }
        if self.filtering {
            match press.key {
                Key::Enter => self.filtering = false,
                Key::Escape => {
                    self.filtering = false;
                    self.filter.clear();
                }
                Key::Backspace => drop(self.filter.pop()),
                Key::Up => self.step(-1),
                Key::Down => self.step(1),
                _ => self.filter.push_str(press.typed().unwrap_or_default()),
            }
            self.refresh();
            return true;
        }
        if !press.plain() {
            return false;
        }
        let page = self.height as isize;
        match press.key {
            Key::Up => self.step(-1),
            Key::Down => self.step(1),
            Key::PageUp => self.step(-page),
            Key::PageDown => self.step(page),
            Key::Home => self.select(0),
            Key::End => self.select(usize::MAX),
            Key::Delete => self.ask_to_end(),
            Key::Escape if !self.filter.is_empty() => self.filter.clear(),
            Key::Escape => asks.push(Ask::Leave),
            _ => match press.typed() {
                Some("k") => self.step(-1),
                Some("j") => self.step(1),
                Some("c") => self.sort = Sort::Cpu,
                Some("m") => self.sort = Sort::Memory,
                Some("n") => self.sort = Sort::Name,
                Some("t") => self.tree = !self.tree,
                Some("p") => self.own = !self.own,
                Some("/") => self.filtering = true,
                Some("x") => self.ask_to_end(),
                Some("q") => asks.push(Ask::Close),
                _ => return false,
            },
        }
        self.refresh();
        true
    }

    fn text(&mut self, text: &str) {
        if self.filtering {
            self.filter.extend(text.chars().filter(|c| !c.is_control()));
            self.refresh();
        }
    }

    fn click(&mut self, row: usize, _col: usize, _clicks: u32, _asks: &mut Vec<Ask>) {
        if row >= 2 && self.top + row - 2 < self.rows.len() {
            self.ending = None;
            self.select(self.top + row - 2);
        }
    }

    fn scroll(&mut self, lines: isize) {
        self.step(lines);
    }

    fn poll(&mut self, shown: bool) -> bool {
        let mut any = false;
        while let Some(read) = self.work.next() {
            any = true;
            match read {
                Read::Sample(s) => {
                    self.reading = false;
                    self.readings += 1;
                    self.memory = (s.used, s.total);
                    self.programs = s.programs;
                    self.system = s.system;
                    self.refresh();
                }
                Read::Ended(what) => self.note = what,
            }
        }
        if !shown {
            (self.system, self.readings) = (None, 0);
        } else if !self.reading && self.work.waker().is_some() {
            self.read();
        }
        any
    }

    fn shell(&mut self, id: Option<u32>) {
        if self.shell != id {
            self.shell = id;
            self.refresh();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::drawn;
    use super::*;

    fn some() -> Tasks {
        let mut t = Tasks::new(None);
        let p = |id, parent, name: &str, cpu, mb: u64, start| Program {
            id,
            parent,
            name: name.into(),
            cpu,
            memory: mb << 20,
            start,
        };
        t.programs = vec![
            p(10, 0, "shell.exe", 0.0, 50, 5),
            p(11, 10, "cargo.exe", 1.0, 80, 6),
            p(12, 11, "rustc.exe", 60.0, 2048, 7),
            p(13, 99, "alone.exe", 2.0, 10, 1),
            // Its parent's id went to a younger program.
            p(14, 12, "orphan.exe", 0.5, 0, 2),
        ];
        t.shell = Some(10);
        t.refresh();
        t
    }

    fn typed(t: &mut Tasks, text: &str) {
        for c in text.chars() {
            let key = Key::Text(c.to_string());
            t.key(
                &Press {
                    key: &key,
                    ctrl: false,
                    alt: false,
                    shift: false,
                },
                &mut Vec::new(),
            );
        }
    }

    fn names(t: &mut Tasks) -> Vec<String> {
        let all = drawn(t, 8, 50)
            .into_iter()
            .skip(2)
            .filter(|l| !l.is_empty());
        all.map(|l| l.split(".exe").next().unwrap().to_string())
            .collect()
    }

    #[test]
    fn programs_are_sorted_filtered_and_shown_as_a_tree() {
        let mut t = some();
        assert_eq!(
            names(&mut t),
            ["rustc", "alone", "cargo", "orphan", "shell"]
        );
        assert_eq!(
            drawn(&mut t, 3, 50)[2],
            "rustc.exe                     12   60.0%    2.0 GB"
        );
        typed(&mut t, "n");
        assert_eq!(
            names(&mut t),
            ["alone", "cargo", "orphan", "rustc", "shell"]
        );
        typed(&mut t, "tm");
        assert_eq!(
            names(&mut t),
            ["shell", "  cargo", "    rustc", "alone", "orphan"]
        );
        typed(&mut t, "tp");
        assert_eq!(names(&mut t), ["rustc", "cargo", "shell"]);
        typed(&mut t, "/car");
        assert_eq!(names(&mut t), ["cargo"]);
        assert_eq!(drawn(&mut t, 3, 50)[0], "/car");
    }

    #[test]
    fn the_first_row_is_selected_until_another_is_chosen() {
        let mut t = some();
        assert_eq!(t.at(), 0);
        typed(&mut t, "n");
        assert_eq!((t.selected, t.at()), (None, 0));
        t.step(0);
        let first = t.selected;
        typed(&mut t, "m");
        assert!(first.is_some() && t.selected == first);
    }

    #[test]
    fn the_selection_stays_on_its_program() {
        let mut t = some();
        t.step(1);
        assert_eq!(t.selected, Some(13));
        typed(&mut t, "n");
        assert_eq!((t.selected, t.at()), (Some(13), 0));
        t.programs.retain(|p| p.id != 13);
        t.refresh();
        assert_eq!(t.selected, Some(11));
    }

    #[test]
    fn a_program_is_ended_only_after_a_yes_and_only_if_it_is_the_same() {
        let mut child = if cfg!(windows) {
            std::process::Command::new("ping")
                .args(["-n", "30", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn()
        } else {
            std::process::Command::new("sleep").arg("30").spawn()
        }
        .unwrap();
        let mut t = Tasks::new(None);
        t.programs = sample(None, Duration::ZERO).programs;
        t.refresh();
        assert!(
            t.programs
                .iter()
                .any(|p| p.id == std::process::id() && p.memory > 0)
        );
        t.selected = Some(child.id());
        typed(&mut t, "xn");
        assert!(t.ending.is_none() && child.try_wait().unwrap().is_none());
        let mut other = t
            .programs
            .iter()
            .find(|p| p.id == child.id())
            .unwrap()
            .clone();
        other.start += 1;
        assert!(end(&other).contains("already"));
        assert!(child.try_wait().unwrap().is_none());
        typed(&mut t, "xy");
        t.poll(false);
        assert!(t.note.starts_with("ended "), "{}", t.note);
        assert!(!child.wait().unwrap().success());
        t.selected = Some(std::process::id());
        typed(&mut t, "x");
        assert!(t.ending.is_none() && t.note.contains("itself"));
    }
}
