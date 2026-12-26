//! Shell integration without any setup: how to start each shell so that it reports its folder
//! (OSC 7), its prompts, and the commands it runs with their exit status (OSC 133). The user's
//! own startup files run first and stay in charge of the prompt.
//!
//! PowerShell and fish take the script on the command line. bash and zsh only read files, so
//! theirs are written to a folder of Halo's own.
//!
//! Anything that prints could print such a report as well, a file from the internet for instance.
//! So each shell gets a key that it puts in its own, and forgets to pass on.

use std::path::{Path, PathBuf};

use crate::secret::Secret;

const PWSH: &str = include_str!("shell/halo.ps1");
const BASH: &str = include_str!("shell/halo.bash");
const ZSH: &str = include_str!("shell/halo.zsh");
const FISH: &str = include_str!("shell/halo.fish");

/// What tests type in PowerShell doesn't belong in the history of who runs them.
#[cfg(test)]
pub const NO_HISTORY: &str = "Set-PSReadLineOption -HistorySaveStyle SaveNothing";

/// What to add when starting a shell.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Setup {
    pub args: Vec<String>,
    pub env: Vec<(&'static str, String)>,
}

/// Where the script files go: beside the session file.
pub fn folder() -> Option<PathBuf> {
    Some(crate::session::default_path()?.parent()?.join("shell"))
}

/// The setup for `program`, or nothing for a shell Halo has no script for. Script files are
/// written to `folder`; without one, or if that fails, the shell starts as it always did.
/// `prompt` is one of [`crate::prompt::STYLES`]; most shells read theirs again at each prompt.
pub fn setup(program: &Path, folder: Option<&Path>, prompt: &str, key: Option<&Secret>) -> Setup {
    let name = super::pty::shell_label(&program.to_string_lossy());
    let mut out = Setup::default();
    match name.as_str() {
        "pwsh" | "powershell" => {
            out.args = ["-NoExit", "-Command", PWSH].map(String::from).into();
            #[cfg(test)]
            out.args.push(format!("\n{NO_HISTORY}"));
        }
        // `bash` in the system folder is WSL's, which can't read a Windows path.
        "bash" if !is_wsl(program) => {
            if let Some(file) = folder.and_then(|d| write(d, "halo.bash", BASH)) {
                #[cfg(target_os = "macos")]
                out.env.push(("HALO_BASH_LOGIN", "1".into()));
                out.args = vec!["--rcfile".into(), file.to_string_lossy().replace('\\', "/")];
            }
        }
        "zsh" => {
            if let Some(file) = folder.and_then(|d| write(&d.join("zsh"), ".zshenv", ZSH)) {
                let dir = file
                    .parent()
                    .unwrap_or(&file)
                    .to_string_lossy()
                    .into_owned();
                out.env.push(("ZDOTDIR", dir));
                if let Ok(own) = std::env::var("ZDOTDIR") {
                    out.env.push(("HALO_ZDOTDIR", own));
                }
            }
        }
        "fish" => out.args = vec!["--init-command".into(), FISH.into()],
        "cmd" => {
            let own = || std::env::var("PROMPT").unwrap_or_else(|_| "$P$G".into());
            let prompt = crate::prompt::cmd(prompt).unwrap_or_else(own);
            let key = key.map_or(String::new(), |k| format!("halo={};", k.text()));
            // It doesn't say when a command starts, so each prompt ends one.
            let marks = format!("$E]133;D;{key}$E\\$E]9;9;{key}$P$E\\$E]133;A;{key}$E\\");
            out.env.push(("PROMPT", marks + &prompt));
        }
        _ => {}
    }
    if let Some(folder) = folder.filter(|_| out != Setup::default() && name != "cmd") {
        out.env.push(("HALO_PROMPT", crate::prompt::base(folder)));
    }
    if let Some(key) = key.filter(|_| out != Setup::default() && name != "cmd") {
        out.env.push(("HALO_KEY", key.text().into()));
    }
    out
}

/// Whether `program` is the shell of a Linux system on Windows.
pub fn runs_linux(program: &Path) -> bool {
    let name = program.file_stem().map(|n| n.to_string_lossy());
    let name = name.unwrap_or_default().to_ascii_lowercase();
    is_wsl(program) && !matches!(name.as_str(), "pwsh" | "powershell" | "cmd")
}

