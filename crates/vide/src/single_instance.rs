use std::path::PathBuf;

#[cfg(windows)]
const PIPE_NAME: &str = r"\\.\pipe\vide_single_instance_v1";

/// If another `vide` instance is already running, forward `paths` to it over our
/// local Win32 Named Pipe and return `true` so this secondary process can exit immediately.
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
    #[cfg(not(windows))]
    {
        let _ = paths;
        false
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
    #[cfg(not(windows))]
    {
        let _ = on_open;
    }
}
