//! Pipes between Halo's own programs: the window, the command line and the background host.
//!
//! Whoever can use one can type into terminals, so each is closed to others. Only the user's own
//! programs may open it, and none that Windows trusts less, like a page in a browser. Its name
//! can't be guessed. And each end proves that it knows the token: the one that listens shows the
//! first half and only then gets to see the second. Windows lists the names of all pipes, so once
//! a window is gone another program could wait at the same name for a shell that still knows it.

use std::io::{self, Read as _, Write as _};
use std::time::Duration;
#[cfg(any(windows, target_os = "macos", test))]
use std::time::Instant;

#[cfg(not(unix))]
use interprocess::local_socket::{GenericNamespaced, ToNsName as _};
use interprocess::local_socket::{Listener, ListenerOptions};

pub use interprocess::local_socket::Stream;

use crate::secret::{Secret, same};

/// How long to wait for the other end to have a place free.
#[cfg(windows)]
const PATIENCE: Duration = Duration::from_secs(2);
/// How long to wait for its greeting. A computer that wakes up can be slow, and a window that gives
/// up on its host starts new shells.
const GREETING: Duration = Duration::from_secs(10);

/// Where a pipe is, and what opens it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    name: String,
    token: Secret,
}

impl Address {
    /// A new one. Its name starts with `what`.
    pub fn new(what: &str) -> io::Result<Self> {
        Ok(Self {
            name: format!("{what}-{}", Secret::new()?.halves().0),
            token: Secret::new()?,
        })
    }

    /// The address that [`Self::name`] and [`Self::token`] were written down of.
    pub fn read(name: &str, token: &str) -> Option<Self> {
        Some(Self {
            name: is_name(name).then(|| name.to_string())?,
            token: Secret::read(token)?,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn token(&self) -> &str {
        self.token.text()
    }

    pub fn listen(&self) -> io::Result<Listener> {
        #[cfg(unix)]
        {
            use interprocess::local_socket::{GenericFilePath, ToFsName as _};
            let path = socket_path(&self.name)?;
            let fs_name = path.as_path().to_fs_name::<GenericFilePath>()?;
            let options = ListenerOptions::new().name(fs_name);
            #[cfg(any(target_os = "linux", target_os = "android"))]
            let options = {
                use interprocess::os::unix::local_socket::ListenerOptionsExt;
                options.mode(0o600)
            };
            options.create_sync()
        }
        #[cfg(not(unix))]
        {
            let name = self.name.as_str().to_ns_name::<GenericNamespaced>()?;
            let options = ListenerOptions::new().name(name);
            #[cfg(windows)]
            let options = {
                use interprocess::os::windows::local_socket::ListenerOptionsExt;
                use interprocess::os::windows::security_descriptor::SecurityDescriptor;
                // The owner and nobody else, and nothing with a lower integrity level than Halo's.
                let who = if guard::is_elevated() {
                    widestring::u16cstr!("D:P(A;;GA;;;OW)S:(ML;;NWNRNX;;;HI)")
                } else {
                    widestring::u16cstr!("D:P(A;;GA;;;OW)S:(ML;;NWNRNX;;;ME)")
                };
                options.security_descriptor(SecurityDescriptor::deserialize(who)?)
            };
            options.create_sync()
        }
    }

    /// Like [`listen`](Self::listen), but on Unix reclaims a stale socket file left behind when an
    /// earlier window exited without dropping its listener. A live listener is never replaced.
    pub fn take_over(&self) -> io::Result<Listener> {
        #[cfg(unix)]
        match self.listen() {
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
                if matches!(open(&self.name), Err(ref err) if err.kind() == io::ErrorKind::ConnectionRefused)
                {
                    let _ = std::fs::remove_file(socket_path(&self.name)?);
                    self.listen()
                } else {
                    Err(e)
                }
            }
            other => other,
        }
        #[cfg(not(unix))]
        self.listen()
    }

    /// The accept thread can still be blocked when the process exits, so its
    /// listener's destructor won't get a chance to unlink the socket.
    #[cfg(target_os = "macos")]
    pub fn unlink_listener(&self) {
        use std::os::unix::fs::FileTypeExt as _;
        if let Ok(path) = socket_path(&self.name)
            && path
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_socket())
        {
            let _ = std::fs::remove_file(path);
        }
    }

    /// The first thing to say to whoever connects.
    pub fn greet(&self, mut stream: &Stream) -> io::Result<()> {
        stream.write_all(self.token.halves().0.as_bytes())
    }

    /// Whether `word` is what [`Self::connect`] gave to someone who knows the token.
    pub fn admits(&self, word: &str) -> bool {
        same(self.token.halves().1.as_bytes(), word.as_bytes())
    }

    /// Connect, and make sure that it is Halo that answers. Returns the word to get in with.
    pub fn connect(&self) -> io::Result<(Stream, &str)> {
        self.connect_within(GREETING)
    }

    fn connect_within(&self, patience: Duration) -> io::Result<(Stream, &str)> {
        let stream = open(&self.name)?;
        let (theirs, ours) = self.token.halves();
        let mut greeting = vec![0; theirs.len()];
        read_soon(&stream, &mut greeting, patience)?;
        if !same(theirs.as_bytes(), &greeting) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "that isn't Halo",
            ));
        }
        Ok((stream, ours))
    }
}

