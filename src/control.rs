//! The window's end of the command line ([`crate::cli`]): a pipe that takes requests from shells
//! inside Halo.
//!
//! Whoever can use it can type into every pane. Only the shells Halo starts are given its address
//! ([`crate::pipe`]).

use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use interprocess::local_socket::traits::ListenerExt as _;
use rune::{Key, KeyEvent, Mods, Waker};
use rune_json::{Value, json, parse_owned};

use crate::block::paths::clean;
use crate::cli::{self, Cmd, FAILED, Input, Part, TIMED_OUT, Until};
use crate::pipe::{Address, Stream};
use crate::terminal::input::{encode_key, encode_paste};
use crate::terminal::pty::PaneShared;
use crate::tiling::PaneId;

/// The longest request, and how many are served at once.
const MAX_REQUEST: u64 = 1 << 20;
const MAX_CLIENTS: usize = 64;
/// How often a wait looks at its pane.
const LOOK: Duration = Duration::from_millis(15);
/// How long a new shell may take to show its first prompt before it is typed into anyway.
const START: Duration = Duration::from_secs(5);

/// What a request asks of the app, and where the answer goes.
pub struct Request {
    pub cmd: Cmd,
    /// The pane it came from.
    pub from: Option<PaneId>,
    pub reply: Sender<Answer>,
}

pub enum Answer {
    Done(String),
    Failed(String),
    /// The pane the rest is about, which doesn't need the app.
    Pane(Arc<PaneShared>),
    /// A new pane, and what to print about it.
    Opened(Arc<PaneShared>, String),
    Events(Receiver<String>),
}

/// The app's side: requests to answer, and what a shell needs to send some.
pub struct Control {
    pub requests: Receiver<Request>,
    pub address: Address,
}

