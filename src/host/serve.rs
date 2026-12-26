//! The host's own process.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use interprocess::local_socket::traits::ListenerExt as _;
use rune::Waker;
use rune_json::{Value, json};

use super::link::{from_json, send_replay};
use super::{END, INPUT, Pipe, RESIZE, Stream, VERSION};
use crate::pipe::Address;
use crate::secret::Secret;
use crate::session;
use crate::terminal::pty::{PaneShared, Pty, lock};
use crate::tiling::PaneId;

/// Lines of scrollback the host keeps for each pane. A window has its own, longer one.
pub(super) const KEEP: usize = 2000;
/// How long the host stays when it has nothing to run.
const LINGER: Duration = Duration::from_secs(3);
/// How long a new host waits for one that is just ending.
const PREDECESSOR: Duration = Duration::from_secs(2);
/// How long the last output of a shell may take.
const DRAIN: Duration = Duration::from_millis(500);
/// How many programs can be connected without having said what they want.
const MAX_STRANGERS: usize = 64;
/// How long `stop` waits for the shells to end.
const ENDING: Duration = Duration::from_secs(2);

struct Shell {
    pane: PaneId,
    shared: Arc<PaneShared>,
    control: Option<Address>,
    /// The folder it started in.
    cwd: String,
    taken: AtomicBool,
}

#[derive(Default)]
struct Host {
    shells: Mutex<BTreeMap<String, Arc<Shell>>>,
    clients: AtomicUsize,
    /// Those that haven't said what they want.
    strangers: AtomicUsize,
    stopping: AtomicBool,
    /// Something ended or hung up.
    news: (Mutex<bool>, Condvar),
}

/// Run a host that can be reached through the address in `file`. Returns when it has had nothing
/// to run for a while, or at once when another host is there.
pub fn main(file: &Path) -> i32 {
    match serve(file, LINGER) {
        Ok(()) => 0,
        Err(_) => crate::cli::FAILED,
    }
}

