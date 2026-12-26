//! Installing and removing Halo on Windows.
//!
//! `rune bundle` makes the setup file: `halo.exe` with a packed copy of itself behind it. Rune
//! puts the files in place, adds Halo to the Start menu and to the list of apps in Windows'
//! settings, and takes all of it away again, without a word on the screen. This is the window
//! around that. It runs Rune's part as a program of its own, and shows what that answers.
//!
//! `--quiet` leaves the window out, for package managers.

use std::ffi::OsString;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use rune::{App, AppSpec, FileDialogOptions, Key, KeyEvent, Tx, Waker, WindowOptions};
use rune_update::win_install::{
    self, InstallLocation, ProductSpec, installed_root, read_overlay_from_path,
    run_if_asked_with_product,
};

use crate::{notify, session, theme, ui};

const EXE: &str = "halo.exe";
/// How long the windows of a running Halo get to close.
const CLOSING: Duration = Duration::from_secs(4);
const SIZE: (f32, f32) = (560.0, 380.0);

// How a program is started.
const NO_CONSOLE_WINDOW: u32 = 0x0800_0000;
const DETACHED: u32 = 0x8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Install,
    Remove,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Waiting for a yes.
    Ready,
    Working,
    Done,
    Failed(String),
}

pub struct Setup {
    pub job: Job,
    pub step: Step,
    pub folder: PathBuf,
    /// Why Halo can't go in `folder`.
    pub problem: Option<String>,
    /// There is a Halo in `folder`.
    pub there: bool,
    /// It runs, and has to be closed.
    pub running: bool,
    pub desktop: bool,
    waker: Option<Waker>,
    answer: Option<Receiver<Result<(), String>>>,
}

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Asked {
    /// Nothing about setup.
    Nothing,
    /// Rune's part, without a window.
    Rune,
    Window {
        job: Job,
        folder: Option<PathBuf>,
        desktop: bool,
    },
}

/// `is_setup_file`: there is a packed Halo behind this program.
fn asked(args: &[OsString], is_setup_file: impl Fn() -> bool) -> Asked {
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let job = match args.first().and_then(|a| a.to_str()) {
        Some("--install-windows" | "--uninstall-cleanup") => return Asked::Rune,
        Some("--uninstall") => Job::Remove,
        // Whatever a setup file is told, it doesn't become the terminal.
        _ if is_setup_file() => Job::Install,
        _ => return Asked::Nothing,
    };
    // Rune knows what else there is, and what is wrong with it.
    let known = ["--uninstall", "--root", "--desktop-shortcut"];
    let mut folder = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--root" {
            folder = rest.next().map(PathBuf::from);
        } else if !known.iter().any(|k| arg == k) {
            return Asked::Rune;
        }
    }
    if has("--root") && folder.is_none() {
        return Asked::Rune;
    }
    Asked::Window {
        job,
        folder,
        desktop: has("--desktop-shortcut"),
    }
}

/// What Windows is told about Halo.
fn product() -> ProductSpec {
    ProductSpec::new(notify::NAME, notify::ID, EXE, env!("CARGO_PKG_VERSION"))
        // Rune would have web pages open Halo with links that start with `halo:`.
        .with_scheme("")
        .with_protected_data_dirs(own_folder().into_iter().collect())
}

/// The folder with the settings, the session and the notes. It outlives Halo.
fn own_folder() -> Option<PathBuf> {
    session::own_folder()
}

/// Do what the command line asks, if it is about setup. Returns whether it was.
pub fn main() -> bool {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let is_setup_file = || {
        let exe = std::env::current_exe().ok();
        exe.is_some_and(|exe| matches!(read_overlay_from_path(&exe), Ok(Some(_))))
    };
    match asked(&args, is_setup_file) {
        Asked::Nothing => return false,
        Asked::Rune => {
            // It ends the program, unless there was nothing for it.
            run_if_asked_with_product(|| Some(product()), own_folder);
            eprintln!("error: the setup of Halo doesn't know these options");
            std::process::exit(2);
        }
        Asked::Window {
            job,
            folder,
            desktop,
        } => window(Setup::new(job, folder, desktop)),
    }
    true
}

