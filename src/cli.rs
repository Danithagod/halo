//! `halo ls`, `halo run …`: the command line that controls the window a shell runs in. Both ends
//! read it with [`parse`]: the program to catch mistakes, and the window ([`crate::control`]) to
//! carry it out.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::time::Duration;

use rune_json::{Value, json, parse_owned};

use crate::control;
use crate::pipe::Address;
use crate::tiling::{PaneId, SplitDir};

/// Exit codes besides those of the commands run.
pub const FAILED: i32 = 1;
pub const USAGE: i32 = 2;
const NO_WINDOW: i32 = 3;
pub const TIMED_OUT: i32 = 124;

const HELP: &str = "\
Control Halo from a shell inside it.

halo ls [--json]                              list panes
halo split [PANE] [--right|--down] [--cwd DIR] [--focus] [-- COMMAND]
halo new [--name NAME] [--cwd DIR] [--focus] [-- COMMAND]
halo preset [NAME] [--cwd DIR]                 list workspace presets, or open one
halo preset --save NAME [--auto] [--force]     save this workspace as one
halo run PANE [--wait] [--timeout S] COMMAND  type a command and press Enter
halo send [PANE] [--text TEXT] [--key CHORD]  type, in the order given
halo capture [PANE] [--lines N|--last] [--ansi]
halo wait [PANE] --until prompt|exit|idle=MS [--timeout S]
halo open FILE[:LINE] [--focus]                show a file, or a folder's files
halo focus|zoom [PANE]
halo rename [PANE] NAME
halo close [PANE] [--force]
halo events [--json]                          print what happens until stopped
halo agent [PANE] working|waiting|done|clear [TEXT]
                                              what an agent is doing, for its hooks
halo agent hooks                              the lines to add to an agent's settings
halo host [stop]                              what runs in the background, or end it

PANE is a number from `halo ls`. Without it, the pane this runs in is used.
`split` and `new` print the number of the new pane. `run --wait` prints the
command's output and ends with its exit status. `capture --last` prints the
output of the last command. COMMAND is typed as one line: put all of it in
quotes if it has quotes of its own.

Exit codes: 0 done, 1 failed, 2 wrong usage, 3 no window, 124 timed out.
`agent` never ends with 2, which an agent takes for a refusal.
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Text(String),
    Key(String),
}

/// What a coding agent is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    Working,
    /// It wants an answer.
    Waiting,
    Done,
}

impl Doing {
    pub fn name(self) -> &'static str {
        match self {
            Doing::Working => "working",
            Doing::Waiting => "waiting",
            Doing::Done => "done",
        }
    }
}

/// Lines for `~/.claude/settings.json` or `~/.codex/hooks.json`, which have the same form.
const HOOKS: &str = r#"{
  "hooks": {
    "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": "halo agent working" }] }],
    "PermissionRequest": [{ "hooks": [{ "type": "command", "command": "halo agent waiting" }] }],
    "PostToolUse": [{ "hooks": [{ "type": "command", "command": "halo agent working" }] }],
    "Stop": [{ "hooks": [{ "type": "command", "command": "halo agent done" }] }],
    "SessionEnd": [{ "hooks": [{ "type": "command", "command": "halo agent clear" }] }]
  }
}
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Until {
    Prompt,
    Exit,
    Idle(Duration),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Screen,
    Lines(usize),
    /// The last command's output.
    Last,
}

/// Where and how a new pane starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Start {
    pub cwd: Option<String>,
    pub focus: bool,
    pub run: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cmd {
    List {
        json: bool,
    },
    Split {
        pane: Option<PaneId>,
        dir: SplitDir,
        start: Start,
    },
    New {
        name: Option<String>,
        start: Start,
    },
    /// List the presets.
    Presets,
    OpenPreset {
        name: String,
        cwd: Option<String>,
    },
    SavePreset {
        name: String,
        auto: bool,
        force: bool,
    },
    Run {
        pane: PaneId,
        command: String,
        wait: bool,
        timeout: Option<Duration>,
    },
    Send {
        pane: Option<PaneId>,
        input: Vec<Input>,
    },
    Capture {
        pane: Option<PaneId>,
        part: Part,
        ansi: bool,
    },
    Wait {
        pane: Option<PaneId>,
        until: Until,
        timeout: Option<Duration>,
    },
    /// Show a file, or a folder in the files pane.
    Open {
        path: PathBuf,
        line: usize,
        folder: bool,
        focus: bool,
    },
    Focus {
        pane: Option<PaneId>,
    },
    Zoom {
        pane: Option<PaneId>,
    },
    Rename {
        pane: Option<PaneId>,
        name: String,
    },
    Close {
        pane: Option<PaneId>,
        force: bool,
    },
    Events {
        json: bool,
    },
    /// What the agent in a pane is doing, or `None` when it is gone.
    Agent {
        pane: Option<PaneId>,
        doing: Option<Doing>,
        text: String,
    },
}

