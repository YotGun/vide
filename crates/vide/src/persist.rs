//! All database writes, on one background thread.
//!
//! SQLite writes take milliseconds and, on a slow or busy disk, much longer; a frame-index
//! cache entry can be megabytes. None of that may run on the UI thread, which presents video.
//! The UI thread keeps its own connection for the few reads it needs (WAL mode lets them run
//! alongside these writes).

use std::path::PathBuf;
use std::time::Duration;

use crossbeam_channel::{Sender, bounded, unbounded};
use media_core::{FileFingerprint, FrameIndex};
use media_library::{AppSettings, MediaLibrary, SavedPlaybackPosition, SavedWindowPlacement};

enum Job {
    Cuts(PathBuf, FileFingerprint, media_library::Cuts),
    Peaks(PathBuf, FileFingerprint, Vec<u8>),
    Recent(PathBuf),
    ClearRecent,
    Position(PathBuf, SavedPlaybackPosition),
    Settings(Box<AppSettings>),
    WindowPlacement(SavedWindowPlacement),
    Encoders(Vec<String>),
    FrameIndex(PathBuf, FileFingerprint, Box<FrameIndex>),
    ExportRecord {
        input: PathBuf,
        output: PathBuf,
        mode: String,
        status: &'static str,
        note: Option<String>,
    },
    Flush(Sender<()>),
}

/// Handle to the writer thread. Cheap to clone; writes are dropped if the database can't be
/// opened (vide then runs without saved state, as before).
#[derive(Clone)]
pub struct Persist {
    tx: Sender<Job>,
}

impl Persist {
    #[cfg(test)]
    pub fn disconnected() -> Self {
        let (tx, _) = unbounded();
        Self { tx }
    }

    pub fn start() -> Self {
        let (tx, rx) = unbounded::<Job>();
        let _ = std::thread::Builder::new()
            .name("vide-db".into())
            .spawn(move || {
                let lib = match MediaLibrary::open_default() {
                    Ok(lib) => Some(lib),
                    Err(e) => {
                        tracing::warn!("library database unavailable, nothing will be saved: {e}");
                        None
                    }
                };
                for job in rx {
                    let Some(lib) = &lib else {
                        if let Job::Flush(ack) = job {
                            let _ = ack.send(());
                        }
                        continue;
                    };
                    let res = match job {
                        Job::Cuts(p, fp, cuts) => lib.save_clip_state(&p, fp, Some(&cuts), None),
                        Job::Peaks(p, fp, data) => lib.save_clip_state(&p, fp, None, Some(&data)),
                        Job::Recent(p) => lib.record_recent(&p),
                        Job::ClearRecent => lib.clear_recent_files(),
                        Job::Position(p, pos) => lib.save_position(&p, &pos),
                        Job::Settings(s) => lib.save_settings(&s),
                        Job::WindowPlacement(p) => lib.save_window_placement(p),
                        Job::Encoders(e) => lib.save_cached_encoders(&e),
                        Job::FrameIndex(p, fp, idx) => lib.cache_frame_index(&p, fp, &idx),
                        Job::ExportRecord {
                            input,
                            output,
                            mode,
                            status,
                            note,
                        } => lib.record_export_job(&input, &output, &mode, status, note.as_deref()),
                        Job::Flush(ack) => {
                            let _ = ack.send(());
                            Ok(())
                        }
                    };
                    if let Err(e) = res {
                        tracing::warn!("library write failed: {e}");
                    }
                }
            });
        Self { tx }
    }

    fn send(&self, job: Job) {
        let _ = self.tx.send(job);
    }

    pub fn save_cuts(&self, path: PathBuf, fp: FileFingerprint, cuts: media_library::Cuts) {
        self.send(Job::Cuts(path, fp, cuts))
    }
    pub fn save_waveform(&self, path: PathBuf, fp: FileFingerprint, data: Vec<u8>) {
        self.send(Job::Peaks(path, fp, data))
    }
    pub fn record_recent(&self, path: PathBuf) {
        self.send(Job::Recent(path));
    }

    pub fn clear_recent(&self) {
        self.send(Job::ClearRecent);
    }

    pub fn save_position(&self, path: PathBuf, pos: SavedPlaybackPosition) {
        self.send(Job::Position(path, pos));
    }

    pub fn save_settings(&self, settings: AppSettings) {
        self.send(Job::Settings(Box::new(settings)));
    }

    pub fn save_window_placement(&self, placement: SavedWindowPlacement) {
        self.send(Job::WindowPlacement(placement));
    }

    pub fn save_encoders(&self, encoders: Vec<String>) {
        self.send(Job::Encoders(encoders));
    }

    pub fn cache_frame_index(&self, path: PathBuf, fp: FileFingerprint, index: FrameIndex) {
        self.send(Job::FrameIndex(path, fp, Box::new(index)));
    }

    pub fn record_export_job(
        &self,
        input: PathBuf,
        output: PathBuf,
        mode: String,
        status: &'static str,
        note: Option<String>,
    ) {
        self.send(Job::ExportRecord {
            input,
            output,
            mode,
            status,
            note,
        });
    }

    /// Wait (up to `timeout`) until every write queued so far is on disk. Used at shutdown.
    pub fn flush(&self, timeout: Duration) {
        let (ack_tx, ack_rx) = bounded(1);
        self.send(Job::Flush(ack_tx));
        let _ = ack_rx.recv_timeout(timeout);
    }
}