fn window(state: Setup) {
    guard::leave_empty_console();
    rune::set_app_icon_resource(1);
    let title = match state.job {
        Job::Install => "Install Halo",
        Job::Remove => "Remove Halo",
    };
    let mut spec = AppSpec::new(title, SIZE, Setup::nothing, ui::setup::view);
    spec.fonts = theme::FONTS;
    spec.families = (theme::FONT_NAME, theme::FONT_NAME);
    spec.setup = Some(|s, waker| s.waker = Some(waker));
    spec.poll = Some(|s, _, tx| s.poll(tx));
    spec.on_key = Some(Setup::on_key);
    App::new(spec)
        .with_state(state)
        .color_scheme(rune::ColorScheme::Dark)
        .titlebar(rune::Titlebar::new(theme::TITLEBAR_H))
        .window_options(WindowOptions::default().resizable(false))
        .cpu_first(rune::CpuFirst::Only)
        .run();
}

/// Where Halo goes when somebody picks `folder`: in a folder of its own.
fn within(folder: &Path) -> PathBuf {
    let own = (folder.file_name()).is_some_and(|name| name.eq_ignore_ascii_case(notify::NAME));
    if own || folder.join(EXE).is_file() {
        folder.to_path_buf()
    } else {
        folder.join(notify::NAME)
    }
}

/// Rune's part, as a program of its own: it ends the program it runs in.
fn rune_does(args: &[OsString]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let done = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .creation_flags(NO_CONSOLE_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if done.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&done.stderr);
    let said = said.trim().trim_start_matches("error: ");
    Err(if said.is_empty() {
        "Windows gave no reason.".into()
    } else {
        said.into()
    })
}

impl Setup {
    /// What Rune starts from until it is given the real one.
    fn nothing() -> Setup {
        Setup {
            job: Job::Install,
            step: Step::Ready,
            folder: PathBuf::new(),
            problem: None,
            there: false,
            running: false,
            desktop: false,
            waker: None,
            answer: None,
        }
    }

    fn new(job: Job, folder: Option<PathBuf>, desktop: bool) -> Setup {
        let mut s = Setup {
            job,
            desktop,
            ..Setup::nothing()
        };
        let known = folder.or_else(|| installed_root(&product()));
        match (job, known) {
            (Job::Remove, None) => {
                s.step = Step::Failed("Halo isn't installed for this account.".into());
            }
            (Job::Install, None) => match win_install::default_root(&product()) {
                Some(folder) => s.go_to(folder),
                None => s.step = Step::Failed("Windows doesn't say where programs go.".into()),
            },
            (_, Some(folder)) => s.go_to(folder),
        }
        s
    }

    fn go_to(&mut self, folder: PathBuf) {
        self.folder = folder;
        self.look();
    }

    /// See what is in the folder now.
    fn look(&mut self) {
        let found = InstallLocation::resolve(&product(), Some(&self.folder));
        self.there = self.folder.join(EXE).is_file();
        self.running = found.as_ref().is_ok_and(InstallLocation::running);
        self.problem = found.err();
    }

    pub fn choose_folder(&mut self, tx: &mut Tx) {
        let options = FileDialogOptions {
            title: "Where to put Halo".into(),
            directory: (self.folder.ancestors().skip(1))
                .find(|f| f.is_dir())
                .map(Path::to_path_buf),
            add_to_recent: false,
            ..FileDialogOptions::default()
        };
        tx.open_folder(options, |s: &mut Setup, chosen, _| {
            if let Ok(Some(folder)) = chosen
                && s.step == Step::Ready
            {
                s.go_to(within(&folder));
            }
        });
    }

    /// The button on the right, and Enter.
    pub fn yes(&mut self, tx: &mut Tx) {
        match self.step {
            Step::Ready => self.begin(),
            Step::Working => {}
            Step::Done => {
                self.open();
                tx.request_quit();
            }
            Step::Failed(_) => tx.request_quit(),
        }
    }

    /// The button beside it, and Esc.
    pub fn no(&mut self, tx: &mut Tx) {
        if self.step != Step::Working {
            tx.request_quit();
        }
    }

    fn on_key(&mut self, key: &KeyEvent, tx: &mut Tx) -> bool {
        match key.key {
            Key::Enter => self.yes(tx),
            Key::Escape => self.no(tx),
            _ => return false,
        }
        true
    }

    fn begin(&mut self) {
        let knew = self.running;
        self.look();
        // Halo was opened since: say so before it is closed.
        if self.problem.is_some() || (self.running && !knew) {
            return;
        }
        self.step = Step::Working;
        let (job, folder, desktop) = (self.job, self.folder.clone(), self.desktop);
        let waker = self.waker.clone();
        let (send, answer) = mpsc::channel();
        self.answer = Some(answer);
        std::thread::spawn(move || {
            // Rune would wait longer, for the background host too, which no window can close.
            win_install::close_running(&folder, CLOSING);
            let mut args: Vec<OsString> = match job {
                Job::Install => vec!["--install-windows".into(), "--no-launch".into()],
                Job::Remove => vec!["--uninstall".into(), "--quiet".into()],
            };
            args.extend(["--root".into(), folder.into()]);
            if job == Job::Install && desktop {
                args.push("--desktop-shortcut".into());
            }
            let _ = send.send(rune_does(&args));
            if let Some(waker) = waker {
                waker();
            }
        });
    }

