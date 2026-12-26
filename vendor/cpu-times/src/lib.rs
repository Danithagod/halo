//! One call to Windows, apart from Halo because Halo itself forbids `unsafe`.

/// How long all processors together have been idle, and how long they have run, since the
/// computer started. Only the difference between two readings means anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Times {
    pub idle: u64,
    pub total: u64,
}

impl Times {
    /// The share of the time since `earlier` that wasn't idle, in percent.
    pub fn used_since(self, earlier: Times) -> f64 {
        let total = self.total.saturating_sub(earlier.total);
        let idle = self.idle.saturating_sub(earlier.idle).min(total);
        (total - idle) as f64 / total.max(1) as f64 * 100.0
    }
}

/// `None` where the system has no such call (all but Windows).
///
/// Windows' performance counters give the same figure, but the first reading loads every counter
/// on the computer, which takes some hundred milliseconds of a processor.
pub fn now() -> Option<Times> {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        impl FileTime {
            fn ticks(&self) -> u64 {
                u64::from(self.high) << 32 | u64::from(self.low)
            }
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetSystemTimes(
                idle: *mut FileTime,
                kernel: *mut FileTime,
                user: *mut FileTime,
            ) -> i32;
        }
        let (mut idle, mut kernel, mut user) = <(FileTime, FileTime, FileTime)>::default();
        // SAFETY: the three pointers are to live values laid out like Windows' FILETIME, which
        // the call only writes.
        let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } != 0;
        // The kernel's time includes the idle time.
        ok.then(|| Times {
            idle: idle.ticks(),
            total: kernel.ticks() + user.ticks(),
        })
    }
    #[cfg(not(windows))]
    None
}
