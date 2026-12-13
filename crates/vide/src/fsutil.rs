//! Renaming without ever overwriting another file.
//!
//! `std::fs::rename` replaces an existing destination on every platform. A "does it exist?"
//! check before it is racy, and on case-insensitive volumes it cannot tell a case-only rename
//! of the same file from a clash with a different file (on case-sensitive Linux the old
//! lowercase comparison let `a.mp4 -> A.mp4` silently replace an unrelated `A.mp4`).

use std::io;
use std::path::Path;

pub const NAME_TOO_LONG: &str = "FILENAME OR PATH TOO LONG";

/// Check the complete component, including the extension retained by the editor.
/// The actual volume can impose additional limits, especially on network drives.
pub fn validate_filename(name: &str, os: &str) -> Result<(), &'static str> {
    let invalid = "INVALID FILENAME CHARACTERS";
    if matches!(name, "" | "." | "..") || name.contains('/') || name.chars().any(char::is_control) {
        return Err(invalid);
    }
    match os {
        "windows" => {
            if name.encode_utf16().count() > 255 {
                return Err(NAME_TOO_LONG);
            }
            if name.contains(['<', '>', ':', '"', '\\', '|', '?', '*'])
                || name.ends_with(['.', ' '])
            {
                return Err(invalid);
            }
            let base = name
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_ascii_uppercase();
            let device = base
                .strip_prefix("COM")
                .or_else(|| base.strip_prefix("LPT"));
            if matches!(
                base.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) || device.is_some_and(|d| d.chars().count() == 1 && "123456789¹²³".contains(d))
            {
                return Err("RESERVED WINDOWS FILENAME");
            }
        }
        "macos" => {
            if name.starts_with('.') || name.contains(':') {
                return Err(invalid);
            }
            // Don't apply a Windows UTF-16 or Linux byte limit to a Mac volume.
            // Let renamex_np enforce its own encoding and normalization rules.
        }
        _ => {}
    }
    Ok(())
}

pub fn name_too_long(err: &io::Error) -> bool {
    match std::env::consts::OS {
        "windows" => err.raw_os_error() == Some(206), // ERROR_FILENAME_EXCED_RANGE
        "macos" => err.raw_os_error() == Some(63),    // ENAMETOOLONG
        "linux" => err.raw_os_error() == Some(36),    // ENAMETOOLONG
        _ => false,
    }
}

/// Rename `from` to `to`, failing with `ErrorKind::AlreadyExists` if `to` names another file.
/// A rename onto the same file under a different spelling (case-only change) is allowed.
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    if same_file(from, to)? {
        // Case-only change on a case-insensitive volume: the "destination" is the source.
        return std::fs::rename(from, to);
    }
    platform_rename_noreplace(from, to)
}

/// Whether both paths name the same existing file (false if `to` does not exist).
fn same_file(from: &Path, to: &Path) -> io::Result<bool> {
    let Ok(b) = std::fs::symlink_metadata(to) else {
        return Ok(false);
    };
    let a = std::fs::symlink_metadata(from)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(a.dev() == b.dev() && a.ino() == b.ino())
    }
    #[cfg(windows)]
    {
        let _ = (a, b);
        windows_same_file(from, to)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (a, b);
        Ok(false)
    }
}

#[cfg(target_os = "macos")]
fn platform_rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::raw::{c_char, c_int, c_uint};
    use std::os::unix::ffi::OsStrExt;
    const RENAME_EXCL: c_uint = 0x0000_0004;
    unsafe extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: c_uint) -> c_int;
    }
    let f = CString::new(from.as_os_str().as_bytes())?;
    let t = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both arguments are valid NUL-terminated paths that outlive the call.
    if unsafe { renamex_np(f.as_ptr(), t.as_ptr(), RENAME_EXCL) } == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        // Volume without exclusive-rename support (some network / FAT volumes).
        Some(code) if code == 45 /* ENOTSUP */ || code == 22 /* EINVAL */ => {
            link_then_unlink(from, to)
        }
        _ => Err(err),
    }
}

#[cfg(target_os = "linux")]
fn platform_rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::raw::{c_char, c_int, c_long, c_uint};
    use std::os::unix::ffi::OsStrExt;
    const AT_FDCWD: c_int = -100;
    const RENAME_NOREPLACE: c_uint = 1;
    #[cfg(target_arch = "x86_64")]
    const SYS_RENAMEAT2: c_long = 316;
    #[cfg(target_arch = "aarch64")]
    const SYS_RENAMEAT2: c_long = 276;
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    const SYS_RENAMEAT2: c_long = -1;
    unsafe extern "C" {
        fn syscall(num: c_long, ...) -> c_long;
    }
    if SYS_RENAMEAT2 < 0 {
        return link_then_unlink(from, to);
    }
    let f = CString::new(from.as_os_str().as_bytes())?;
    let t = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: renameat2(2) with valid NUL-terminated paths; called through syscall(2) so it
    // works on any libc version.
    let rc = unsafe {
        syscall(
            SYS_RENAMEAT2,
            AT_FDCWD,
            f.as_ptr() as *const c_char,
            AT_FDCWD,
            t.as_ptr() as *const c_char,
            RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        // Old kernel or a filesystem without RENAME_NOREPLACE (some FUSE / network mounts).
        Some(code) if code == 38 /* ENOSYS */ || code == 22 /* EINVAL */ => {
            link_then_unlink(from, to)
        }
        _ => Err(err),
    }
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn platform_rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    link_then_unlink(from, to)
}