pub fn parse(args: &[String]) -> Result<Cmd, String> {
    let (verb, args) = args.split_first().ok_or("no command")?;
    // What follows `--` is a command line for the shell.
    let opens = matches!(verb.as_str(), "split" | "new");
    let (args, rest) = match args.iter().position(|a| opens && a == "--") {
        Some(i) => (&args[..i], Some(args[i + 1..].join(" "))),
        None => (args, None),
    };
    let mut args = args.iter().map(String::as_str).peekable();
    // A number is a name where no pane is meant.
    let named = matches!(verb.as_str(), "open" | "preset");
    let digits = |a: &str| !named && !a.is_empty() && a.bytes().all(|b| b.is_ascii_digit());
    let pane = args.next_if(|a| digits(a));
    let pane = pane
        .map(|a| a.parse::<PaneId>().map_err(|_| format!("no pane {a}")))
        .transpose()?;

    let mut start = Start {
        run: rest.filter(|c| !c.trim().is_empty()),
        ..Start::default()
    };
    let (mut json, mut wait, mut ansi, mut force) = (false, false, false, false);
    let (mut save, mut auto) = (false, false);
    let (mut dir, mut part) = (SplitDir::Right, Part::Screen);
    let (mut name, mut until, mut timeout) = (None, None, None);
    let mut input = Vec::new();
    let mut words: Vec<&str> = Vec::new();
    while let Some(arg) = args.next() {
        let mut value = |what: &str| {
            args.next()
                .map(String::from)
                .ok_or_else(|| format!("`{arg}` needs {what}"))
        };
        match (verb.as_str(), arg) {
            // The rest of the line belongs to the command.
            ("run" | "agent", _) if arg == "--" || !arg.starts_with("--") => {
                words.extend((arg != "--").then_some(arg));
                words.extend(args.by_ref());
            }
            ("ls" | "events", "--json") => json = true,
            ("split", "--right" | "right") => dir = SplitDir::Right,
            ("split", "--down" | "down") => dir = SplitDir::Down,
            ("split" | "new" | "preset", "--cwd") => start.cwd = Some(value("a folder")?),
            ("split" | "new" | "open", "--focus") => start.focus = true,
            ("new", "--name") => name = Some(value("a name")?),
            ("run", "--wait") => wait = true,
            ("run" | "wait", "--timeout") => timeout = Some(seconds(&value("seconds")?)?),
            ("send", "--text") => input.push(Input::Text(value("a text")?)),
            ("send", "--key") => {
                let key = value("a key")?;
                control::key(&key)?;
                input.push(Input::Key(key));
            }
            ("capture", "--lines") => {
                let n = value("a number")?;
                part = Part::Lines(n.parse().map_err(|_| format!("`{n}` isn't a number"))?);
            }
            ("capture", "--last") => part = Part::Last,
            ("capture", "--ansi") => ansi = true,
            ("wait", "--until") => {
                let what = value("prompt, exit or idle=MS")?;
                until = Some(match what.as_str() {
                    "prompt" => Until::Prompt,
                    "exit" => Until::Exit,
                    _ => what
                        .strip_prefix("idle=")
                        .and_then(|ms| ms.parse().ok())
                        .map(|ms| Until::Idle(Duration::from_millis(ms)))
                        .ok_or_else(|| format!("can't wait for `{what}`"))?,
                });
            }
            ("close" | "preset", "--force") => force = true,
            ("preset", "--save") => save = true,
            ("preset", "--auto") => auto = true,
            ("rename" | "open" | "preset", _) if !arg.starts_with("--") => words.push(arg),
            _ => return Err(format!("`{verb}` doesn't take `{arg}`")),
        }
    }
    if verb == "agent" {
        let (state, text) = words
            .split_first()
            .ok_or("`agent` needs working, waiting, done or clear")?;
        let doing = match *state {
            "working" => Some(Doing::Working),
            "waiting" => Some(Doing::Waiting),
            "done" => Some(Doing::Done),
            "clear" => None,
            _ => return Err(format!("an agent can't be `{state}`")),
        };
        // Codex's `notify` adds what happened as JSON, which isn't for reading.
        let text = text.join(" ");
        let text = if text.starts_with('{') { "" } else { &text };
        return Ok(Cmd::Agent {
            pane,
            doing,
            text: text.into(),
        });
    }
    let words = words.join(" ");
    Ok(match verb.as_str() {
        "ls" => Cmd::List { json },
        "split" => Cmd::Split { pane, dir, start },
        "new" => Cmd::New { name, start },
        "run" if words.trim().is_empty() => return Err("`run` needs a command".into()),
        "run" => {
            let pane = pane.ok_or("`run` needs a pane: halo run PANE COMMAND")?;
            Cmd::Run {
                pane,
                command: words,
                wait,
                timeout,
            }
        }
        "send" if input.is_empty() => return Err("`send` needs --text or --key".into()),
        "send" => Cmd::Send { pane, input },
        "capture" if ansi && part != Part::Screen => {
            return Err("--ansi only works for what is on the screen".into());
        }
        "capture" => Cmd::Capture { pane, part, ansi },
        "wait" => {
            let until = until.ok_or("`wait` needs --until prompt, exit or idle=MS")?;
            Cmd::Wait {
                pane,
                until,
                timeout,
            }
        }
        "open" if words.is_empty() => {
            return Err("`open` needs a file: halo open FILE[:LINE]".into());
        }
        "open" => {
            let (path, line) = file_and_line(&words);
            Cmd::Open {
                path: path.into(),
                line,
                folder: false,
                focus: start.focus,
            }
        }
        "focus" => Cmd::Focus { pane },
        "zoom" => Cmd::Zoom { pane },
        "rename" if words.trim().is_empty() => return Err("`rename` needs a name".into()),
        "rename" => Cmd::Rename { pane, name: words },
        "close" => Cmd::Close { pane, force },
        "events" => Cmd::Events { json },
        "preset" => {
            let name = words.trim().to_string();
            match (save, name.is_empty()) {
                (true, true) => return Err("`preset --save` needs a name".into()),
                (true, _) if start.cwd.is_some() => {
                    return Err("`--save` doesn't go with `--cwd`".into());
                }
                (true, _) => Cmd::SavePreset { name, auto, force },
                (false, _) if auto || force => {
                    return Err("`--auto` and `--force` go with `--save`".into());
                }
                (false, true) => Cmd::Presets,
                (false, false) => Cmd::OpenPreset {
                    name,
                    cwd: start.cwd,
                },
            }
        }
        _ => return Err(format!("no command `{verb}`")),
    })
}