/// Open the pipe. `waker` gets the app to look at [`Control::requests`]. Shells that outlived a
/// window know the address it had, so the next one takes over that `address`, unless a window
/// still uses it.
pub fn start(waker: Waker, address: Option<Address>) -> io::Result<Control> {
    let taken_over = address.and_then(|a| Some((a.take_over().ok()?, a)));
    let (listener, address) = match taken_over {
        Some(all) => all,
        None => {
            let address = Address::new("halo")?;
            (address.listen()?, address)
        }
    };
    let (send, requests) = mpsc::channel();
    let expected = Arc::new(address.clone());
    std::thread::Builder::new()
        .name("halo-control".into())
        .spawn(move || {
            let clients = Arc::new(AtomicUsize::new(0));
            for stream in listener.incoming() {
                let Ok(stream) = stream else {
                    // Don't spin if the system keeps refusing.
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                };
                if clients.fetch_add(1, Ordering::AcqRel) >= MAX_CLIENTS {
                    clients.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                let (send, waker) = (send.clone(), waker.clone());
                let address = Arc::clone(&expected);
                let served = Arc::clone(&clients);
                let thread = std::thread::Builder::new().name("halo-client".into());
                let spawned = thread.spawn(move || {
                    let _ = serve(&stream, &address, &send, &waker);
                    served.fetch_sub(1, Ordering::AcqRel);
                });
                if spawned.is_err() {
                    clients.fetch_sub(1, Ordering::AcqRel);
                }
            }
        })?;
    Ok(Control { requests, address })
}

/// Only a number JSON can't hold makes this fail, and none is ever sent.
pub fn written(value: &Value) -> String {
    rune_json::to_string(value).unwrap_or_default()
}

fn say(mut stream: &Stream, answer: &Value) -> io::Result<()> {
    writeln!(stream, "{}", written(answer))
}

fn finish(stream: &Stream, code: i32, problem: &str) -> io::Result<()> {
    if problem.is_empty() {
        say(stream, &json!({ "exit": i64::from(code) }))
    } else {
        say(stream, &json!({ "err": problem, "exit": i64::from(code) }))
    }
}

fn serve(
    stream: &Stream,
    address: &Address,
    requests: &Sender<Request>,
    waker: &Waker,
) -> io::Result<()> {
    address.greet(stream)?;
    let mut line = String::new();
    BufReader::new(stream.take(MAX_REQUEST)).read_line(&mut line)?;
    let Ok(request) = parse_owned(&line) else {
        return finish(stream, FAILED, "that isn't a request");
    };
    if !request
        .get("token")
        .and_then(Value::as_str)
        .is_some_and(|word| address.admits(word))
    {
        return finish(stream, FAILED, "not allowed");
    }
    let args: Vec<String> = request
        .get("args")
        .and_then(Value::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(|a| a.as_str().map(String::from))
        .collect();
    let mut cmd = match cli::parse(&args) {
        Ok(cmd) => cmd,
        Err(problem) => return finish(stream, FAILED, &problem),
    };
    let cwd = match &mut cmd {
        Cmd::Split { start, .. } | Cmd::New { start, .. } => start.cwd.as_mut(),
        Cmd::OpenPreset { cwd, .. } => cwd.as_mut(),
        _ => None,
    };
    if let Some(cwd) = cwd {
        // As the caller sees it.
        let base = request
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or_default();
        *cwd = std::path::Path::new(base)
            .join(&*cwd)
            .to_string_lossy()
            .into_owned();
    }
    if let Cmd::Open { path, folder, .. } = &mut cmd {
        let base = request
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or_default();
        *path = clean(&std::path::Path::new(base).join(&*path));
        // The window's own thread never waits for the disk.
        *folder = path.is_dir();
        if !*folder && !path.is_file() {
            return finish(stream, FAILED, &format!("no file {}", path.display()));
        }
    }

    let (reply, answer) = mpsc::channel();
    let from = (request.get("from").and_then(Value::as_u64)).map(PaneId);
    let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
    requests
        .send(Request {
            cmd: cmd.clone(),
            from,
            reply,
        })
        .map_err(|_| gone(()))?;
    waker();
    match answer.recv().map_err(|_| gone(()))? {
        Answer::Done(out) => {
            say(stream, &json!({ "out": out }))?;
            finish(stream, 0, "")
        }
        Answer::Failed(problem) => finish(stream, FAILED, &problem),
        Answer::Opened(pane, out) => {
            say(stream, &json!({ "out": out }))?;
            if let Cmd::Split { start, .. } | Cmd::New { start, .. } = &cmd
                && let Some(command) = &start.run
            {
                // A shell that is still starting can lose what is typed. One that doesn't mark
                // its prompts gets a moment.
                let ready = |p: &PaneShared| p.prompts_seen() > 0;
                wait(stream, &pane, Some(START), ready)?;
                run(&pane, command);
            }
            finish(stream, 0, "")
        }
        Answer::Events(events) => loop {
            match events.recv_timeout(Duration::from_secs(1)) {
                Ok(event) => say(stream, &json!({ "out": event }))?,
                // An empty answer fails once the reader is gone.
                Err(RecvTimeoutError::Timeout) => say(stream, &json!({}))?,
                Err(RecvTimeoutError::Disconnected) => return finish(stream, 0, ""),
            }
        },
        Answer::Pane(pane) => on_pane(stream, &pane, cmd),
    }
}

/// Carry out what only needs the pane.
fn on_pane(stream: &Stream, pane: &PaneShared, cmd: Cmd) -> io::Result<()> {
    match cmd {
        Cmd::Send { input, .. } => {
            for input in input {
                pane.write(&typed(pane, &input));
            }
            finish(stream, 0, "")
        }
        Cmd::Capture { part, ansi, .. } => {
            let text = capture(pane, part, ansi);
            match text {
                Some(text) => say(stream, &json!({ "out": text + "\n" }))?,
                None => return finish(stream, FAILED, "the shell hasn't reported a command"),
            }
            finish(stream, 0, "")
        }
        Cmd::Run {
            command,
            wait: waits,
            timeout,
            ..
        } => {
            // A shell that has only just opened hasn't shown its first prompt yet.
            let opening = START.saturating_sub(pane.age());
            let ready = |p: &PaneShared| p.prompts_seen() > 0 || p.exit_code().is_some();
            if !opening.is_zero() {
                wait(stream, pane, Some(opening), ready)?;
            }
            if pane.exit_code().is_some() {
                return finish(stream, FAILED, ENDED);
            }
            if waits && pane.prompts_seen() == 0 {
                return finish(
                    stream,
                    FAILED,
                    "this shell doesn't say when a command is done",
                );
            }
            run(pane, &command);
            if !waits {
                return finish(stream, 0, "");
            }
            if !wait(stream, pane, timeout, at_prompt_or_ended)? {
                return finish(stream, TIMED_OUT, "timed out");
            }
            // `exit 3` ends the shell itself.
            if let Some(code) = pane.exit_code() {
                return finish(stream, code, ENDED);
            }
            if let Some(out) = capture(pane, Part::Last, false).filter(|out| !out.is_empty()) {
                say(stream, &json!({ "out": out + "\n" }))?;
            }
            let last = pane.with_parser(|p| p.callbacks().last_command().map(|c| c.status));
            match last.flatten() {
                Some(status) => finish(stream, status, ""),
                None => finish(stream, 0, "the shell didn't say how it ended"),
            }
        }
        Cmd::Wait { until, timeout, .. } => {
            let done = match until {
                Until::Exit => wait(stream, pane, timeout, |p| p.exit_code().is_some())?,
                Until::Prompt => {
                    let done = wait(stream, pane, timeout, at_prompt_or_ended)?;
                    if pane.exit_code().is_some() {
                        return finish(stream, FAILED, ENDED);
                    }
                    done
                }
                Until::Idle(quiet) => {
                    let (mut seen, mut since) = (pane.output_count(), Instant::now());
                    wait(stream, pane, timeout, |p| {
                        let now = p.output_count();
                        if now != seen {
                            (seen, since) = (now, Instant::now());
                        }
                        since.elapsed() >= quiet
                    })?
                }
            };
            let (code, problem) = if done {
                (0, "")
            } else {
                (TIMED_OUT, "timed out")
            };
            finish(stream, code, problem)
        }
        _ => finish(stream, FAILED, "that isn't about one pane"),
    }
}

const ENDED: &str = "the shell has ended";

fn at_prompt_or_ended(pane: &PaneShared) -> bool {
    pane.is_at_prompt() || pane.exit_code().is_some()
}

/// Wait until `done`. Returns false when `timeout` passes first. Fails when the caller is gone.
fn wait(
    stream: &Stream,
    pane: &PaneShared,
    timeout: Option<Duration>,
    mut done: impl FnMut(&PaneShared) -> bool,
) -> io::Result<bool> {
    let (began, mut checked) = (Instant::now(), Instant::now());
    loop {
        if done(pane) {
            return Ok(true);
        }
        if timeout.is_some_and(|t| began.elapsed() >= t) {
            return Ok(false);
        }
        if checked.elapsed() >= Duration::from_secs(1) {
            say(stream, &json!({}))?;
            checked = Instant::now();
        }
        std::thread::sleep(LOOK);
    }
}

/// Run `command` in a new pane as soon as its shell is ready for it.
pub fn run_when_ready(pane: Arc<PaneShared>, command: String) {
    let thread = std::thread::Builder::new().name("halo-start".into());
    let _ = thread.spawn(move || {
        let began = Instant::now();
        let ready = || pane.prompts_seen() > 0 || pane.exit_code().is_some();
        while !ready() && began.elapsed() < START {
            std::thread::sleep(LOOK);
        }
        run(&pane, &command);
    });
}

fn run(pane: &PaneShared, command: &str) {
    pane.expect_prompt();
    let bracketed = pane.with_parser(|p| p.screen().bracketed_paste());
    pane.write(&encode_paste(command, bracketed));
    pane.write(b"\r");
}

fn typed(pane: &PaneShared, input: &Input) -> Vec<u8> {
    match input {
        Input::Text(text) => text.replace("\r\n", "\r").replace('\n', "\r").into_bytes(),
        Input::Key(chord) => {
            let (arrows, kitty) = pane.with_parser(|p| {
                let screen = p.screen();
                let kitty = p.callbacks().kitty.flags(screen.alternate_screen());
                (screen.application_cursor(), kitty)
            });
            key(chord)
                .ok()
                .and_then(|ev| encode_key(&ev, arrows, kitty))
                .unwrap_or_default()
        }
    }
}

/// `ctrl+c`, `enter`, `shift+tab`, `f5`.
pub fn key(chord: &str) -> Result<KeyEvent, String> {
    let mut mods = Mods::NONE;
    let (before, name) = match chord.rsplit_once('+') {
        // The plus key itself, as in `+` or `ctrl++`.
        Some(("", "")) => ("", "+"),
        Some((before, "")) => (
            before
                .strip_suffix('+')
                .ok_or_else(|| format!("no key in `{chord}`"))?,
            "+",
        ),
        Some((before, name)) => (before, name),
        None => ("", chord),
    };
    for part in before.split('+').filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" => (mods.ctrl, mods.cmd) = (true, !cfg!(target_os = "macos")),
            "alt" => mods.alt = true,
            "shift" => mods.shift = true,
            _ => return Err(format!("no key `{part}` in `{chord}`")),
        }
    }
    let lower = name.to_ascii_lowercase();
    let key = match lower.as_str() {
        "enter" => Key::Enter,
        "tab" => Key::Tab,
        "escape" | "esc" => Key::Escape,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "insert" => Key::Insert,
        "left" => Key::Left,
        "right" => Key::Right,
        "up" => Key::Up,
        "down" => Key::Down,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "space" => Key::Text(" ".into()),
        _ => {
            let function = lower.strip_prefix('f').and_then(|n| n.parse::<u8>().ok());
            let mut chars = name.chars();
            match (function, chars.next(), chars.next()) {
                (Some(n @ 1..=24), ..) => Key::Function(n),
                (_, Some(c), None) if mods.ctrl => Key::Command(c.to_ascii_lowercase()),
                (_, Some(c), None) if mods.shift => Key::Text(c.to_uppercase().collect()),
                (_, Some(c), None) => Key::Text(c.into()),
                _ => return Err(format!("no key `{chord}`")),
            }
        }
    };
    Ok(KeyEvent { key, mods })
}