pub(super) fn serve(file: &Path, linger: Duration) -> io::Result<()> {
    // Held until this process ends, however it ends.
    let mut lock_opts = std::fs::OpenOptions::new();
    lock_opts.write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut lock_opts, 0o600);
    let guard = lock_opts.open(file.with_extension("host-lock"))?;
    let began = Instant::now();
    while guard.try_lock().is_err() {
        if began.elapsed() > PREDECESSOR {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let address = Address::new("halo-host")?;
    let listener = address.listen()?;
    let written = format!("{}\n{}\n", address.name(), address.token());
    session::write(file, &written).map_err(io::Error::other)?;

    let host = Arc::new(Host::default());
    let accepting = Arc::clone(&host);
    #[cfg(target_os = "macos")]
    let listening = address.clone();
    std::thread::Builder::new()
        .name("halo-host".into())
        .spawn(move || {
            let (host, address) = (accepting, Arc::new(address));
            for stream in listener.incoming() {
                let Ok(stream) = stream else {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                };
                // Each has a thread, which waits for as long as nothing is said.
                if host.strangers.load(Ordering::Acquire) >= MAX_STRANGERS {
                    continue;
                }
                host.strangers.fetch_add(1, Ordering::AcqRel);
                host.clients.fetch_add(1, Ordering::AcqRel);
                let (client, address) = (Arc::clone(&host), Arc::clone(&address));
                let thread = std::thread::Builder::new().name("halo-client".into());
                let spawned = thread.spawn(move || {
                    let _ = client.answer(Pipe::new(stream), &address);
                    client.clients.fetch_sub(1, Ordering::AcqRel);
                    client.tell();
                });
                if spawned.is_err() {
                    host.strangers.fetch_sub(1, Ordering::AcqRel);
                    host.clients.fetch_sub(1, Ordering::AcqRel);
                }
            }
        })?;
    host.wait_until_idle(linger);
    // Still holding the lock, so it can't be a successor's.
    #[cfg(target_os = "macos")]
    listening.unlink_listener();
    let _ = std::fs::remove_file(file);
    Ok(())
}

fn refuse(pipe: &Pipe, why: &str) -> io::Result<()> {
    pipe.say(&json!({ "err": why, "version": VERSION }))
}

impl Host {
    fn tell(&self) {
        *lock(&self.news.0) = true;
        self.news.1.notify_all();
    }

    /// Sleep until there has been no shell and no window for `linger`.
    fn wait_until_idle(&self, linger: Duration) {
        let idle = || lock(&self.shells).is_empty() && self.clients.load(Ordering::Acquire) == 0;
        loop {
            self.forget_ended();
            let was_idle = idle();
            let mut news = lock(&self.news.0);
            if !*news {
                let wait = match was_idle {
                    // Told to go.
                    true if self.stopping.load(Ordering::Acquire) => return,
                    true => linger,
                    false => Duration::MAX,
                };
                let waited = self.news.1.wait_timeout(news, wait);
                let (guard, _) = waited.unwrap_or_else(|poisoned| poisoned.into_inner());
                news = guard;
                if was_idle && !*news {
                    drop(news);
                    // Someone may have come in just now.
                    if idle() {
                        return;
                    }
                    continue;
                }
            }
            *news = false;
        }
    }

    /// Let go of shells that have ended, unless a window still shows one.
    fn forget_ended(&self) {
        lock(&self.shells).retain(|_, shell| {
            let done = shell.shared.exit_code().is_some() && !shell.taken.load(Ordering::Acquire);
            if done {
                shell.shared.shutdown();
            }
            !done
        });
    }

    fn answer(self: &Arc<Self>, mut pipe: Pipe, address: &Address) -> io::Result<()> {
        let request = address.greet(&pipe.stream).and_then(|()| pipe.hear());
        self.strangers.fetch_sub(1, Ordering::AcqRel);
        let request = request?;
        let text = |key: &str| request.get(key).and_then(Value::as_str);
        if !text("token").is_some_and(|word| address.admits(word)) {
            return refuse(&pipe, "not allowed");
        }
        // These two never change, whatever the version.
        match text("do") {
            Some("list") => return pipe.say(&self.list()),
            Some("stop") => return self.stop(&pipe),
            _ => {}
        }
        if request.get("version").and_then(Value::as_u64) != Some(VERSION) {
            return refuse(&pipe, "another version");
        }
        match text("do") {
            _ if self.stopping.load(Ordering::Acquire) => refuse(&pipe, "stopping"),
            Some("open") => self.open(pipe, &request),
            Some("attach") => self.attach(pipe, text("id").unwrap_or_default()),
            _ => refuse(&pipe, "that isn't a request"),
        }
    }

    fn list(&self) -> Value {
        let shells = lock(&self.shells);
        let running = |(_, s): &(&String, &Arc<Shell>)| s.shared.exit_code().is_none();
        let kept: Vec<Value> = shells
            .iter()
            .filter(running)
            .map(|(id, s)| {
                let (cwd, command) = s.shared.with_parser(|p| {
                    let cb = p.callbacks();
                    // Enough to know it by. All of them go on one line.
                    let start = |c: &String| c.chars().take(200).collect::<String>();
                    (cb.cwd.clone(), cb.command.as_ref().map(start))
                });
                json!({
                    "id": id.as_str(),
                    "process": s.shared.process_id(),
                    "pane": s.pane,
                    "cwd": cwd.unwrap_or_else(|| s.cwd.clone()),
                    "command": command,
                    "taken": s.taken.load(Ordering::Acquire),
                    "pipe": s.control.as_ref().map(Address::name),
                    "pipe_token": s.control.as_ref().map(Address::token),
                })
            })
            .collect();
        json!({ "version": VERSION, "kept": kept })
    }

    fn stop(&self, pipe: &Pipe) -> io::Result<()> {
        self.stopping.store(true, Ordering::Release);
        pipe.say(&json!({ "version": VERSION }))?;
        let shells: Vec<_> = lock(&self.shells).values().cloned().collect();
        for shell in &shells {
            shell.shared.shutdown();
        }
        let began = Instant::now();
        while shells.iter().any(|s| s.shared.exit_code().is_none()) && began.elapsed() < ENDING {
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    fn open(self: &Arc<Self>, pipe: Pipe, request: &Value) -> io::Result<()> {
        let number = |key: &str| request.get(key).and_then(Value::as_u64);
        let text = |key: &str| request.get(key).and_then(Value::as_str).map(String::from);
        let tries = request.get("tries").and_then(Value::as_array);
        let tries: Vec<_> = tries
            .unwrap_or_default()
            .iter()
            .filter_map(from_json)
            .collect();
        let size = |key: &str, usual: u16| number(key).map_or(Some(usual), |n| n.try_into().ok());
        let Some((cols, rows)) = size("cols", 80).zip(size("rows", 24)) else {
            return refuse(&pipe, "that isn't a size");
        };
        let Ok(id) = Secret::new().map(|s| s.halves().0.to_string()) else {
            return refuse(&pipe, "there are no random numbers");
        };
        let cwd = tries.first().and_then(|t| t.get_cwd());
        let cwd = cwd.map(|c| c.to_string_lossy().into_owned());
        let host = Arc::clone(self);
        let waker: Waker = Arc::new(move || host.tell());
        let lines = (number("lines").unwrap_or(0) as usize).min(KEEP);
        let shared = PaneShared::blank(rows, cols, lines, waker);
        shared.mute();
        shared.expect(text("key").and_then(|k| Secret::read(&k)), &tries);
        let pty = match Pty::first(tries, rows, cols) {
            Ok(pty) => pty,
            Err(problem) => return refuse(&pipe, &problem),
        };
        shared.put_above(text("above").as_deref());
        let shell = Arc::new(Shell {
            pane: PaneId(number("pane").unwrap_or(0)),
            shared: Arc::clone(&shared),
            control: super::address(request),
            cwd: cwd.unwrap_or_default(),
            taken: AtomicBool::new(true),
        });
        let process = pty.process_id();
        lock(&self.shells).insert(id.clone(), Arc::clone(&shell));
        // Said before anything is read, so nothing the shell prints can come first. When the
        // window is gone already, the shell waits for the next one.
        let said = pipe.say(&json!({ "version": VERSION, "id": id, "process": process }));
        if said.is_ok() {
            *shared.tap() = Some(Arc::clone(&pipe.stream));
        }
        shared.run(pty);
        self.serve_window(pipe, &shell);
        Ok(())
    }

    fn attach(&self, pipe: Pipe, id: &str) -> io::Result<()> {
        let shell = lock(&self.shells).get(id).cloned();
        let Some(shell) = shell.filter(|s| s.shared.exit_code().is_none()) else {
            return refuse(&pipe, "ended");
        };
        if shell.taken.swap(true, Ordering::AcqRel) {
            return refuse(&pipe, "taken");
        }
        let said = {
            // Output waits, so that it goes on exactly where the replay ends.
            let mut tap = shell.shared.tap();
            let (answer, replay) = shell.shared.with_parser(|p| {
                let (rows, cols) = p.screen().size();
                let answer = json!({
                    "version": VERSION,
                    "id": id,
                    "process": shell.shared.process_id(),
                    "cols": cols.get(),
                    "rows": rows.get(),
                    "state": p.callbacks().state(),
                });
                (answer, p.screen().replay(usize::MAX))
            });
            let said = pipe.say(&answer).and_then(|()| send_replay(&pipe, &replay));
            if said.is_ok() {
                *tap = Some(Arc::clone(&pipe.stream));
            }
            said
        };
        self.serve_window(pipe, &shell);
        said
    }

    /// Carry out what the window sends until it hangs up.
    fn serve_window(&self, mut pipe: Pipe, shell: &Shell) {
        let mut buf = Vec::new();
        loop {
            match pipe.frame(&mut buf) {
                Ok(INPUT) => shell.shared.write(&buf),
                Ok(RESIZE) => {
                    if let [a, b, c, d] = buf[..] {
                        let (cols, rows) = (u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]));
                        shell.shared.resize(cols, rows);
                    }
                }
                Ok(END) => {
                    shell.shared.shutdown();
                    // What it printed last can still be on its way.
                    let began = Instant::now();
                    while !shell.shared.is_drained() && began.elapsed() < DRAIN {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        *shell.shared.tap() = None::<Arc<Stream>>;
        shell.taken.store(false, Ordering::Release);
    }
}
