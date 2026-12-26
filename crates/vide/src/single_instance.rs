//! One vide window per user session: later launches hand their files to the running instance.
//!
//! Which process is the primary instance is decided by a lock, never by whether a socket
//! connects: Explorer's multi-select "Open" and Finder can start several processes at once.
//! - Unix: `flock` on `vide.lock` next to the socket. The lock dies with the process, so a
//!   crash never leaves a stale owner, and only the lock holder ever deletes the socket file.
//! - Windows: a named mutex in the session's `Local\` namespace, and a pipe whose name carries
//!   the session id and user name, created with `FILE_FLAG_FIRST_PIPE_INSTANCE` so no other
//!   process can own it first.
//!
//! The primary binds its socket or pipe in `startup`, before the window exists; secondary
//! launches that arrive meanwhile wait in the listen backlog (or retry the pipe).

use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long a secondary launch keeps trying to reach a primary that holds the lock but hasn't
/// started listening yet.
const FORWARD_PATIENCE: Duration = Duration::from_secs(3);

/// Newline-separated absolute paths, the wire format shared by every platform.
fn encode_paths(paths: &[PathBuf]) -> String {
    let mut payload = String::new();
    for p in paths {
        let abs = if p.is_absolute() {
            p.clone()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(p))
                .unwrap_or_else(|_| p.clone())
        };
        payload.push_str(&abs.to_string_lossy());
        payload.push('\n');
    }
    if payload.is_empty() {
        payload.push('\n');
    }
    payload
}

fn decode_paths(data: &[u8]) -> Option<Vec<PathBuf>> {
    let text = std::str::from_utf8(data).ok()?;
    Some(
        text.lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect(),
    )
}

/// What `startup` decided.
pub enum Startup {
    /// The files went to the running instance; this process should exit.
    Forwarded,
    /// This process is the primary instance (or runs on its own when the primary can't be
    /// reached). Call `Listener::start` once the event loop exists.
    Primary(Listener),
}

/// The primary's endpoint, bound but not yet served.
pub struct Listener {
    #[cfg(unix)]
    socket: Option<(std::os::unix::net::UnixListener, PathBuf)>,
    /// Held for the life of the process; closing it releases the lock.
    #[cfg(unix)]
    _lock: Option<std::fs::File>,
    #[cfg(windows)]
    pipe: Option<windows_impl::Pipe>,
}

impl Listener {
    fn standalone() -> Self {
        Self {
            #[cfg(unix)]
            socket: None,
            #[cfg(unix)]
            _lock: None,
            #[cfg(windows)]
            pipe: None,
        }
    }

    /// Serve file-open requests from later launches on a background thread.
    pub fn start<F>(self, on_open: F) -> Listening
    where
        F: Fn(Vec<PathBuf>) + Send + 'static,
    {
        #[cfg(unix)]
        {
            use std::io::Read;
            // Keep the lock alive for the whole process.
            std::mem::forget(self._lock);
            let Some((listener, path)) = self.socket else {
                return Listening { socket: None };
            };
            let _ = std::thread::Builder::new()
                .name("vide-single-instance".into())
                .spawn(move || {
                    for stream in listener.incoming() {
                        let Ok(stream) = stream else { continue };
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut data = Vec::new();
                        let _ = stream.take(512 * 1024).read_to_end(&mut data);
                        if let Some(paths) = decode_paths(&data) {
                            on_open(paths);
                        }
                    }
                });
            Listening { socket: Some(path) }
        }
        #[cfg(windows)]
        Listening {
            server: self
                .pipe
                .and_then(|pipe| windows_impl::serve(pipe, on_open)),
        }
    }
}

/// The primary's endpoint while it is served.
pub struct Listening {
    #[cfg(unix)]
    socket: Option<PathBuf>,
    #[cfg(windows)]
    server: Option<windows_impl::Server>,
}

impl Listening {
    /// Take no more files, as this process is about to exit. Launches from now on wait for that
    /// and the first of them is the next primary instance.
    pub fn stop(&mut self) {
        #[cfg(unix)]
        if let Some(path) = self.socket.take() {
            let _ = std::fs::remove_file(path);
        }
        #[cfg(windows)]
        if let Some(server) = self.server.take() {
            server.stop();
        }
    }
}

/// Become the primary instance, or forward `paths` to the one already running.
pub fn startup(paths: &[PathBuf]) -> Startup {
    #[cfg(unix)]
    {
        unix_impl::startup(paths)
    }
    #[cfg(windows)]
    {
        windows_impl::startup(paths)
    }
}