fn capture(pane: &PaneShared, part: Part, ansi: bool) -> Option<String> {
    pane.with_parser(|p| {
        let screen = p.screen();
        let text = match part {
            Part::Screen if ansi => {
                let rows = screen.rows_formatted(0, screen.size().1.get());
                let rows: Vec<_> = rows.map(|row| row + "\x1b[m").collect();
                rows.join("\n")
            }
            Part::Screen => screen.contents(),
            Part::Lines(n) => {
                let history = screen.history();
                let lines: Vec<&str> = history.trim_end().lines().collect();
                lines[lines.len().saturating_sub(n)..].join("\n")
            }
            Part::Last => {
                let c = p.callbacks().command_at(None)?;
                screen.lines(c.start..c.end.unwrap_or(usize::MAX))
            }
        };
        Some(text.trim_end().to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(chord: &str) -> Vec<u8> {
        typed(&PaneShared::mock(4, 20), &Input::Key(chord.into()))
    }

    #[test]
    fn chords_become_what_a_keyboard_sends() {
        assert_eq!(bytes("ctrl+c"), b"\x03");
        assert_eq!(bytes("enter"), b"\r");
        assert_eq!(bytes("up"), b"\x1b[A");
        assert_eq!(bytes("shift+tab"), b"\x1b[Z");
        assert_eq!(bytes("shift+a"), b"A");
        assert_eq!(bytes("+"), b"+");
        assert_eq!(bytes("f5"), b"\x1b[15~");
        assert_eq!(key("ctrl++").unwrap().key, Key::Command('+'));
        assert!(key("ctrl+").is_err());
        assert!(key("banana").is_err());
        assert!(key("").is_err());
    }
}