/// Fill `out` with what `stream` says first. Halo says it at once. Something else at the same name
/// could say nothing, and whoever asks would wait for ever.
fn read_soon(mut stream: &Stream, out: &mut [u8], patience: Duration) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle as _;
        let Stream::NamedPipe(pipe) = stream;
        let began = Instant::now();
        while guard::waiting(pipe.as_handle())? < out.len() {
            if began.elapsed() >= patience {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        stream.read_exact(out)
    }
    #[cfg(target_os = "macos")]
    {
        use interprocess::local_socket::traits::Stream as _;
        // Darwin rejects SO_RCVTIMEO once the peer closes, even if its whole greeting
        // is waiting in the socket. Nonblocking reads can still drain those bytes.
        stream.set_nonblocking(true)?;
        let began = Instant::now();
        let mut left = out;
        while !left.is_empty() {
            match stream.read(left) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => left = &mut left[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if began.elapsed() >= patience {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => return Err(e),
            }
        }
        stream.set_nonblocking(false)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        use interprocess::local_socket::traits::Stream as _;
        stream.set_recv_timeout(Some(patience))?;
        let read = stream.read_exact(out).map_err(|e| {
            if e.kind() == io::ErrorKind::WouldBlock {
                io::Error::new(io::ErrorKind::TimedOut, e)
            } else {
                e
            }
        });
        let clear = stream.set_recv_timeout(None);
        read.and(clear)
    }
}

/// Whether this could name a pipe of Halo's, and leads nowhere else.
fn is_name(name: &str) -> bool {
    (1..=100).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Open the pipe `name` without knowing who listens there.
pub fn open(name: &str) -> io::Result<Stream> {
    if !is_name(name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        /// The pipe library needs it.
        const OVERLAPPED: u32 = 0x4000_0000;
        /// Whoever listens may see who this is, and not act in their name.
        const IDENTIFICATION: u32 = 0x1_0000;
        /// Someone else is being let in.
        const BUSY: i32 = 231;
        let began = Instant::now();
        loop {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(OVERLAPPED)
                .security_qos_flags(IDENTIFICATION)
                .open(format!(r"\\.\pipe\{name}"));
            match file {
                Ok(file) => {
                    let handle = std::os::windows::io::OwnedHandle::from(file);
                    use interprocess::os::windows::named_pipe::local_socket::Stream as Pipe;
                    let pipe =
                        Pipe::try_from(handle).map_err(|e| io::Error::other(e.to_string()))?;
                    // Nothing was written yet. Otherwise the library would close it on a thread
                    // of its own, one pipe after another, each waiting for its other end.
                    pipe.inner().assume_flushed();
                    return Ok(pipe.into());
                }
                Err(e) if e.raw_os_error() == Some(BUSY) && began.elapsed() < PATIENCE => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(e) => return Err(e),
            }
        }
    }
    #[cfg(unix)]
    {
        use interprocess::local_socket::{GenericFilePath, ToFsName as _, traits::Stream as _};
        #[cfg(target_os = "macos")]
        if let Some(dir) = window_socket_dir(name) {
            let path = dir.join(format!("{name}.sock"));
            return Stream::connect(path.as_path().to_fs_name::<GenericFilePath>()?);
        }
        let path = socket_path(name)?;
        Stream::connect(path.as_path().to_fs_name::<GenericFilePath>()?)
    }
    #[cfg(not(any(windows, unix)))]
    {
        use interprocess::local_socket::traits::Stream as _;
        Stream::connect(name.to_ns_name::<GenericNamespaced>()?)
    }
}

/// Only the in-pane CLI uses the window's directory. Never create or change
/// permissions on a directory passed through the pane environment.
#[cfg(target_os = "macos")]
fn window_socket_dir(name: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt as _;
    if std::env::var("HALO_PIPE").ok()? != name {
        return None;
    }
    let dir = std::path::PathBuf::from(std::env::var_os("HALO_PIPE_DIR")?);
    let meta = dir.symlink_metadata().ok()?;
    (dir.is_absolute() && meta.is_dir() && meta.uid() == guard::uid() && meta.mode() & 0o077 == 0)
        .then_some(dir)
}

/// Private per-user directory for Unix domain sockets (`0700`, owned by the current user).
#[cfg(unix)]
pub(crate) fn socket_dir() -> io::Result<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt as _;

    // Keep the directory short enough that `<dir>/halo-host-<32 hex>.sock` fits in `sun_path`.
    const MAX_DIR_LEN: usize = 52;

    let mut candidates = Vec::new();
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        let dir = std::path::PathBuf::from(runtime).join("halo");
        if dir.is_absolute() && (!cfg!(target_os = "macos") || dir.as_os_str().len() <= MAX_DIR_LEN)
        {
            candidates.push(dir);
        }
    }
    if let Some(state_dir) = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| std::path::PathBuf::from(h).join(".local").join("state"))
        })
        .map(|d| d.join("halo").join("run"))
        .filter(|d| d.is_absolute() && d.as_os_str().len() <= MAX_DIR_LEN)
    {
        candidates.push(state_dir);
    }
    let tmp = std::env::temp_dir().join(format!("halo-{}", guard::uid()));
    if tmp.as_os_str().len() <= MAX_DIR_LEN {
        candidates.push(tmp);
    }
    candidates.push(std::path::PathBuf::from(format!(
        "/tmp/halo-{}",
        guard::uid()
    )));

    let mut last_err = None;
    for dir in candidates {
        let ready = (|| -> io::Result<std::path::PathBuf> {
            use std::os::unix::fs::DirBuilderExt as _;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)?;
            let meta = std::fs::symlink_metadata(&dir)?;
            if !meta.is_dir() || meta.uid() != guard::uid() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "socket directory is not owned by this user",
                ));
            }
            if meta.mode() & 0o077 != 0 {
                guard::make_private(&dir)?;
            }
            Ok(dir)
        })();
        match ready {
            Ok(dir) => return Ok(dir),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::other("no usable socket directory")))
}