    fn poll(&mut self, tx: &mut Tx) -> bool {
        let Some(answer) = self.answer.as_ref().and_then(|a| a.try_recv().ok()) else {
            return false;
        };
        self.answer = None;
        match answer {
            // What takes the files away waits for this program, which is one of them.
            Ok(()) if self.job == Job::Remove => tx.request_quit(),
            Ok(()) => self.step = Step::Done,
            Err(problem) => self.step = Step::Failed(problem),
        }
        true
    }

    /// Open the Halo that was installed.
    fn open(&self) {
        let mut halo = Command::new(self.folder.join(EXE));
        // Its first shell starts there. A setup file is often in the folder for downloads.
        if let Some(home) = std::env::var_os("USERPROFILE") {
            halo.current_dir(home);
        }
        let _ = halo
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(DETACHED)
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str, is_setup_file: bool) -> Asked {
        let args: Vec<OsString> = line.split_whitespace().map(OsString::from).collect();
        asked(&args, || is_setup_file)
    }

    #[test]
    fn only_a_setup_file_installs_when_it_is_opened() {
        assert_eq!(read("", false), Asked::Nothing);
        for line in ["ls", "--host file", "--toast-activated", "help", "--quiet"] {
            assert_eq!(read(line, false), Asked::Nothing, "{line}");
        }
        let window = |folder: Option<&str>, desktop| Asked::Window {
            job: Job::Install,
            folder: folder.map(PathBuf::from),
            desktop,
        };
        assert_eq!(read("", true), window(None, false));
        assert_eq!(
            read(r"--root D:\Apps\Halo --desktop-shortcut", true),
            window(Some(r"D:\Apps\Halo"), true)
        );
    }

    #[test]
    fn quiet_and_what_is_not_understood_goes_to_rune() {
        for line in [
            "--quiet",
            "--quiet --no-launch",
            "--root D:/x --quiet",
            "--root",
            "--desktop-shortcut --what",
            "--what --quiet",
            "ls",
            "--host file",
        ] {
            assert_eq!(read(line, true), Asked::Rune, "{line}");
        }
        for line in [
            "--install-windows",
            "--uninstall --quiet",
            "--uninstall --purge",
            "--uninstall-cleanup --wait 1 --root x",
        ] {
            assert_eq!(read(line, false), Asked::Rune, "{line}");
        }
    }

    #[test]
    fn removing_asks_first() {
        let asked = Asked::Window {
            job: Job::Remove,
            folder: None,
            desktop: false,
        };
        assert_eq!(read("--uninstall", false), asked);
    }

    #[test]
    fn windows_is_told_only_what_halo_needs() {
        let product = product();
        // No web page may start it.
        assert_eq!(product.effective_schemes(), Vec::<String>::new());
        assert!(product.file_types.is_empty());
        assert_eq!(product.app_id, "Halo.Terminal");
        assert_eq!(product.folder, "Halo");
        assert_eq!(product.shortcut_file_name().unwrap(), "Halo.lnk");
    }

    #[test]
    fn halo_gets_a_folder_of_its_own() {
        assert_eq!(within(Path::new(r"D:\Apps")), Path::new(r"D:\Apps\Halo"));
        assert_eq!(
            within(Path::new(r"D:\Apps\halo")),
            Path::new(r"D:\Apps\halo")
        );
    }

    #[test]
    fn a_folder_with_other_things_in_it_is_refused() {
        let folder = std::env::temp_dir().join(format!("halo-setup-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("mine.txt"), "mine").unwrap();
        let mut s = Setup::new(Job::Install, Some(folder.clone()), false);
        assert!(s.problem.is_some());
        // And stays as it is when somebody insists.
        s.yes(&mut Tx::default());
        assert_eq!(s.step, Step::Ready);
        std::fs::remove_file(folder.join("mine.txt")).unwrap();
        s.look();
        assert_eq!(s.problem, None);
        assert!(!s.there && !s.running);
        std::fs::remove_dir(folder).unwrap();
    }
}