/// `name:12:5` as compilers write it: the name and the line.
fn file_and_line(text: &str) -> (&str, usize) {
    let number = |t: &str| t.rsplit_once(':').and_then(|(_, n)| n.parse().ok());
    let Some(last) = number(text) else {
        return (text, 0);
    };
    let name = &text[..text.rfind(':').unwrap_or(text.len())];
    match number(name) {
        Some(line) => (&name[..name.rfind(':').unwrap_or(name.len())], line),
        None => (name, last),
    }
}

fn seconds(text: &str) -> Result<Duration, String> {
    text.parse()
        .ok()
        .and_then(|s| Duration::try_from_secs_f64(s).ok())
        .ok_or_else(|| format!("`{text}` isn't a number of seconds"))
}

/// Run the command line, if there is one. Returns the exit code, or `None` to open a window.
pub fn main() -> Option<i32> {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr().lock());
    // An agent takes exit code 2 from a hook as a refusal, and has the same hooks outside Halo.
    let hook = args.first()? == "agent";
    let code = match args.first()?.as_str() {
        "agent" if args.get(1).is_some_and(|a| a == "hooks") => {
            let _ = out.write_all(HOOKS.as_bytes());
            0
        }
        "help" | "--help" | "-h" => {
            let _ = out.write_all(HELP.as_bytes());
            0
        }
        // The background process that keeps the shells. Halo starts it.
        "--host" => match args.get(1) {
            Some(file) => crate::host::main(std::path::Path::new(file)),
            None => USAGE,
        },
        "host" => crate::host::command_line(&args[1..], &mut out).unwrap_or(FAILED),
        "--version" | "-V" => {
            let _ = writeln!(out, "halo {}", env!("CARGO_PKG_VERSION"));
            0
        }
        // Rune's own tools: `--scene`, `--snap` and the like.
        flag if flag.starts_with("--") => return None,
        _ => match parse(&args) {
            Err(problem) => {
                let _ = writeln!(err, "halo: {problem}\nTry `halo help`.");
                if hook { FAILED } else { USAGE }
            }
            Ok(_) => match address() {
                Some(address) => {
                    let from = std::env::var("HALO_PANE").ok().and_then(|p| p.parse().ok());
                    // An agent reads what a hook prints as if the user had said it.
                    let (mut silent, mut quiet) = (std::io::sink(), std::io::sink());
                    let (out, err): (&mut dyn Write, &mut dyn Write) = if hook {
                        (&mut silent, &mut quiet)
                    } else {
                        (&mut out, &mut err)
                    };
                    match call(&address, from, &args, out, err) {
                        // The window is closed and the agent goes on: nothing to complain about.
                        NO_WINDOW if hook => 0,
                        code if hook => code.min(FAILED),
                        code => code,
                    }
                }
                None if hook => 0,
                None => {
                    let _ = writeln!(err, "halo: this only works in a shell inside Halo");
                    NO_WINDOW
                }
            },
        },
    };
    Some(code)
}

