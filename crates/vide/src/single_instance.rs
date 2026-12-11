use std::path::PathBuf;

#[cfg(windows)]
const PIPE_NAME: &str = r"\\.\pipe\vide_single_instance_v1";

/// Newline-separated absolute paths, the wire format shared by every platform.
#[cfg_attr(windows, allow(dead_code))]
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

#[cfg_attr(windows, allow(dead_code))]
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

/// Per-user socket path: `$XDG_RUNTIME_DIR/vide.sock` on Linux, `$TMPDIR/vide.sock` on macOS
/// (both private to the user), falling back to a uid-suffixed name in /tmp.
#[cfg(unix)]
fn socket_path() -> PathBuf {
    let dir = if cfg!(target_os = "macos") {
        std::env::var_os("TMPDIR")
    } else {
        std::env::var_os("XDG_RUNTIME_DIR")
    };
    match dir {
        Some(d) if !d.is_empty() => PathBuf::from(d).join("vide.sock"),
        _ => {
            // SAFETY: getuid never fails.
            let uid = unsafe { libc_getuid() };
            PathBuf::from(format!("/tmp/vide-{uid}.sock"))
        }
    }
}

#[cfg(unix)]
unsafe extern "C" {
    #[link_name = "getuid"]
    fn libc_getuid() -> u32;
}

/// If another `vide` instance is already running, forward `paths` to it (Win32 named pipe,
/// Unix domain socket elsewhere) and return `true` so this secondary process can exit.
pub fn try_forward_to_existing(paths: &[PathBuf]) -> bool {
    #[cfg(windows)]
    {
        use std::fs::OpenOptions;
        use std::io::Write;
        use std::time::Duration;
        use windows_sys::Win32::System::Pipes::WaitNamedPipeW;

        let wide_name: Vec<u16> = PIPE_NAME.encode_utf16().chain(Some(0)).collect();

        for attempt in 0..8 {
            match OpenOptions::new().write(true).open(PIPE_NAME) {
                Ok(mut pipe) => {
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
                    let _ = pipe.write_all(payload.as_bytes());
                    let _ = pipe.flush();
                    return true;
                }
                Err(e) => {
                    // ERROR_PIPE_BUSY (231): primary instance is momentarily handling another client.
                    if e.raw_os_error() == Some(231) && attempt < 7 {
                        unsafe {
                            let _ = WaitNamedPipeW(wide_name.as_ptr(), 150);
                        }
                        std::thread::sleep(Duration::from_millis(15));
                        continue;
                    }
                    return false;
                }
            }
        }
        false
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::net::UnixStream;
        match UnixStream::connect(socket_path()) {
            Ok(mut stream) => {
                let _ = stream.write_all(encode_paths(paths).as_bytes());
                let _ = stream.flush();
                true
            }
            // No listener (or a stale socket file from a crash): we are the primary instance.
            Err(_) => false,
        }
    }
}

/// Start a lightweight background Win32 Named Pipe server that receives file-open requests
/// from secondary `vide` launches (e.g. double-clicking another video in Explorer).
pub fn start_listener<F>(on_open: F)
where
    F: Fn(Vec<PathBuf>) + Send + 'static,
{
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            CloseHandle, ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE,
        };
        use windows_sys::Win32::Storage::FileSystem::{PIPE_ACCESS_INBOUND, ReadFile};
        use windows_sys::Win32::System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
            PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
        };

        let _ = std::thread::Builder::new()
            .name("vide-single-instance".into())
            .spawn(move || {
                let wide_name: Vec<u16> = PIPE_NAME.encode_utf16().chain(Some(0)).collect();
                loop {
                    let handle = unsafe {
                        CreateNamedPipeW(
                            wide_name.as_ptr(),
                            PIPE_ACCESS_INBOUND,
                            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                            PIPE_UNLIMITED_INSTANCES,
                            0,
                            16 * 1024,
                            0,
                            std::ptr::null(),
                        )
                    };
                    if handle == INVALID_HANDLE_VALUE {
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        continue;
                    }

                    let connected = unsafe {
                        let ok = ConnectNamedPipe(handle, std::ptr::null_mut());
                        ok != 0 || GetLastError() == ERROR_PIPE_CONNECTED
                    };

                    if connected {
                        let mut data = Vec::new();
                        let mut chunk = [0u8; 4096];
                        loop {
                            let mut read: u32 = 0;
                            let ok = unsafe {
                                ReadFile(
                                    handle,
                                    chunk.as_mut_ptr(),
                                    chunk.len() as u32,
                                    &mut read,
                                    std::ptr::null_mut(),
                                )
                            };
                            if ok == 0 || read == 0 {
                                break;
                            }
                            data.extend_from_slice(&chunk[..read as usize]);
                            if data.len() > 512 * 1024 {
                                break;
                            }
                        }

                        if let Ok(text) = String::from_utf8(data) {
                            let paths: Vec<PathBuf> = text
                                .lines()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(PathBuf::from)
                                .collect();
                            on_open(paths);
                        }

                        unsafe {
                            let _ = DisconnectNamedPipe(handle);
                        }
                    }

                    unsafe {
                        let _ = CloseHandle(handle);
                    }
                }
            });
    }
    #[cfg(unix)]
    {
        use std::io::Read;
        use std::os::unix::net::UnixListener;

        let path = socket_path();
        // `try_forward_to_existing` already failed to connect, so any file here is stale.
        let _ = std::fs::remove_file(&path);
        let Ok(listener) = UnixListener::bind(&path) else {
            return;
        };
        let _ = std::thread::Builder::new()
            .name("vide-single-instance".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    let mut data = Vec::new();
                    let _ = stream.take(512 * 1024).read_to_end(&mut data);
                    if let Some(paths) = decode_paths(&data) {
                        on_open(paths);
                    }
                }
            });
    }
}
