//! The background host (`halo --host`): it owns the shells, so that they go on when the window
//! closes. The window attaches to it with one pipe for each pane.
//!
//! The address of the host is in a file that only the user can read ([`crate::pipe`]). A pipe
//! starts with one line of JSON each way, and the request names the action.
//! After `open` and `attach` both sides send frames: a kind, a length and that many bytes.
//!
//! [`serve`] is the host, [`link`] the window's end.

pub mod link;
mod serve;

use std::io::{self, BufRead as _, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune_json::{Value, json, parse_owned};

use crate::control::written;
use crate::pipe::{self, Address};
use crate::plain::shown;
use crate::terminal::pty::lock;
use crate::tiling::PaneId;

pub use crate::pipe::Stream;
pub use serve::main;

/// Counts up when the window and the host would misunderstand each other. `list` and `stop` stay
/// as they are, so that a window can always end an older host.
const VERSION: u64 = 2;

/// Bytes in front of a frame.
pub const HEAD: usize = 5;
/// To the window: output, as the program wrote it.
pub const OUTPUT: u8 = b'O';
/// To the window: what rebuilds the terminal it attached to.
const REPLAY: u8 = b'S';
/// To the window: the shell ended, with this code.
pub const EXIT: u8 = b'X';
/// To the host: input.
const INPUT: u8 = b'I';
/// To the host: the pane's columns and rows.
const RESIZE: u8 = b'R';
/// To the host: end the shell.
const END: u8 = b'E';

/// The longest request or answer line, and the longest frame.
const MAX_LINE: u64 = 4 << 20;
const MAX_FRAME: usize = 64 << 20;
/// The longest input frame. More goes in several.
const MAX_INPUT: usize = 64 << 10;
/// How long a new host may take to answer.
const START: Duration = Duration::from_secs(5);

/// Write a frame's head in front of its `len` bytes.
pub fn head(buf: &mut [u8], kind: u8, len: usize) {
    buf[0] = kind;
    buf[1..HEAD].copy_from_slice(&(len as u32).to_le_bytes());
}

pub fn frame(kind: u8, bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![0; HEAD + bytes.len()];
    head(&mut out, kind, bytes.len());
    out[HEAD..].copy_from_slice(bytes);
    out
}

fn size_frame(cols: u16, rows: u16) -> Vec<u8> {
    let ([a, b], [c, d]) = (cols.to_le_bytes(), rows.to_le_bytes());
    frame(RESIZE, &[a, b, c, d])
}

/// The reading half of a pipe.
struct Half(Arc<Stream>);

impl Read for Half {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self.0).read(buf)
    }
}

struct Pipe {
    stream: Arc<Stream>,
    reader: BufReader<Half>,
}

impl Pipe {
    fn new(stream: Stream) -> Self {
        let stream = Arc::new(stream);
        let reader = BufReader::new(Half(Arc::clone(&stream)));
        Self { stream, reader }
    }

    fn say(&self, message: &Value) -> io::Result<()> {
        (&*self.stream).write_all((written(message) + "\n").as_bytes())
    }