/// Where the window is, for a shell that Halo started.
fn address() -> Option<Address> {
    let var = |name| std::env::var(name).ok();
    Address::read(&var("HALO_PIPE")?, &var("HALO_TOKEN")?)
}

/// Send `args` to the window at `address` and print what it answers.
pub fn call(
    address: &Address,
    from: Option<PaneId>,
    args: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let Ok((stream, word)) = address.connect() else {
        let _ = writeln!(err, "halo: the window is gone");
        return NO_WINDOW;
    };
    let cwd = std::env::current_dir().map(|d| d.to_string_lossy().into_owned());
    let args: Vec<Value> = args.iter().map(|a| Value::from(a.as_str())).collect();
    let request = json!({
        "token": word,
        "from": from.map_or(Value::Null, Value::from),
        "cwd": cwd.unwrap_or_default(),
        "args": Value::Array(args),
    });
    if writeln!(&stream, "{}", control::written(&request)).is_err() {
        return NO_WINDOW;
    }
    for line in BufReader::new(&stream).lines() {
        let Some(answer) = line.ok().and_then(|l| parse_owned(&l).ok()) else {
            break;
        };
        let text = |key: &str| answer.get(key).and_then(Value::as_str);
        if let Some(text) = text("out") {
            // Whoever reads this is gone, as in `halo events | head`.
            if out
                .write_all(text.as_bytes())
                .and_then(|()| out.flush())
                .is_err()
            {
                return 0;
            }
        }
        if let Some(text) = text("err") {
            let _ = writeln!(err, "halo: {text}");
        }
        if let Some(code) = answer.get("exit").and_then(Value::as_i64) {
            return code as i32;
        }
    }
    let _ = writeln!(err, "halo: the window closed");
    NO_WINDOW
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Result<Cmd, String> {
        parse(&line.split(' ').map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn hooks_tell_what_an_agent_does() {
        let agent = |pane, doing, text: &str| {
            Ok(Cmd::Agent {
                pane,
                doing,
                text: text.into(),
            })
        };
        assert_eq!(
            read("agent 3 waiting may I --run it"),
            agent(Some(PaneId(3)), Some(Doing::Waiting), "may I --run it")
        );
        assert_eq!(read("agent clear"), agent(None, None, ""));
        // As Codex calls its `notify` program.
        assert_eq!(
            read(r#"agent done {"type":"agent-turn-complete"}"#),
            agent(None, Some(Doing::Done), "")
        );
        assert!(read("agent").is_err() && read("agent asleep").is_err());

        // The lines Halo prints and those in the README are the same, and work.
        let readme = include_str!("../README.md").replace("\r\n", "\n");
        assert!(readme.contains(HOOKS));
        let hooks = parse_owned(HOOKS).unwrap();
        let Some(Value::Object(events)) = hooks.get("hooks") else {
            panic!("no hooks");
        };
        assert_eq!(events.len(), 5);
        for line in HOOKS.lines().filter_map(|l| l.split("\"halo ").nth(1)) {
            assert!(read(line.split('"').next().unwrap()).is_ok(), "{line}");
        }
    }

    #[test]
    fn commands_are_read() {
        assert_eq!(read("ls --json"), Ok(Cmd::List { json: true }));
        let start = Start {
            run: Some("npm run dev".into()),
            ..Start::default()
        };
        assert_eq!(
            read("split 4 --down -- npm run dev"),
            Ok(Cmd::Split {
                pane: Some(PaneId(4)),
                dir: SplitDir::Down,
                start
            })
        );
        let open = |name: &str, cwd: Option<&str>| {
            Ok(Cmd::OpenPreset {
                name: name.into(),
                cwd: cwd.map(String::from),
            })
        };
        assert_eq!(read("preset"), Ok(Cmd::Presets));
        assert_eq!(read("preset my web --cwd x"), open("my web", Some("x")));
        assert_eq!(read("preset 3"), open("3", None));
        assert_eq!(
            read("preset --save web --auto"),
            Ok(Cmd::SavePreset {
                name: "web".into(),
                auto: true,
                force: false
            })
        );
        for bad in ["preset --save", "preset web --auto", "preset web -- ls"] {
            assert!(read(bad).is_err(), "{bad}");
        }
        // Flags after the command are the command's.
        assert_eq!(
            read("run 3 --wait --timeout 1.5 cargo test --timeout 9"),
            Ok(Cmd::Run {
                pane: PaneId(3),
                command: "cargo test --timeout 9".into(),
                wait: true,
                timeout: Some(Duration::from_millis(1500)),
            })
        );
        assert_eq!(
            read("send --text ls --key enter"),
            Ok(Cmd::Send {
                pane: None,
                input: vec![Input::Text("ls".into()), Input::Key("enter".into())],
            })
        );
        assert_eq!(
            read("wait 2 --until idle=300"),
            Ok(Cmd::Wait {
                pane: Some(PaneId(2)),
                until: Until::Idle(Duration::from_millis(300)),
                timeout: None,
            })
        );
        assert_eq!(
            read("rename 2 my server"),
            Ok(Cmd::Rename {
                pane: Some(PaneId(2)),
                name: "my server".into()
            })
        );
    }

    #[test]
    fn a_file_is_opened_at_its_line() {
        for (text, path, line) in [
            ("src/a.rs", "src/a.rs", 0),
            ("src/a.rs:12", "src/a.rs", 12),
            ("C:\\x\\a.rs:12:5", "C:\\x\\a.rs", 12),
            ("C:\\x", "C:\\x", 0),
        ] {
            assert_eq!(file_and_line(text), (path, line));
        }
        let open = Cmd::Open {
            path: "my notes.md".into(),
            line: 3,
            folder: false,
            focus: true,
        };
        assert_eq!(read("open my notes.md:3 --focus"), Ok(open));
        assert!(read("open").unwrap_err().contains("needs a file"));
    }

    #[test]
    fn mistakes_are_named() {
        for (line, problem) in [
            ("dance", "no command `dance`"),
            ("run cargo test", "needs a pane"),
            ("run 3", "needs a command"),
            ("wait 3", "needs --until"),
            ("wait 3 --until lunch", "can't wait for `lunch`"),
            (
                "wait 3 --until exit --timeout -1",
                "isn't a number of seconds",
            ),
            ("send 3", "needs --text or --key"),
            ("send 3 --key hyper+q", "hyper"),
            ("ls --force", "doesn't take `--force`"),
            ("close 3 -- x", "doesn't take `--`"),
            ("split --cwd", "needs a folder"),
            ("focus 99999999999999999999999", "no pane"),
        ] {
            let said = read(line).unwrap_err();
            assert!(said.contains(problem), "{line}: {said}");
        }
    }

    #[test]
    fn a_command_keeps_its_dashes_and_a_file_its_number() {
        let read = |line: &str| {
            let args: Vec<String> = line.split(' ').map(String::from).collect();
            parse(&args)
        };
        for line in [
            "run 3 --wait cargo test -- --nocapture",
            "run 3 --wait -- cargo test -- --nocapture",
        ] {
            let Ok(Cmd::Run { command, wait, .. }) = read(line) else {
                panic!("{line}");
            };
            assert!(wait && command == "cargo test -- --nocapture", "{command}");
        }
        assert!(
            matches!(read("agent working on -- it"), Ok(Cmd::Agent { text, .. }) if text == "on -- it")
        );
        assert!(
            matches!(read("open 2024"), Ok(Cmd::Open { path, .. }) if path.as_os_str() == "2024")
        );
        assert!(matches!(read("preset 007"), Ok(Cmd::OpenPreset { name, .. }) if name == "007"));
        assert!(read("ls -- x").is_err() && read("run 3 --").is_err());
    }
}
