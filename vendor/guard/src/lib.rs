//! Calls to the system that keep others out, apart from Halo because Halo itself forbids
//! `unsafe`.

use std::path::Path;

/// Load libraries that are asked for by name only from Windows' own folder.
///
/// Without this, Windows also looks in the program's folder, in the folder it was started from and
/// in every folder on `PATH`, and runs whatever has the right name there. `false` when that could
/// not be arranged.
pub fn only_system_libraries() -> bool {
    #[cfg(windows)]
    {
        const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;
        // SAFETY: documented for Windows 8 and later; takes no memory of ours, and may be called
        // at any time. It applies to libraries loaded from then on.
        unsafe { win::SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) != 0 }
    }
    #[cfg(not(windows))]
    true
}

/// Whether this runs with more rights than the user's other programs, by "Run as administrator".
/// Not for an account that always has them: there is nothing to tell apart then.
pub fn is_elevated() -> bool {
    #[cfg(windows)]
    {
        const TOKEN_ELEVATION_TYPE: i32 = 18;
        const FULL: u32 = 2;
        win::token(TOKEN_ELEVATION_TYPE)
            .and_then(|t| t.first().copied())
            .is_some_and(|kind| kind as u32 == FULL)
    }
    #[cfg(not(windows))]
    false
}

/// Close the console window that Windows opened for this program alone.
///
/// Halo is a console program, for `halo ls`. Windows before 11 24H2 opens a console for one that is
/// started from the Start menu. A console with a shell in it stays.
#[cfg(windows)]
pub fn leave_empty_console() {
    let mut programs = [0; 2];
    // SAFETY: the list is ours, and as long as we say. It is only written to.
    let count = unsafe { win::GetConsoleProcessList(programs.as_mut_ptr(), 2) };
    if count == 1 {
        // SAFETY: takes nothing of ours. What was printed to the console has nowhere to go from
        // here on, as when Halo is started without one.
        unsafe { win::FreeConsole() };
    }
}

/// How many bytes have arrived in a pipe and wait to be read. An error once the other end is gone.
#[cfg(windows)]
pub fn waiting(pipe: std::os::windows::io::BorrowedHandle<'_>) -> std::io::Result<usize> {
    win::waiting(pipe)
}

/// Bytes that nobody can guess, from the system's own source of them.
pub fn random() -> std::io::Result<[u8; 32]> {
    let mut out = [0; 32];
    #[cfg(windows)]
    win::random(&mut out)?;
    #[cfg(not(windows))]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")?.read_exact(&mut out)?;
    }
    Ok(out)
}

/// The effective user ID of this process.
#[cfg(unix)]
pub fn uid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: `geteuid` takes no arguments and always succeeds.
    unsafe { geteuid() }
}