    fn hear(&mut self) -> io::Result<Value> {
        let mut line = String::new();
        if (&mut self.reader).take(MAX_LINE).read_line(&mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        parse_owned(&line).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    /// The next frame's kind. Its bytes replace what is in `buf`.
    fn frame(&mut self, buf: &mut Vec<u8>) -> io::Result<u8> {
        let mut head = [0; HEAD];
        self.reader.read_exact(&mut head)?;
        let [kind, len @ ..] = head;
        let len = u32::from_le_bytes(len) as usize;
        if len > MAX_FRAME {
            return Err(io::ErrorKind::InvalidData.into());
        }
        buf.resize(len, 0);
        self.reader.read_exact(buf)?;
        Ok(kind)
    }
}

/// A pane's connection to its shell in the host.
#[derive(Default)]
pub struct Line {
    stream: Option<Arc<Stream>>,
    /// Typed before there was a connection.
    waiting: Vec<u8>,
    /// The size the host knows.
    size: (u16, u16),
    /// The pane is gone, and so should be its shell.
    over: bool,
    /// The window is gone, and the shell stays.
    kept: bool,
    pub id: Option<String>,
}

impl Line {
    pub fn write(&mut self, bytes: &[u8]) {
        match &self.stream {
            Some(stream) => {
                for part in bytes.chunks(MAX_INPUT) {
                    let _ = (&**stream).write_all(&frame(INPUT, part));
                }
            }
            None if self.over => {}
            None => self.waiting.extend_from_slice(bytes),
        }
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        if let Some(stream) = &self.stream
            && self.size != (cols, rows)
        {
            self.size = (cols, rows);
            let _ = (&**stream).write_all(&size_frame(cols, rows));
        }
    }

    /// The window goes away and the shell stays.
    pub fn let_go(&mut self) {
        self.over = true;
        self.kept = true;
        self.stream = None;
    }

    pub fn end(&mut self) {
        self.over = true;
        self.waiting = Vec::new();
        if let Some(stream) = self.stream.take() {
            let _ = (&*stream).write_all(&frame(END, &[]));
        }
    }
}

/// Where a hosted pane sits.
#[derive(Clone, Debug)]
pub struct Seat {
    /// The host's address file.
    pub file: PathBuf,
    /// Take up this shell again instead of starting one.
    pub attach: Option<String>,
    pub pane: PaneId,
    /// The window's command line pipe.
    pub control: Option<Address>,
}

/// A shell in the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub id: String,
    pub process: Option<u32>,
    /// The pane it was started for, which its environment still names.
    pub pane: PaneId,
    pub cwd: String,
    /// The command that runs in it.
    pub command: Option<String>,
    /// A window shows it.
    pub taken: bool,
    pub control: Option<Address>,
}

/// Everything a host has.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub kept: Vec<Kept>,
    /// It is from a Halo that speaks differently: it can only be stopped.
    pub other_version: bool,
}

#[derive(Debug)]
pub enum Problem {
    /// There is no host, or it went away.
    Gone,
    /// The host's answer to why not.
    Refused(String),
}

impl From<io::Error> for Problem {
    fn from(_: io::Error) -> Self {
        Self::Gone
    }
}

/// The file that says how to reach the host of the windows that use `session`.
pub fn address_file(session: &Path) -> PathBuf {
    let name = session.file_name().unwrap_or_default().to_string_lossy();
    session.with_file_name(format!("{name}.host"))
}

/// Ask the host at `file`, if there is one.
fn ask(file: &Path, mut request: Vec<(String, Value)>) -> Result<(Pipe, Value), Problem> {
    let address = std::fs::read_to_string(file)?;
    let (name, token) = address.trim().split_once('\n').ok_or(Problem::Gone)?;
    let (name, token) = (name.trim(), token.trim());
    let address = Address::read(name, token);
    let (stream, word) = match &address {
        Some(address) => address.connect()?,
        // The first version doesn't prove who it is, so it is told nothing but to go.
        None if token.len() == 32 && is_harmless(&request) => (pipe::open(name)?, token),
        None => return Err(Problem::Gone),
    };
    let mut pipe = Pipe::new(stream);
    request.push(("token".into(), word.into()));
    request.push(("version".into(), VERSION.into()));
    pipe.say(&request.into())?;
    let mut answer = pipe.hear().map_err(|e| match e.kind() {
        io::ErrorKind::InvalidData => {
            Problem::Refused("the background host's answer can't be read".into())
        }
        _ => Problem::Gone,
    })?;
    if address.is_none()
        && let Value::Object(answer) = &mut answer
    {
        // Whatever it says, it isn't this version.
        answer.retain(|(key, _)| key != "version");
    }
    match answer.get("err").and_then(Value::as_str) {
        Some(problem) => Err(Problem::Refused(problem.into())),
        None => Ok((pipe, answer)),
    }
}

/// Whether a request holds nothing that is of use to a program that only pretends to be a host.
fn is_harmless(request: &[(String, Value)]) -> bool {
    let what = request.iter().find(|(key, _)| key == "do");
    what.and_then(|(_, what)| what.as_str())
        .is_some_and(|what| matches!(what, "list" | "stop"))
}

/// Like [`ask`], starting a host when there is none.
fn ask_started(file: &Path, request: &[(String, Value)]) -> Result<(Pipe, Value), Problem> {
    /// One pane at a time starts it; the others wait here and then find it.
    static STARTING: Mutex<()> = Mutex::new(());
    let gone = |answer: &Result<_, _>| matches!(answer, Err(Problem::Gone));
    let mut answer = ask(file, request.to_vec());
    if gone(&answer) {
        let _one = lock(&STARTING);
        answer = ask(file, request.to_vec());
        if gone(&answer) {
            start(file)?;
            let began = Instant::now();
            while gone(&answer) && began.elapsed() < START {
                std::thread::sleep(Duration::from_millis(3));
                answer = ask(file, request.to_vec());
            }
        }
    }
    answer
}

