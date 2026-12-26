//! One call to Windows, apart from Halo because Halo itself forbids `unsafe`.

/// Have the programs this one starts react to Ctrl+C.
///
/// On Windows, a program can be told to ignore Ctrl+C, and everything it starts then does too.
/// Tools that start Halo in a process group of its own (editors, task runners) do that without
/// meaning to, and no shell in Halo could stop a command.
pub fn enable() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetConsoleCtrlHandler(handler: *const core::ffi::c_void, add: i32) -> i32;
        }
        // SAFETY: documented use: no handler and FALSE restores normal handling of Ctrl+C. It
        // takes no memory of ours and can be called at any time.
        unsafe { SetConsoleCtrlHandler(core::ptr::null(), 0) };
    }
}