/// Let only the user, administrators and Windows itself into `folder` and what is in it, whatever
/// the folder around it allows.
pub fn make_private(folder: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    return win::make_private(folder);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(any(windows, unix)))]
    Ok(())
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::io::{Error, Result};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, BorrowedHandle};
    use std::path::Path;
    use std::ptr::{null, null_mut};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn SetDefaultDllDirectories(flags: u32) -> i32;
        pub fn GetConsoleProcessList(programs: *mut u32, size: u32) -> u32;
        pub fn FreeConsole() -> i32;
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
        fn PeekNamedPipe(
            pipe: *mut c_void,
            out: *mut c_void,
            size: u32,
            read: *mut u32,
            waiting: *mut u32,
            left: *mut u32,
        ) -> i32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
        fn GetTokenInformation(
            token: *mut c_void,
            class: i32,
            out: *mut c_void,
            size: u32,
            needed: *mut u32,
        ) -> i32;
        fn ConvertSidToStringSidW(sid: *const c_void, out: *mut *mut u16) -> i32;
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text: *const u16,
            revision: u32,
            out: *mut *mut c_void,
            size: *mut u32,
        ) -> i32;
        fn GetSecurityDescriptorDacl(
            descriptor: *const c_void,
            present: *mut i32,
            dacl: *mut *mut c_void,
            defaulted: *mut i32,
        ) -> i32;
        fn SetNamedSecurityInfoW(
            name: *const u16,
            kind: i32,
            what: u32,
            owner: *const c_void,
            group: *const c_void,
            dacl: *const c_void,
            sacl: *const c_void,
        ) -> u32;
    }

    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(source: *mut c_void, out: *mut u8, size: u32, flags: u32) -> i32;
    }

    pub fn waiting(pipe: BorrowedHandle<'_>) -> Result<usize> {
        let mut bytes = 0;
        // SAFETY: the handle is open for as long as it is borrowed. No buffer is given, so
        // nothing is copied, and `bytes` is ours to write to.
        let done = unsafe {
            PeekNamedPipe(
                pipe.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut bytes,
                null_mut(),
            )
        };
        match done {
            0 => Err(Error::last_os_error()),
            _ => Ok(bytes as usize),
        }
    }

    pub fn random(out: &mut [u8; 32]) -> Result<()> {
        const USE_SYSTEM_PREFERRED_RNG: u32 = 2;
        let size = out.len() as u32;
        // SAFETY: `out` is `size` bytes long, and no source is given with this flag.
        match unsafe {
            BCryptGenRandom(null_mut(), out.as_mut_ptr(), size, USE_SYSTEM_PREFERRED_RNG)
        } {
            0 => Ok(()),
            code => Err(Error::other(format!("no random numbers ({code:#x})"))),
        }
    }

    /// What Windows says about this process's rights, in `u64`s so that it is aligned for
    /// anything in it.
    pub fn token(class: i32) -> Option<Vec<u64>> {
        const TOKEN_QUERY: u32 = 8;
        let mut token = null_mut();
        // SAFETY: the handle of the process needs no closing, and `token` is ours to write to.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        // Enough for any user's identifier (68 bytes and its header).
        let mut out = vec![0u64; 32];
        let mut needed = 0;
        let size = size_of_val(out.as_slice()) as u32;
        // SAFETY: `out` is `size` bytes long, and the token is open until the call below.
        let done = unsafe {
            GetTokenInformation(token, class, out.as_mut_ptr().cast(), size, &mut needed)
        };
        // SAFETY: opened above, and not used after this.
        unsafe { CloseHandle(token) };
        (done != 0).then_some(out)
    }

    /// The user this runs as, as `S-1-5-…`.
    fn user() -> Option<String> {
        const TOKEN_USER: i32 = 1;
        let user = token(TOKEN_USER)?;
        let mut text: *mut u16 = null_mut();
        // SAFETY: a TOKEN_USER starts with a pointer to the identifier, which is in `user` too
        // and so lives long enough.
        let done = unsafe {
            let sid = *user.as_ptr().cast::<*const c_void>();
            ConvertSidToStringSidW(sid, &mut text)
        };
        if done == 0 || text.is_null() {
            return None;
        }
        // SAFETY: Windows made this text and ended it with a zero. It is freed once, after that.
        unsafe {
            let len = (0..256).take_while(|i| *text.add(*i) != 0).count();
            let out = String::from_utf16(std::slice::from_raw_parts(text, len)).ok();
            LocalFree(text.cast());
            out
        }
    }

    fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain([0]).collect()
    }

    pub fn make_private(folder: &Path) -> Result<()> {
        const SE_FILE_OBJECT: i32 = 1;
        const DACL: u32 = 0x4;
        const PROTECTED_DACL: u32 = 0x8000_0000;
        let user = user().ok_or_else(Error::last_os_error)?;
        // Protected, so that nothing is inherited; and passed on to what is in the folder. Full
        // access for Windows, for administrators and for the user.
        let rules = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{user})");
        let (rules, name) = (wide(rules), wide(folder));
        let mut descriptor = null_mut();
        // SAFETY: the text ends with a zero, and `descriptor` is ours to write to.
        let made = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rules.as_ptr(),
                1,
                &mut descriptor,
                null_mut(),
            )
        };
        if made == 0 {
            return Err(Error::last_os_error());
        }
        let (mut present, mut defaulted, mut dacl) = (0, 0, null_mut());
        // SAFETY: the descriptor was made above and is freed below. The list is a part of it, and
        // used only before that.
        unsafe {
            let found =
                GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted);
            // Without a list everyone would be let in.
            let done = if found == 0 || present == 0 || dacl.is_null() {
                Err(Error::other("Windows made no list of who is let in"))
            } else {
                match SetNamedSecurityInfoW(
                    name.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL | PROTECTED_DACL,
                    null(),
                    null(),
                    dacl,
                    null(),
                ) {
                    0 => Ok(()),
                    code => Err(Error::from_raw_os_error(code as i32)),
                }
            };
            LocalFree(descriptor);
            done
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn the_user_has_a_name() {
            assert!(super::user().unwrap().starts_with("S-1-5-"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_folder_can_still_be_used() {
        let dir = std::env::temp_dir().join(format!("halo-private-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("before"), "a").unwrap();
        make_private(&dir).unwrap();
        make_private(&dir).unwrap();
        std::fs::write(dir.join("after"), "b").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("before")).unwrap(), "a");
        #[cfg(windows)]
        {
            let out = std::process::Command::new("icacls")
                .arg(&dir)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            // The user, administrators and Windows: nobody else, and nothing inherited.
            assert_eq!(text.matches("(F)").count(), 3, "{text}");
            assert!(!text.contains("(I)"), "{text}");
            let file = dir.join("before");
            let out = std::process::Command::new("icacls")
                .arg(file)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            assert_eq!(text.matches("(I)(F)").count(), 3, "{text}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(make_private(&dir).is_err());
    }

    #[test]
    fn random_bytes_differ() {
        let (a, b) = (random().unwrap(), random().unwrap());
        assert!(a != b && a.iter().any(|x| *x != a[0]));
    }

    #[test]
    fn libraries_by_name_come_only_from_windows() {
        assert!(only_system_libraries());
        // This says what is true here, whatever that is.
        let _ = is_elevated();
    }
}