/// Start a host that outlives this program.
fn start(file: &Path) -> io::Result<()> {
    let folder = file.parent().filter(|f| !f.as_os_str().is_empty());
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("--host").arg(file);
    if let Some(folder) = folder {
        std::fs::create_dir_all(folder)?;
        // Not in the folder this window was started from, which couldn't be deleted then.
        command.current_dir(folder);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const DETACHED: u32 = 0x8;
        // A job can end all of its programs together. Not every job lets one leave.
        const BREAKAWAY: u32 = 0x0100_0000;
        // Not in a process group of its own: its shells would ignore Ctrl+C.
        if command.creation_flags(DETACHED | BREAKAWAY).spawn().is_ok() {
            return Ok(());
        }
        command.creation_flags(DETACHED);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    command.spawn().map(drop)
}

fn action(name: &str) -> Vec<(String, Value)> {
    vec![("do".into(), name.into())]
}

/// What the host at `file` has.
pub fn list(file: &Path) -> Result<Listing, Problem> {
    let (_, answer) = ask(file, action("list"))?;
    let text = |of: &Value, key: &str| of.get(key).and_then(Value::as_str).map(String::from);
    let kept = answer.get("kept").and_then(Value::as_array);
    let kept = kept.ok_or_else(|| Problem::Refused("the background host lists nothing".into()))?;
    Ok(Listing {
        kept: kept
            .iter()
            .filter_map(|k| {
                Some(Kept {
                    id: text(k, "id")?,
                    process: k
                        .get("process")
                        .and_then(Value::as_u64)
                        .and_then(|n| n.try_into().ok()),
                    // New panes count on from the highest.
                    pane: (k.get("pane")?.as_u64().filter(|n| *n < 1 << 48)).map(PaneId)?,
                    cwd: text(k, "cwd").unwrap_or_default(),
                    command: text(k, "command"),
                    taken: k.get("taken")?.as_bool()?,
                    control: address(k),
                })
            })
            .collect(),
        other_version: answer.get("version").and_then(Value::as_u64) != Some(VERSION),
    })
}

/// The command line pipe in a request or an answer.
fn address(of: &Value) -> Option<Address> {
    let text = |key: &str| of.get(key).and_then(Value::as_str);
    Address::read(text("pipe")?, text("pipe_token")?)
}

/// End the host at `file` and everything it runs.
pub fn stop(file: &Path) -> bool {
    // It hangs up once everything has ended.
    ask(file, action("stop")).is_ok_and(|(mut pipe, _)| pipe.hear().is_err())
}

/// `halo host`: what runs without a window, and how to end it.
pub fn command_line(args: &[String], out: &mut dyn Write) -> io::Result<i32> {
    let file = crate::session::default_path().map(|p| address_file(&p));
    let found = file.as_ref().and_then(|f| Some((f, list(f).ok()?)));
    match (args, found) {
        ([] | [_], None) => writeln!(out, "Nothing runs in the background.")?,
        ([], Some((_, listing))) => {
            for k in &listing.kept {
                let place = if k.taken { "in a window" } else { "no window" };
                let command = k.command.as_deref().unwrap_or("at its prompt");
                let line = format!("{}\t{place}\t{}\t{}", k.pane, shown(&k.cwd), shown(command));
                writeln!(out, "{line}")?;
            }
        }
        ([verb], Some((file, listing))) if verb == "stop" => {
            if !stop(file) {
                writeln!(out, "The host didn't answer.")?;
                return Ok(crate::cli::FAILED);
            }
            let count = listing.kept.len();
            let s = if count == 1 { "" } else { "s" };
            writeln!(out, "Ended {count} shell{s}.")?;
        }
        _ => {
            writeln!(out, "Use `halo host` or `halo host stop`.")?;
            return Ok(crate::cli::USAGE);
        }
    }
    Ok(0)
}

/// The request to open a pane with one of `tries`.
fn open_request(
    seat: &Seat,
    tries: &[Value],
    size: (u16, u16),
    lines: usize,
) -> Vec<(String, Value)> {
    let request = json!({
        "do": "open",
        "pane": seat.pane,
        "pipe": seat.control.as_ref().map(Address::name),
        "pipe_token": seat.control.as_ref().map(Address::token),
        "tries": tries.to_vec(),
        "cols": size.0,
        "rows": size.1,
        "lines": lines,
    });
    request.as_object().map(<[_]>::to_vec).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::pty::{Launch, PaneShared, TermParser};
    use rune::Waker;

    /// Numbers that are the same on every run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self, below: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) as usize % below
        }
    }

    /// Something a program could print on a screen of this size.
    fn piece(rng: &mut Rng, rows: usize, cols: usize) -> String {
        let (r, c) = (rng.next(rows) + 1, rng.next(cols) + 1);
        match rng.next(26) {
            0..=6 => {
                let words = [
                    "ls -la", "é", "漢字", "a", "🙂", "e\u{301}", "  ", "word ", "x\ty",
                ];
                (0..rng.next(14))
                    .map(|_| words[rng.next(words.len())])
                    .collect()
            }
            7..=11 => "\r\n".into(),
            12 => format!("\x1b[{r};{c}H"),
            13 => format!("\x1b[{};{}m", 30 + rng.next(8), 40 + rng.next(8)),
            14 => ["\x1b[1m", "\x1b[7m", "\x1b[4;38;5;99m", "\x1b[48;2;1;2;3m"][rng.next(4)].into(),
            15 => "\x1b[m".into(),
            16 => [
                "\x1b[K", "\x1b[1K", "\x1b[J", "\x1b[2J", "\x1b[3X", "\x1b[2P",
            ][rng.next(6)]
            .into(),
            17 => ["\x1b[L", "\x1b[M", "\x1bM", "\x1b[S", "\x1b[T", "\x1b[2@"][rng.next(6)].into(),
            18 => format!("\x1b[{};{}r", r, rows),
            19 => "\x1b[r".into(),
            20 => ["\x1b7", "\x1b8"][rng.next(2)].into(),
            21 => ["\x1b[?6h", "\x1b[?6l"][rng.next(2)].into(),
            22 => ["\x1b[?1049h", "\x1b[?1049l", "\x1b[?47h", "\x1b[?47l"][rng.next(4)].into(),
            23 => {
                let modes = ["1", "25", "1000", "1003", "1006", "2004", "1004"];
                let on = ["h", "l"][rng.next(2)];
                format!("\x1b[?{}{on}", modes[rng.next(modes.len())])
            }
            24 => ["\x1b[5 q", "\x1b=", "\x1b>", "\x1b[>1u", "\x1b[<u"][rng.next(5)].into(),
            _ => "x".repeat(cols - c + 1) + ["", "yz"][rng.next(2)],
        }
    }

    /// Everything about a terminal that can be seen or that changes what comes next.
    fn look(p: &TermParser) -> String {
        let screen = p.screen();
        let (rows, cols) = screen.size();
        let mut out = format!(
            "{:?} {} {:?} {:?} {:?} {} {}\n",
            screen.cursor_position(),
            screen.scrollback_len(),
            (
                screen.alternate_screen(),
                screen.hide_cursor(),
                screen.bracketed_paste()
            ),
            (
                screen.mouse_protocol_mode(),
                screen.mouse_protocol_encoding(),
                screen.cursor_style()
            ),
            (screen.application_cursor(), screen.application_keypad()),
            screen.attributes_formatted().escape_debug(),
            p.callbacks().kitty.flags(screen.alternate_screen()),
        );
        for row in 0..rows.get() {
            for col in 0..cols.get() {
                let cell = screen.cell(row, col).unwrap();
                // A space and nothing at all look the same.
                let text = if cell.has_contents() {
                    cell.contents()
                } else {
                    " "
                };
                let colors = (cell.fgcolor(), cell.bgcolor(), cell.bold(), cell.inverse());
                out += &format!(
                    "{text}{}",
                    if colors == Default::default() {
                        String::new()
                    } else {
                        format!("{colors:?}")
                    }
                );
            }
            out.push('\n');
        }
        // Line by line: whether a row that was drawn over still belongs to the one above it only
        // matters for copying, and isn't sent. Lines that end in blanks lose them.
        for line in 0..screen.scrollback_len() {
            out += screen.lines(line..line + 1).trim_end();
            out.push('\n');
        }
        out
    }

    #[test]
    fn a_replay_makes_the_same_terminal() {
        for seed in 0..300 {
            let mut rng = Rng(seed);
            let (rows, cols) = (3 + rng.next(12) as u16, 4 + rng.next(30) as u16);
            let lines = [5, 50, 4000][rng.next(3)];
            let first = PaneShared::mock_with_scrollback(rows, cols, lines);
            for _ in 0..rng.next(120) {
                first.feed(piece(&mut rng, rows.into(), cols.into()).as_bytes());
            }
            // Attached at another size: the terminal is rebuilt at the one it had.
            let second = PaneShared::mock_with_scrollback(9, 9, lines);
            let (replay, state) =
                first.with_parser(|p| (p.screen().replay(usize::MAX), p.callbacks().state()));
            second.resize(cols, rows);
            second.restore(cols, rows, replay.as_bytes(), &state);
            let same = |when: &str| {
                let (a, b) = (first.with_parser(look), second.with_parser(look));
                let differs = a
                    .lines()
                    .zip(b.lines())
                    .enumerate()
                    .find(|(_, (a, b))| a != b);
                assert!(a == b, "seed {seed}, {rows} x {cols}, {when}: {differs:#?}");
            };
            same("at once");
            // What isn't visible shows in what happens next.
            for n in 0..40 {
                let more = piece(&mut rng, rows.into(), cols.into());
                first.feed(more.as_bytes());
                second.feed(more.as_bytes());
                same(&format!("after {n} more, the last {more:?}"));
            }
        }
    }

    #[test]
    fn marks_come_along() {
        let first = PaneShared::mock_with_scrollback(6, 40, 100);
        for n in 0..9 {
            first.feed(
                format!("\x1b]133;A\x07$ \x1b]133;B\x07run {n}\r\n\x1b]133;C;run {n}\x07out {n}\r\n\x1b]133;D;{n}\x07")
                    .as_bytes(),
            );
        }
        first.feed(b"\x1b]7;file:///tmp/x\x07\x1b]2;a title\x07\x1b]133;A\x07$ \x1b]133;B\x07ty");
        let (replay, state) =
            first.with_parser(|p| (p.screen().replay(usize::MAX), p.callbacks().state()));
        let state = parse_owned(&written(&state)).unwrap();
        let second = PaneShared::mock_with_scrollback(6, 40, 100);
        second.restore(40, 6, replay.as_bytes(), &state);
        let read = |p: &PaneShared| {
            let seen = p.prompts_seen();
            p.with_parser(|p| {
                let cb = p.callbacks();
                let last = cb.last_command().unwrap();
                let out = p.screen().lines(last.start..last.end.unwrap());
                (
                    (cb.title.clone(), cb.cwd.clone(), cb.prompts()),
                    (last.text.clone(), last.status, out),
                    (cb.is_typing(p.screen()), seen),
                )
            })
        };
        assert_eq!(read(&first), read(&second));
        assert_eq!(read(&second).1, ("run 8".into(), Some(8), "out 8".into()));
        assert_eq!(second.take_alerts().len(), 0, "nothing is told twice");
        assert!(second.written().is_empty());
    }

    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A host in this process, and its address file.
    fn host(name: &str) -> (Folder, PathBuf, std::thread::JoinHandle<io::Result<()>>) {
        let folder = std::env::temp_dir().join(format!("halo-host-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = address_file(&folder.join("session"));
        let at = file.clone();
        let host = std::thread::spawn(move || serve::serve(&at, Duration::from_millis(1500)));
        until("the host answers", || list(&file).is_ok());
        (Folder(folder), file, host)
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let began = Instant::now();
        while !done() {
            assert!(began.elapsed() < Duration::from_secs(20), "never: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn window(file: &Path, attach: Option<String>, size: (u16, u16)) -> Arc<PaneShared> {
        let waker: Waker = Arc::new(|| {});
        let launch = Launch {
            program: Some(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }),
            cwd: Some(&std::env::temp_dir()),
            scrollback: 1000,
            integrate: false,
            prompt: "own",
            env: vec![("HALO_TEST", "from the window".into())],
            above: Some("\x1b[31mfrom last time".into()),
        };
        let seat = Seat {
            file: file.into(),
            attach,
            pane: PaneId(7),
            control: Address::read("a-pipe", &"1".repeat(64)),
        };
        PaneShared::hosted(size.1, size.0, waker, &launch, seat)
    }

    /// The window goes away without a word, as when it crashes.
    fn vanish(pane: &PaneShared) {
        let mut line = pane.line();
        line.over = true;
        if let Some(stream) = line.stream.take() {
            let _ = (&*stream).write_all(&[0xff; HEAD]);
        }
    }

    fn shows(pane: &PaneShared, text: &str) -> bool {
        pane.with_parser(|p| p.screen().history().contains(text))
    }

    /// Whoever gets hold of the pipe, with the token or without, can't bring the host down with it.
    #[test]
    fn nonsense_does_not_stop_the_host() {
        let (_folder, file, host) = host("nonsense");
        let kept = window(&file, None, (80, 24));
        until("the shell is there", || kept.host_id().is_some());
        let written = std::fs::read_to_string(&file).unwrap();
        let (name, token) = written.trim().split_once('\n').unwrap();
        let address = Address::read(name, token).unwrap();
        let cwd = std::env::temp_dir().to_string_lossy().replace('\\', "/");
        std::thread::scope(|scope| {
            for n in 0..48usize {
                let (address, cwd) = (&address, cwd.as_str());
                scope.spawn(move || {
                    let Ok((mut stream, word)) = address.connect() else {
                        return;
                    };
                    let huge = "9".repeat(400);
                    let what = [
                        r#""do":"open""#.to_string(),
                        r#""do":"open","tries":[{"args":[],"env":[]},{"args":["\u0000"],"env":[]}]"#.into(),
                        r#""do":"open","tries":[{"args":["no-such-program"],"env":[["a"],[1,2],7]}]"#.into(),
                        format!(r#""do":"open","tries":[{{"args":["no-such-program"],"env":[],"cwd":"{cwd}"}}],"cols":0,"rows":0,"lines":{huge}"#),
                        r#""do":"open","tries":[{"args":["no-such-program"],"env":[]}],"cols":65536,"rows":-1"#.into(),
                        r#""do":"attach","id":"x""#.into(),
                        r#""do":"attach","id":["#.into(),
                        r#""do":7"#.into(),
                    ];
                    let what = &what[n % what.len()];
                    let line = match n / 8 {
                        0 => format!("{{\"token\":\"{word}\",\"version\":{VERSION},{what}}}\n"),
                        1 => format!("{{\"token\":\"{word}\",{what}}}\n"),
                        2 => format!("{{\"token\":\"{}\",{what}}}\n", "0".repeat(32)),
                        3 => format!("{}\n", "[".repeat(200_000)),
                        4 => "\0\u{ffff}é\n".repeat(50),
                        _ => String::new(),
                    };
                    let _ = stream.write_all(line.as_bytes());
                    if n / 8 < 5 {
                        let mut answer = Vec::new();
                        let _ = stream.take(4096).read_to_end(&mut answer);
                        let answer = String::from_utf8_lossy(&answer);
                        assert!(!answer.contains("\"id\""), "{line} got {answer}");
                    }
                });
            }
        });
        assert_eq!(list(&file).unwrap().kept.len(), 1);
        kept.write(b"echo still here\r");
        until("the shell answers", || shows(&kept, "\nstill here"));
        kept.shutdown();
        host.join().unwrap().unwrap();
    }

    #[test]
    fn a_shell_outlives_its_window() {
        let (_folder, file, host) = host("outlives");
        let first = window(&file, None, (80, 24));
        // Typed before there is a connection, let alone a shell.
        let echo = if cfg!(windows) {
            "%HALO_TEST%"
        } else {
            "$HALO_TEST"
        };
        first.write(format!("echo [{echo}]\r").as_bytes());
        until("the environment arrives", || {
            shows(&first, "[from the window]")
        });
        let id = first.host_id().expect("it is hosted");
        let process = first.process_id();
        let kept = list(&file).unwrap().kept;
        assert_eq!(
            (kept.len(), kept[0].pane, kept[0].taken),
            (1, PaneId(7), true)
        );
        let address = Address::read("a-pipe", &"1".repeat(64));
        assert!(address.is_some() && kept[0].control == address);

        // A second window can't have it.
        let other = window(&file, Some(id.clone()), (80, 24));
        until("it gets one of its own", || other.host_id().is_some());
        assert_ne!(other.host_id(), Some(id.clone()));
        other.shutdown();

        vanish(&first);
        until("the host notices", || !list(&file).unwrap().kept[0].taken);
        let again = window(&file, Some(id.clone()), (100, 30));
        until("the old screen is back", || {
            shows(&again, "[from the window]")
        });
        assert!(shows(&again, "from last time\n--- restored ---"));
        assert_eq!((again.host_id(), again.process_id()), (Some(id), process));
        again.write(b"echo still here\r");
        until("it still listens", || shows(&again, "\nstill here"));

        // Closing the pane ends the shell, and then the host.
        again.shutdown();
        host.join().unwrap().unwrap();
        assert!(!file.exists() && matches!(list(&file), Err(Problem::Gone)));
    }

    #[test]
    fn a_window_that_closes_while_it_connects_leaves_the_shell() {
        let (_folder, file, host) = host("hurry");
        let first = window(&file, None, (80, 24));
        until("it runs", || first.host_id().is_some());
        let id = first.host_id().unwrap();
        vanish(&first);
        until("the host notices", || !list(&file).unwrap().kept[0].taken);
        // Gone again before the connection is there.
        for _ in 0..5 {
            let next = window(&file, Some(id.clone()), (80, 24));
            next.line().let_go();
            until("the host answered it", || Arc::strong_count(&next) == 1);
        }
        until("the shell is free", || {
            list(&file)
                .unwrap()
                .kept
                .iter()
                .any(|k| k.id == id && !k.taken)
        });
        let last = window(&file, Some(id.clone()), (80, 24));
        until("it is back", || last.host_id() == Some(id.clone()));
        last.shutdown();
        host.join().unwrap().unwrap();
    }

    #[test]
    fn the_end_of_a_shell_and_of_the_host_reach_the_window() {
        let (_folder, file, host) = host("ends");
        let pane = window(&file, None, (80, 24));
        pane.write(b"exit 3\r");
        until("the exit code arrives", || pane.exit_code() == Some(3));
        assert_eq!(pane.host_id(), None);

        let pane = window(&file, None, (80, 24));
        until("it runs", || pane.host_id().is_some());
        assert!(stop(&file));
        until("the pane says so", || pane.exit_code().is_some());
        drop(pane);
        host.join().unwrap().unwrap();
    }

    #[test]
    fn a_program_that_pretends_to_be_an_old_host_learns_nothing() {
        use interprocess::local_socket::traits::Listener as _;
        let folder = std::env::temp_dir().join(format!("halo-pretends-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("session.host");
        let address = Address::new("halo-old").unwrap();
        // As the first version wrote it.
        let old = format!("{}\n{}", address.name(), "0".repeat(32));
        std::fs::write(&file, old).unwrap();
        let door = address.listen().unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut pipe = Pipe::new(door.accept().unwrap());
                pipe.hear().unwrap();
                pipe.say(&json!({ "version": VERSION, "kept": [] }))
                    .unwrap();
            });
            assert!(list(&file).unwrap().other_version, "whatever it says");
        });
        // It isn't even connected to for anything else.
        let secret = ("tries".to_string(), Value::from("everything"));
        for what in ["open", "attach"] {
            let request = vec![("do".into(), what.into()), secret.clone()];
            assert!(matches!(ask(&file, request), Err(Problem::Gone)), "{what}");
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn strangers_and_other_versions_are_refused() {
        let (_folder, file, host) = host("refuses");
        let address = std::fs::read_to_string(&file).unwrap();
        let (name, token) = address.trim().split_once('\n').unwrap();
        let address = Address::read(name, token).unwrap();
        let say = |token: &str, version: u64, what: &str| {
            let mut pipe = Pipe::new(address.connect().unwrap().0);
            pipe.say(&json!({ "do": what, "token": token, "version": version }))
                .unwrap();
            pipe.hear().unwrap()
        };
        let err = |v: Value| v.get("err").and_then(Value::as_str).map(String::from);
        let token = &token[32..];
        assert_eq!(
            err(say("wrong", VERSION, "list")).as_deref(),
            Some("not allowed")
        );
        assert_eq!(
            err(say(token, 99, "open")).as_deref(),
            Some("another version")
        );
        assert_eq!(
            err(say(token, 99, "list")),
            None,
            "any version may ask and stop"
        );
        host.join().unwrap().unwrap();
    }
}
