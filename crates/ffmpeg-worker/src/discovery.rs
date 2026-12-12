use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Debug, Clone)]
pub struct ToolPaths {
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    pub libmpv: Option<PathBuf>,
}

/// Discover bundled runtime binaries relative to the app first, then workspace `runtime/`,
/// then system PATH (Design Doc Section 14).
pub fn discover_tools() -> ToolPaths {
    let ffmpeg_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let ffprobe_name = if cfg!(windows) {
        "ffprobe.exe"
    } else {
        "ffprobe"
    };
    let libmpv_names: &[&str] = if cfg!(windows) {
        &["libmpv-2.dll", "mpv-2.dll", "mpv-1.dll"]
    } else if cfg!(target_os = "macos") {
        &["libmpv.2.dylib", "libmpv.dylib"]
    } else {
        // libmpv.so.1 (mpv 0.34, Ubuntu 22.04 / Debian 11) has every function and option vide
        // uses; it is the last choice.
        &["libmpv.so.2", "libmpv.so", "libmpv.so.1"]
    };

    let search_dirs = candidate_dirs();

    let ffmpeg = find_in_dirs(&search_dirs, &[ffmpeg_name]).or_else(|| find_in_path(ffmpeg_name));
    let ffprobe =
        find_in_dirs(&search_dirs, &[ffprobe_name]).or_else(|| find_in_path(ffprobe_name));
    let libmpv = find_in_dirs(&search_dirs, libmpv_names)
        .or_else(|| libmpv_names.iter().find_map(|n| find_in_path(n)))
        .or_else(|| find_in_dirs(&system_lib_dirs(), libmpv_names))
        .or_else(soname_fallback);

    ToolPaths {
        ffmpeg,
        ffprobe,
        libmpv,
    }
}

fn candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        dirs.push(exe_dir.to_path_buf());
        dirs.push(exe_dir.join("runtime"));
        // macOS `.app` bundle: Contents/MacOS/vide -> Contents/Frameworks/, Contents/Resources/
        #[cfg(target_os = "macos")]
        if let Some(contents) = exe_dir.parent() {
            dirs.push(contents.join("Frameworks"));
            dirs.push(contents.join("Resources"));
        }
        // AppImage / portable Linux layout: usr/bin/vide -> usr/lib/
        #[cfg(all(unix, not(target_os = "macos")))]
        if let Some(prefix) = exe_dir.parent() {
            dirs.push(prefix.join("lib"));
        }
        // Walk up ancestors (covers `target/debug/vide.exe` -> `<repo>/runtime/`)
        for ancestor in exe_dir.ancestors().take(5) {
            let rt = ancestor.join("runtime");
            if rt.is_dir() && !dirs.contains(&rt) {
                dirs.push(rt);
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let rt = cwd.join("runtime");
        if rt.is_dir() && !dirs.contains(&rt) {
            dirs.push(rt);
        }
        for ancestor in cwd.ancestors().take(4) {
            let rt = ancestor.join("runtime");
            if rt.is_dir() && !dirs.contains(&rt) {
                dirs.push(rt);
            }
        }
    }
    dirs
}

/// Standard shared-library locations searched last for libmpv (it is never on `PATH` off Windows).
fn system_lib_dirs() -> Vec<PathBuf> {
    #[cfg_attr(windows, allow(unused_mut))]
    let mut dirs: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "macos")]
    {
        for d in ["/opt/homebrew/lib", "/usr/local/lib", "/opt/local/lib"] {
            dirs.push(PathBuf::from(d));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(v) = std::env::var_os("LD_LIBRARY_PATH") {
            dirs.extend(std::env::split_paths(&v));
        }
        for d in [
            "/usr/lib/x86_64-linux-gnu",
            "/usr/lib/aarch64-linux-gnu",
            "/usr/lib64",
            "/usr/lib",
            "/usr/local/lib",
            "/app/lib",
        ] {
            dirs.push(PathBuf::from(d));
        }
    }
    dirs
}

fn find_in_dirs(dirs: &[PathBuf], names: &[&str]) -> Option<PathBuf> {
    for dir in dirs {
        for name in names {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Linux: when no file was found in the usual directories, hand the dynamic loader the bare
/// soname so it searches its own cache (`ld.so.conf`, multiarch and distro-specific paths).
/// Loading reports a clear error if it isn't there either.
fn soname_fallback() -> Option<PathBuf> {
    if cfg!(all(unix, not(target_os = "macos"))) {
        Some(PathBuf::from("libmpv.so.2"))
    } else {
        None
    }
}

/// First line of `ffmpeg -version`. Runs a process (tens of milliseconds), so it is only
/// called when needed (diagnostics), never at startup.
pub fn ffmpeg_version(bin: &Path) -> Option<String> {
    let mut cmd = Command::new(bin);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().next().map(|s| s.trim().to_string())
}