/// Fallback for volumes without an exclusive rename: creating a hard link fails if the
/// destination exists, which is atomic. Volumes without hard links fall back to a checked rename.
#[cfg(unix)]
fn link_then_unlink(from: &Path, to: &Path) -> io::Result<()> {
    match std::fs::hard_link(from, to) {
        Ok(()) => std::fs::remove_file(from),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
        Err(_) => {
            if std::fs::symlink_metadata(to).is_ok() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            std::fs::rename(from, to)
        }
    }
}

#[cfg(windows)]
fn platform_rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain(Some(0)).collect() };
    let (f, t) = (wide(from), wide(to));
    // No MOVEFILE_REPLACE_EXISTING: fails with ERROR_ALREADY_EXISTS if `to` exists.
    // SAFETY: both are valid NUL-terminated UTF-16 paths that outlive the call.
    if unsafe { MoveFileExW(f.as_ptr(), t.as_ptr(), 0) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Same volume serial number and file index: the same file whatever the spelling.
#[cfg(windows)]
fn windows_same_file(a: &Path, b: &Path) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    fn id(p: &Path) -> io::Result<(u32, u32, u32)> {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_BACKUP_SEMANTICS so directories open too; no access rights needed.
        let f = std::fs::OpenOptions::new()
            .access_mode(0)
            .custom_flags(0x0200_0000)
            .open(p)?;
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: valid open handle and a properly sized out-struct.
        if unsafe { GetFileInformationByHandle(f.as_raw_handle() as _, &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    }
    Ok(id(a)? == id(b)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("vide_fsutil_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn rename_checks_the_complete_windows_component() {
        let limit = format!("{}a.mp4", "🎥".repeat(125));
        assert!(validate_filename(&limit, "windows").is_ok());
        assert_eq!(
            validate_filename(&format!("a{limit}"), "windows"),
            Err(NAME_TOO_LONG)
        );
        for bad in [
            "NUL.mp4",
            "con.extra.mov",
            "Lpt².mkv",
            "com1 .mp4",
            "a?.mov",
            "a.",
            "a:b",
        ] {
            assert!(validate_filename(bad, "windows").is_err(), "{bad}");
        }
        assert!(validate_filename("concert.mp4", "windows").is_ok());
    }

    #[test]
    fn rename_uses_mac_filename_rules() {
        for bad in ["a:b.mp4", "../clip.mp4", ".hidden.mp4", "a\0b.mp4"] {
            assert!(validate_filename(bad, "macos").is_err(), "{bad}");
        }
        for valid in ["CON.mp4", "What?.mov", "撮影".repeat(80).as_str()] {
            assert!(validate_filename(valid, "macos").is_ok());
        }
    }

    #[test]
    fn overlong_rename_preserves_the_original_file() {
        let d = dir("long_name");
        let original = d.join("original.mp4");
        std::fs::write(&original, b"sample").unwrap();
        let long = d.join(format!("{}.mp4", "abcdef".repeat(24)));
        rename_no_replace(&original, &long).unwrap();

        let invalid = format!("{}.mp4", "x".repeat(500));
        match validate_filename(&invalid, std::env::consts::OS) {
            Err(message) => assert_eq!(message, NAME_TOO_LONG),
            Ok(()) => {
                let err = rename_no_replace(&long, &d.join(invalid)).unwrap_err();
                assert!(name_too_long(&err), "{err}");
            }
        }
        assert_eq!(std::fs::read(&long).unwrap(), b"sample");
        rename_no_replace(&long, &original).unwrap();
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn refuses_to_replace_another_file() {
        let d = dir("clash");
        let (a, b) = (d.join("a.mp4"), d.join("b.mp4"));
        std::fs::write(&a, b"source").unwrap();
        std::fs::write(&b, b"keep me").unwrap();
        let err = rename_no_replace(&a, &b).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&b).unwrap(), b"keep me");
        assert_eq!(std::fs::read(&a).unwrap(), b"source");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn renames_to_a_free_name() {
        let d = dir("free");
        let (a, b) = (d.join("a.mp4"), d.join("new.mp4"));
        std::fs::write(&a, b"x").unwrap();
        rename_no_replace(&a, &b).unwrap();
        assert!(!a.exists());
        assert_eq!(std::fs::read(&b).unwrap(), b"x");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Case-only renames work on case-insensitive volumes (macOS/Windows default) and on
    /// case-sensitive ones, and on a case-sensitive volume never replace a distinct file.
    #[test]
    fn case_only_rename() {
        let d = dir("case");
        let (lower, upper) = (d.join("clip.mp4"), d.join("CLIP.mp4"));
        std::fs::write(&lower, b"one").unwrap();
        let case_insensitive = upper.exists();
        if case_insensitive {
            rename_no_replace(&lower, &upper).unwrap();
            let names: Vec<_> = std::fs::read_dir(&d)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(names, vec!["CLIP.mp4".to_string()]);
        } else {
            std::fs::write(&upper, b"two").unwrap();
            let err = rename_no_replace(&lower, &upper).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(std::fs::read(&upper).unwrap(), b"two");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