#[cfg(unix)]
fn socket_path(name: &str) -> io::Result<std::path::PathBuf> {
    Ok(socket_dir()?.join(format!("{name}.sock")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use interprocess::local_socket::traits::Listener as _;

    #[test]
    fn each_end_proves_that_it_knows_the_token() {
        let address = Address::new("halo-test").unwrap();
        assert_eq!(
            Address::read(address.name(), address.token()),
            Some(address.clone())
        );
        let door = address.listen().unwrap();
        // The same name can't be taken a second time.
        assert!(address.listen().is_err());

        std::thread::scope(|s| {
            s.spawn(|| address.greet(&door.accept().unwrap()));
            let (_stream, word) = address.connect().unwrap();
            assert!(address.admits(word));
            assert!(!address.admits(address.token.halves().0) && !address.admits(""));
        });

        // Another program at the same name learns nothing: it is sent nothing at all.
        let fake = Address {
            name: address.name.clone(),
            token: Secret::new().unwrap(),
        };
        std::thread::scope(|s| {
            let heard = s.spawn(|| {
                let stream = door.accept().unwrap();
                fake.greet(&stream).unwrap();
                let mut heard = Vec::new();
                let _ = (&stream).read_to_end(&mut heard);
                heard
            });
            let problem = address.connect().unwrap_err();
            assert_eq!(problem.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(heard.join().unwrap(), b"");
        });
    }

    #[test]
    fn a_silent_pipe_does_not_hold_anything_up() {
        let address = Address::new("halo-silent").unwrap();
        let door = address.listen().unwrap();
        let began = Instant::now();
        std::thread::scope(|s| {
            let short = Duration::from_millis(300);
            let held = s.spawn(|| door.accept().unwrap());
            let problem = address.connect_within(short).unwrap_err();
            assert_eq!(problem.kind(), io::ErrorKind::TimedOut);
            held.join().unwrap();
            // Half a greeting is none.
            s.spawn(|| (&door.accept().unwrap()).write_all(b"abc"));
            assert!(address.connect_within(short).is_err());
        });
        assert!(began.elapsed() < GREETING);
    }

    #[test]
    fn a_name_leads_only_to_a_pipe_here() {
        let token = "a".repeat(64);
        for name in [
            "",
            r"..\x",
            "a/b",
            r"\\server\pipe\x",
            "a b",
            &"x".repeat(101),
        ] {
            assert_eq!(Address::read(name, &token), None, "{name}");
            assert!(open(name).is_err(), "{name}");
        }
    }
}