/// Whether the programs that a shell starts get to see the key it signs its reports with. `cmd` can
/// only keep it in its prompt, which they are all given.
pub fn leaks_key(program: &Path) -> bool {
    super::pty::shell_label(&program.to_string_lossy()) == "cmd"
}

fn is_wsl(program: &Path) -> bool {
    let path = program.to_string_lossy().to_ascii_lowercase();
    cfg!(windows) && (path.contains("\\system32\\") || path.contains("\\windowsapps\\"))
}

/// Write a script unless it is already there. `None` when that fails.
fn write(dir: &Path, name: &str, text: &str) -> Option<PathBuf> {
    let path = dir.join(name);
    if std::fs::read(&path).is_ok_and(|old| old == text.as_bytes()) {
        return Some(path);
    }
    crate::session::write(&path, text).ok()?;
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn only_a_linux_system_may_name_its_folders() {
        let linux = |path: &str| runs_linux(Path::new(path));
        assert!(linux("C:\\Windows\\System32\\wsl.exe"));
        assert!(linux("C:\\Windows\\System32\\bash.exe"));
        assert!(linux(
            "C:\\Users\\a\\AppData\\Local\\Microsoft\\WindowsApps\\ubuntu.exe"
        ));
        assert!(!linux(
            "C:\\Users\\a\\AppData\\Local\\Microsoft\\WindowsApps\\pwsh.exe"
        ));
        assert!(!linux(
            "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"
        ));
        assert!(!linux("C:\\Windows\\System32\\cmd.exe"));
        assert!(!linux("C:\\Program Files\\Git\\bin\\bash.exe"));
    }

    #[test]
    fn each_shell_gets_its_own_setup() {
        let dir = std::env::temp_dir().join(format!("halo-shell-test-{}", std::process::id()));
        let of = |program: &str| setup(Path::new(program), Some(&dir), "own", None);
        assert_eq!(of("pwsh.exe").args[..2], ["-NoExit", "-Command"]);
        assert_eq!(of(r"C:\Program Files\Git\bin\bash.exe").args[0], "--rcfile");
        assert_eq!(
            std::fs::read_to_string(dir.join("halo.bash")).unwrap(),
            BASH
        );
        assert_eq!(of("/bin/zsh").env[0].0, "ZDOTDIR");
        assert_eq!(
            std::fs::read_to_string(dir.join("zsh/.zshenv")).unwrap(),
            ZSH
        );
        assert_eq!(of("fish").args[0], "--init-command");
        assert!(of("cmd.exe").env[0].1.contains("133;A"));
        assert!(of("cmd.exe").env.iter().all(|(k, _)| *k != "HALO_PROMPT"));
        assert_eq!(of("pwsh.exe").env[0].0, "HALO_PROMPT");
        let cmd = setup(Path::new("cmd.exe"), Some(&dir), "short", None);
        assert!(cmd.env[0].1.ends_with("❯ $E[0m"));
        assert_eq!(of("nu"), Setup::default());
        let bash = Path::new("bash");
        assert_eq!(setup(bash, None, "own", None), Setup::default());
        let key = Secret::new().unwrap();
        let with_key = |program: &str| setup(Path::new(program), Some(&dir), "own", Some(&key));
        for shell in ["pwsh", "zsh", "fish"] {
            let env = with_key(shell).env;
            assert!(env.contains(&("HALO_KEY", key.text().into())), "{shell}");
        }
        assert_eq!(with_key("cmd").env[0].1.matches(key.text()).count(), 3);
        assert_eq!(
            with_key("nu"),
            Setup::default(),
            "it would only pass the key on"
        );
        if cfg!(windows) {
            assert_eq!(of(r"C:\Windows\System32\bash.exe"), Setup::default());
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Windows splits a command line on quotes, and PowerShell reads it once more.
    #[test]
    fn the_powershell_script_survives_a_command_line() {
        assert!(!PWSH.contains('"'));
        assert!(PWSH.is_ascii());
        assert!(PWSH.len() < 6000);
    }
}
