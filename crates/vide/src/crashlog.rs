//! Logging to a file the user can find, and a visible message instead of a silent exit.
//!
//! The Windows release build has no console and Finder/Explorer launches discard stdout, so
//! every log line also goes to `<data dir>/logs/vide.log` (the previous three runs are kept as
//! `vide.1.log` … `vide.3.log`). A panic is written there with its location, and a panic on the
//! main thread, or a startup failure such as a missing OpenGL 3 driver, shows a native dialog
//! that names the log file.

use std::fs::File;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use tracing_subscriber::{EnvFilter, Layer};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Older logs kept next to the current one.
const KEEP: u32 = 3;

static LOG_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();

fn log_dir() -> Option<PathBuf> {
    Some(media_library::data_dir()?.join("logs"))
}

/// Move `vide.log` to `vide.1.log`, `vide.1.log` to `vide.2.log`, and so on.
fn rotate(dir: &std::path::Path) {
    let name = |i: u32| {
        if i == 0 {
            dir.join("vide.log")
        } else {
            dir.join(format!("vide.{i}.log"))
        }
    };
    let _ = std::fs::remove_file(name(KEEP));
    for i in (0..KEEP).rev() {
        let _ = std::fs::rename(name(i), name(i + 1));
    }
}

fn open_log() -> Option<(File, PathBuf)> {
    let dir = log_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    rotate(&dir);
    let path = dir.join("vide.log");
    let file = File::create(&path).ok()?;
    Some((file, path))
}

/// Path of this run's log file, if one could be created.
pub fn log_path() -> Option<PathBuf> {
    LOG_PATH.get().cloned().flatten()
}

/// Set up logging (stderr plus the log file) and the panic hook. Call first thing in `main`.
pub fn init() {
    let filter = || EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let log = open_log();
    let _ = LOG_PATH.set(log.as_ref().map(|(_, p)| p.clone()));
    let file_layer = log.map(|(file, _)| {
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(Mutex::new(file))
            .with_filter(filter())
    });
    let _ = tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_filter(filter()))
        .with(file_layer)
        .try_init();
    tracing::info!(
        "vide {} on {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".into());
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!("panic on thread '{thread_name}' at {location}: {msg}\n{backtrace}");
        default_hook(info);
        if thread_name == "main" {
            show_error("vide stopped unexpectedly", &msg);
        }
    }));
}

/// Show a blocking native error dialog that also names the log file.
pub fn show_error(title: &str, message: &str) {
    let text = match log_path() {
        Some(p) => format!("{message}\n\nDetails were saved to:\n{}", p.display()),
        None => message.to_string(),
    };
    // Never let a failing dialog turn into a second panic inside the panic hook.
    let _ = std::panic::catch_unwind(|| {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(title)
            .set_description(&text)
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
    });
}

/// Log, tell the user, and exit. For failures vide can't run without (window, OpenGL).
pub fn fatal(message: impl std::fmt::Display) -> ! {
    let message = message.to_string();
    tracing::error!("fatal: {message}");
    show_error("vide could not start", &message);
    std::process::exit(1);
}