#[cfg(unix)]
mod unix_impl {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};

    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
        fn getuid() -> u32;
    }
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;

    /// Per-user directory: `$XDG_RUNTIME_DIR` on Linux, `$TMPDIR` on macOS (both private to
    /// the user), else a private `/tmp/vide-<uid>` directory.
    fn runtime_dir() -> PathBuf {
        let dir = if cfg!(target_os = "macos") {
            std::env::var_os("TMPDIR")
        } else {
            std::env::var_os("XDG_RUNTIME_DIR")
        };
        match dir {
            Some(d) if !d.is_empty() => PathBuf::from(d),
            _ => {
                // SAFETY: getuid never fails.
                let uid = unsafe { getuid() };
                let dir = PathBuf::from(format!("/tmp/vide-{uid}"));
                let _ = std::fs::create_dir(&dir);
                let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
                dir
            }
        }
    }

    fn try_lock(path: &std::path::Path) -> std::io::Result<Option<File>> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        // SAFETY: flock on a descriptor we own.
        if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } == 0 {
            Ok(Some(file))
        } else {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::WouldBlock {
                Ok(None)
            } else {
                Err(err)
            }
        }
    }

    pub(super) fn send(socket: &std::path::Path, payload: &[u8]) -> bool {
        match UnixStream::connect(socket) {
            Ok(mut stream) => {
                let ok = stream.write_all(payload).is_ok();
                let _ = stream.flush();
                ok
            }
            Err(_) => false,
        }
    }

    pub fn startup(paths: &[PathBuf]) -> Startup {
        startup_in(&runtime_dir(), paths)
    }

    pub fn startup_in(dir: &std::path::Path, paths: &[PathBuf]) -> Startup {
        let socket = dir.join("vide.sock");
        let lock_path = dir.join("vide.lock");
        let payload = encode_paths(paths);
        let deadline = Instant::now() + FORWARD_PATIENCE;
        let lock = loop {
            match try_lock(&lock_path) {
                Ok(Some(lock)) => break lock,
                // Another process is the primary: hand it the files. If it is still starting
                // (or shutting down) keep trying; once it exits the lock becomes ours.
                Ok(None) => {
                    if send(&socket, payload.as_bytes()) {
                        return Startup::Forwarded;
                    }
                    if Instant::now() >= deadline {
                        tracing::warn!(
                            "running vide instance did not answer; opening a separate window"
                        );
                        return Startup::Primary(Listener::standalone());
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(e) => {
                    tracing::warn!("single-instance lock unavailable ({e}); running on its own");
                    return Startup::Primary(Listener::standalone());
                }
            }
        };
        // We hold the lock, so any socket file is left over from a process that died.
        let _ = std::fs::remove_file(&socket);
        let listener = match UnixListener::bind(&socket) {
            Ok(l) => Some((l, socket)),
            Err(e) => {
                tracing::warn!("single-instance socket: {e}");
                None
            }
        };
        Startup::Primary(Listener {
            socket: listener,
            _lock: Some(lock),
        })
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, GetLastError,
        HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND, ReadFile,
    };
    use windows_sys::Win32::System::IO::CancelSynchronousIo;
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
        WaitNamedPipeW,
    };
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
    use windows_sys::Win32::System::WindowsProgramming::GetUserNameW;

    /// A pipe instance handle, moved to the listener thread.
    pub struct Pipe {
        handle: isize,
        name: Vec<u16>,
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// `<session id>-<user name>`, with characters that aren't allowed in object names replaced.
    fn scope() -> String {
        let mut session = 0u32;
        // SAFETY: plain out-parameter call.
        unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
        let mut buf = [0u16; 257];
        let mut len = buf.len() as u32;
        // SAFETY: buffer and length describe the same array.
        let user = if unsafe { GetUserNameW(buf.as_mut_ptr(), &mut len) } != 0 && len > 1 {
            String::from_utf16_lossy(&buf[..len as usize - 1])
        } else {
            std::env::var("USERNAME").unwrap_or_default()
        };
        let user: String = user
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        format!("{session}-{user}")
    }

    fn create_instance(name: &[u16], first: bool) -> HANDLE {
        let flags = PIPE_ACCESS_INBOUND
            | if first {
                FILE_FLAG_FIRST_PIPE_INSTANCE
            } else {
                0
            };
        // SAFETY: valid NUL-terminated name; default security (owner and SYSTEM only).
        unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                flags,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                0,
                16 * 1024,
                0,
                std::ptr::null(),
            )
        }
    }

    pub(super) fn send(pipe_name: &str, payload: &[u8]) -> bool {
        use std::fs::OpenOptions;
        use std::io::Write;
        match OpenOptions::new().write(true).open(pipe_name) {
            Ok(mut pipe) => {
                let ok = pipe.write_all(payload).is_ok();
                let _ = pipe.flush();
                ok
            }
            Err(e) => {
                // ERROR_PIPE_BUSY (231): every instance is serving another launch.
                if e.raw_os_error() == Some(231) {
                    // SAFETY: valid NUL-terminated name.
                    unsafe { WaitNamedPipeW(wide(pipe_name).as_ptr(), 200) };
                }
                false
            }
        }
    }

    pub fn startup(paths: &[PathBuf]) -> Startup {
        startup_scoped(&scope(), paths)
    }

    /// `startup` with an explicit name scope (tests use their own, away from a running vide).
    pub(super) fn startup_scoped(scope: &str, paths: &[PathBuf]) -> Startup {
        let mutex_name = wide(&format!("Local\\vide-single-instance-{scope}"));
        let pipe_name = format!(r"\\.\pipe\vide-single-instance-{scope}");
        let payload = encode_paths(paths);
        let deadline = Instant::now() + FORWARD_PATIENCE;
        loop {
            // SAFETY: valid NUL-terminated name. The handle is kept for the life of the process
            // on purpose: the mutex existing is what marks the primary instance.
            let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr()) };
            let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if mutex.is_null() {
                tracing::warn!("single-instance mutex unavailable; running on its own");
                return Startup::Primary(Listener::standalone());
            }
            if !already {
                break;
            }
            // SAFETY: our own handle to the existing mutex; the primary keeps it alive.
            unsafe { CloseHandle(mutex) };
            // Another process is the primary: hand it the files. If it is still starting (or
            // shutting down) keep trying; once it exits the mutex becomes ours.
            if send(&pipe_name, payload.as_bytes()) {
                return Startup::Forwarded;
            }
            if Instant::now() >= deadline {
                tracing::warn!("running vide instance did not answer; opening a separate window");
                return Startup::Primary(Listener::standalone());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let name = wide(&pipe_name);
        let first = create_instance(&name, true);
        if first == INVALID_HANDLE_VALUE {
            tracing::warn!("single-instance pipe is owned by another process; not listening");
            return Startup::Primary(Listener::standalone());
        }
        Startup::Primary(Listener {
            pipe: Some(Pipe {
                handle: first as isize,
                name,
            }),
        })
    }

    /// The thread that serves the pipe.
    pub struct Server {
        closing: Arc<AtomicBool>,
        thread: JoinHandle<()>,
    }

    impl Server {
        pub fn stop(self) {
            self.closing.store(true, Ordering::Release);
            let deadline = Instant::now() + Duration::from_millis(100);
            while !self.thread.is_finished() && Instant::now() < deadline {
                // It waits in one of the calls below, or is about to.
                // SAFETY: the handle of a thread that `self.thread` keeps open.
                unsafe { CancelSynchronousIo(self.thread.as_raw_handle() as HANDLE) };
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    pub fn serve<F>(pipe: Pipe, on_open: F) -> Option<Server>
    where
        F: Fn(Vec<PathBuf>) + Send + 'static,
    {
        let closing = Arc::new(AtomicBool::new(false));
        let closed = closing.clone();
        let thread = std::thread::Builder::new()
            .name("vide-single-instance".into())
            .spawn(move || {
                let mut handle = pipe.handle as HANDLE;
                loop {
                    // SAFETY: a pipe instance we created; blocking connect on this thread.
                    // A launch that connected before we got here reports PIPE_CONNECTED, or
                    // NO_DATA if it already wrote and exited (the usual case: listening starts
                    // only once the window exists). Its bytes are still queued: read them.
                    let connected = unsafe {
                        ConnectNamedPipe(handle, std::ptr::null_mut()) != 0
                            || matches!(GetLastError(), ERROR_PIPE_CONNECTED | ERROR_NO_DATA)
                    };
                    if connected {
                        let mut data = Vec::new();
                        let mut chunk = [0u8; 4096];
                        loop {
                            let mut read: u32 = 0;
                            // SAFETY: buffer pointer and length match.
                            let ok = unsafe {
                                ReadFile(
                                    handle,
                                    chunk.as_mut_ptr(),
                                    chunk.len() as u32,
                                    &mut read,
                                    std::ptr::null_mut(),
                                )
                            };
                            if ok == 0 || read == 0 || data.len() > 512 * 1024 {
                                break;
                            }
                            data.extend_from_slice(&chunk[..read as usize]);
                        }
                        if let Some(paths) = decode_paths(&data) {
                            on_open(paths);
                        }
                        // SAFETY: our instance.
                        unsafe { DisconnectNamedPipe(handle) };
                    }
                    // SAFETY: our instance; a fresh one replaces it (the first instance flag
                    // is only needed once, to claim the name).
                    unsafe { CloseHandle(handle) };
                    if closed.load(Ordering::Acquire) {
                        return;
                    }
                    loop {
                        handle = create_instance(&pipe.name, false);
                        if handle != INVALID_HANDLE_VALUE {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(250));
                    }
                }
            })
            .ok()?;
        Some(Server { closing, thread })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_round_trip() {
        // Absolute on the platform under test (`/a` is drive-relative on Windows).
        let root = if cfg!(windows) { r"C:\" } else { "/" };
        let paths = vec![
            PathBuf::from(format!("{root}a b{}c.mp4", std::path::MAIN_SEPARATOR)),
            PathBuf::from(format!("{root}é.mkv")),
        ];
        let decoded = decode_paths(encode_paths(&paths).as_bytes()).unwrap();
        assert_eq!(decoded, paths);
        assert!(
            decode_paths(encode_paths(&[]).as_bytes())
                .unwrap()
                .is_empty()
        );
    }

    /// Several launches at once: exactly one becomes primary and receives every other file.
    #[cfg(unix)]
    #[test]
    fn simultaneous_launches_elect_one_primary() {
        let dir = std::env::temp_dir().join(format!("vide-si-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let results: Vec<_> = (0..6)
            .map(|i| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    let path = PathBuf::from(format!("/clip{i}.mp4"));
                    (i, unix_impl::startup_in(&dir, &[path]))
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect();
        // Every thread returned; the forwarded ones connected to the bound (not yet served)
        // socket's backlog. Serve it now.
        let mut primaries = 0;
        let mut listening = None;
        for (i, r) in results {
            if let Startup::Primary(listener) = r {
                primaries += 1;
                assert!(
                    listener.socket.is_some(),
                    "launch {i} became primary without a socket"
                );
                let tx = tx.clone();
                listening = Some(listener.start(move |paths| {
                    let _ = tx.send(paths);
                }));
            }
        }
        assert_eq!(primaries, 1);
        let mut got: Vec<PathBuf> = (0..5)
            .flat_map(|_| rx.recv_timeout(Duration::from_secs(5)).unwrap())
            .collect();
        got.sort();
        assert_eq!(got.len(), 5);
        // A primary about to exit takes no more files.
        listening.unwrap().stop();
        assert!(!unix_impl::send(&dir.join("vide.sock"), b"/late.mp4\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Windows: several launches at once elect one primary, which receives every other file.
    /// Uses its own mutex/pipe scope, so it never talks to a vide that is actually running.
    #[cfg(windows)]
    #[test]
    fn simultaneous_launches_elect_one_primary_windows() {
        let scope = format!("test-{}", std::process::id());
        let (tx, rx) = std::sync::mpsc::channel();
        let mut primaries: Vec<Listening> = (0..6)
            .map(|i| {
                let scope = scope.clone();
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let path = PathBuf::from(format!(r"C:\clip{i}.mp4"));
                    match windows_impl::startup_scoped(&scope, &[path]) {
                        Startup::Primary(listener) => {
                            assert!(
                                listener.pipe.is_some(),
                                "launch {i}: primary without a pipe"
                            );
                            // Serve right away: forwarders are waiting on the pipe.
                            Some(listener.start(move |paths| {
                                let _ = tx.send(paths);
                            }))
                        }
                        Startup::Forwarded => None,
                    }
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .filter_map(|h| h.join().unwrap())
            .collect();
        assert_eq!(primaries.len(), 1);
        let mut got: Vec<PathBuf> = (0..5)
            .flat_map(|_| rx.recv_timeout(Duration::from_secs(5)).unwrap())
            .collect();
        got.sort();
        assert_eq!(got.len(), 5);
        // A primary about to exit takes no more files.
        primaries[0].stop();
        let pipe = format!(r"\\.\pipe\vide-single-instance-{scope}");
        assert!(!windows_impl::send(&pipe, b"C:\\late.mp4\n"));
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
    }
}
