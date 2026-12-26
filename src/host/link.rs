//! The window's end of a hosted pane.

use std::ffi::OsString;
use std::io::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use portable_pty::CommandBuilder;
use rune_json::{Value, json};

use super::{EXIT, OUTPUT, Pipe, Problem, REPLAY, Seat, ask, ask_started, frame, open_request};
use crate::secret::Secret;
use crate::terminal::pty::{PaneShared, Pty};

/// How long a window that is closing may take to let go of its panes.
const LET_GO: Duration = Duration::from_secs(1);

/// A command as the host needs it: with everything in this window's environment.
fn to_json(cmd: &CommandBuilder) -> Value {
    let text = |s: &OsString| Value::from(s.to_string_lossy().into_owned());
    let env: Vec<Value> = (cmd.iter_full_env_as_str())
        .map(|(key, value)| json!([key, value]))
        .collect();
    json!({
        "args": cmd.get_argv().iter().map(text).collect::<Vec<Value>>(),
        "cwd": cmd.get_cwd().map(text),
        "env": env,
    })
}

pub(super) fn from_json(value: &Value) -> Option<CommandBuilder> {
    let args = value.get("args")?.as_array()?;
    let args: Vec<OsString> = args
        .iter()
        .filter_map(|a| Some(a.as_str()?.into()))
        .collect();
    if args.is_empty() {
        return None;
    }
    let mut cmd = CommandBuilder::from_argv(args);
    cmd.env_clear();
    for pair in value.get("env")?.as_array()? {
        if let Some([key, value]) = pair.as_array() {
            cmd.env(key.as_str()?, value.as_str()?);
        }
    }
    if let Some(cwd) = value.get("cwd").and_then(Value::as_str) {
        cmd.cwd(cwd);
    }
    Some(cmd)
}

/// Connect `pane` to its shell and show what that prints, until either is gone.
pub fn run(
    pane: &Arc<PaneShared>,
    seat: &Seat,
    commands: Vec<CommandBuilder>,
    key: Option<&Secret>,
    lines: usize,
    above: Option<String>,
) {
    let mut pipe = match connect(pane, seat, &commands, key, lines, above) {
        Ok(pipe) => pipe,
        // The host is there and can't start a shell either.
        Err(Problem::Refused(problem)) => return pane.fail(&problem),
        Err(Problem::Gone) => return run_here(pane, commands),
    };
    let mut buf = Vec::new();
    loop {
        match pipe.frame(&mut buf) {
            Ok(OUTPUT) => pane.feed(&buf),
            Ok(EXIT) => {
                let code = buf.first_chunk().map_or(-1, |c| i32::from_le_bytes(*c));
                // The host sends the last of the output and hangs up.
                pane.line().end();
                pane.ended(code);
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let mut line = pane.line();
    let over = std::mem::replace(&mut line.over, true);
    line.stream = None;
    drop(line);
    if !over && pane.exit_code().is_none() {
        pane.feed(
            b"\x1b[m\r\n\x1b[1;31mThe background host is gone, and this shell with it.\x1b[m\r\n",
        );
        pane.ended(-1);
    }
}

fn connect(
    pane: &PaneShared,
    seat: &Seat,
    commands: &[CommandBuilder],
    key: Option<&Secret>,
    lines: usize,
    above: Option<String>,
) -> Result<Pipe, Problem> {
    let attached = seat.attach.as_ref().and_then(|id| attach(pane, seat, id));
    let old = attached.is_some();
    if !old && pane.line().over {
        // The window is gone, so there is nobody to start one for.
        return Err(Problem::Gone);
    }
    let (pipe, answer, size) = match attached {
        Some(attached) => attached,
        None => {
            let tries: Vec<Value> = commands.iter().map(to_json).collect();
            let size = pane.wanted_size();
            let mut request = open_request(seat, &tries, size, lines);
            request.push(("above".into(), above.into()));
            request.push(("key".into(), key.map(Secret::text).into()));
            let (pipe, answer) = ask_started(&seat.file, &request)?;
            (pipe, answer, size)
        }
    };
    let process = answer.get("process").and_then(Value::as_u64);
    pane.set_process_id(process.and_then(|p| p.try_into().ok()));
    let mut line = pane.line();
    line.id = answer.get("id").and_then(Value::as_str).map(String::from);
    line.size = size;
    line.stream = Some(Arc::clone(&pipe.stream));
    if line.over {
        // Closed while it was starting. A shell from before goes on if it was to be kept.
        if old && line.kept {
            line.stream = None;
            return Err(Problem::Gone);
        }
        line.end();
    } else {
        let waiting = std::mem::take(&mut line.waiting);
        line.write(&waiting);
        // The pane may have changed its size since.
        let (cols, rows) = pane.wanted_size();
        line.resize(cols, rows);
    }
    drop(line);
    Ok(pipe)
}

type Attached = (Pipe, Value, (u16, u16));

/// Take up the shell `id`, if it still runs and no window has it.
fn attach(pane: &PaneShared, seat: &Seat, id: &str) -> Option<Attached> {
    let began = Instant::now();
    let request = [
        ("do".to_string(), Value::from("attach")),
        ("id".into(), id.into()),
    ];
    let (mut pipe, answer) = loop {
        match ask(&seat.file, request.to_vec()) {
            Ok(answer) => break answer,
            // The window before this one is still closing.
            Err(Problem::Refused(why)) if why == "taken" && began.elapsed() < LET_GO => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    };
    let number = |key: &str| u16::try_from(answer.get(key).and_then(Value::as_u64)?).ok();
    let size = (number("cols")?, number("rows")?);
    let mut replay = Vec::new();
    if pipe.frame(&mut replay).ok()? != REPLAY {
        return None;
    }
    pane.restore(size.0, size.1, &replay, answer.get("state")?);
    Some((pipe, answer, size))
}

/// No host could be started: the shell runs in this window, and ends with it.
fn run_here(pane: &Arc<PaneShared>, commands: Vec<CommandBuilder>) {
    let (cols, rows) = pane.wanted_size();
    if pane.line().over {
        return;
    }
    match Pty::first(commands, rows, cols) {
        Ok(pty) => {
            pane.run(pty);
            let waiting = std::mem::take(&mut pane.line().waiting);
            pane.write(&waiting);
        }
        Err(problem) => pane.fail(&problem),
    }
}

/// Write everything a window needs to take the pane up.
pub(super) fn send_replay(pipe: &Pipe, replay: &str) -> std::io::Result<()> {
    (&*pipe.stream).write_all(&frame(REPLAY, replay.as_bytes()))
}
