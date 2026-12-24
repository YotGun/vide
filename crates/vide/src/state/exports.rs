use super::*;
use media_library::QuickExport;
use std::collections::VecDeque;

#[derive(Clone)]
pub struct Job {
    /// Parts of one file in source order, exported as one clip.
    pub spans: Vec<TrimSelection>,
    pub options: ExportOptions,
    index: Arc<FrameIndex>,
    probe: Option<MediaProbeInfo>,
    hardware: Vec<String>,
}

pub struct ResultRow {
    pub path: PathBuf,
    pub status: String,
    pub retry: Option<Job>,
    pub range: String,
}

struct PreviewName {
    q: QuickExport,
    sel: Vec<TrimSelection>,
    jobs: usize,
    time: Instant,
    result: Result<PathBuf, String>,
}

#[derive(Default)]
pub struct Queue {
    preview: Option<PreviewName>,
    pub waiting: VecDeque<Job>,
    pub active: Option<Job>,
    pub results: VecDeque<ResultRow>,
    pub error: Option<String>,
    pub copied: Option<(PathBuf, Instant)>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Job {
    pub fn label(&self) -> String {
        let origin = self
            .probe
            .as_ref()
            .and_then(|p| p.start_time_us)
            .unwrap_or(0);
        let time = |t: media_core::MediaTimestamp| {
            media_core::time::format_micros_hms_ms(t.to_micros() - origin)
        };
        let quality = match self.options.requested_mode {
            RequestedExportMode::Native => "Native".into(),
            RequestedExportMode::Gif => "GIF".into(),
            RequestedExportMode::Custom(s) => format!("{:?}", s.preset),
        };
        let what = match self.spans.as_slice() {
            [one] => format!("{} – {}", time(one.in_frame.ts), time(one.out_frame.ts)),
            many => {
                let us = ffmpeg_worker::merge_spans(many)
                    .iter()
                    .map(|s| s.duration_us())
                    .sum();
                format!(
                    "{} SEGMENTS  /  {}",
                    many.len(),
                    media_core::time::format_micros_hms_ms(us)
                )
            }
        };
        format!("{what}  /  {}", quality.to_uppercase())
    }
}

impl Queue {
    pub fn count(&self) -> usize {
        self.waiting.len() + usize::from(self.active.is_some())
    }
    pub fn visible(&self) -> bool {
        self.count() > 0 || !self.results.is_empty() || self.error.is_some()
    }
    fn reserved(&self, path: &Path) -> bool {
        self.active.iter().chain(&self.waiting).any(|j| {
            let p = &j.options.output_path;
            p == path
                || (cfg!(any(windows, target_os = "macos"))
                    && p.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase())
        })
    }

    pub(crate) fn record(&mut self, job: Job, status: String, failed: bool) {
        self.results.push_front(ResultRow {
            path: job.options.output_path.clone(),
            range: job.label(),
            status,
            retry: failed.then_some(job),
        });
        // Keep all unresolved jobs. Only discard old successes.
        if self.results.len() > 32
            && let Some(i) = self.results.iter().rposition(|r| r.retry.is_none())
        {
            self.results.remove(i);
        }
    }
}

/// `{in}` and `{out}` are the first and last kept frames.
fn filename(
    pattern: &str,
    spans: &[TrimSelection],
    origin: i64,
    ext: &str,
    number: usize,
    now: &chrono::DateTime<chrono::Local>,
) -> Result<String, String> {
    let (Some(first), Some(last)) = (spans.first(), spans.last()) else {
        return Err("Select a segment to export".into());
    };
    let source = first
        .source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("Source filename unavailable")?;
    let mut rest = pattern;
    let mut name = String::new();
    let mut indexed = false;
    let stamp = |t: media_core::MediaTimestamp| {
        media_core::time::format_micros_hms_ms(t.to_micros() - origin).replace([':', '.'], "-")
    };
    while let Some(i) = rest.find(['{', '}']) {
        name.push_str(&rest[..i]);
        if rest.as_bytes()[i] != b'{' {
            return Err("Unexpected closing brace".into());
        }
        let (token, tail) = rest[i + 1..]
            .split_once('}')
            .ok_or("Close the token with }")?;
        rest = tail;
        match token.to_ascii_lowercase().as_str() {
            "name" => name.push_str(source),
            "in" => name.push_str(&stamp(first.in_frame.ts)),
            "out" => name.push_str(&stamp(last.out_frame.ts)),
            "date" => name.push_str(&now.format("%Y-%m-%d").to_string()),
            "time" => name.push_str(&now.format("%H-%M-%S").to_string()),
            "index" => {
                indexed = true;
                name.push_str(&number.to_string())
            }
            t if t.starts_with("index:0") => {
                let width = t[7..]
                    .parse::<usize>()
                    .ok()
                    .filter(|w| (1..=9).contains(w))
                    .ok_or("Use {index:01} through {index:09}")?;
                indexed = true;
                name.push_str(&format!("{number:0width$}"));
            }
            _ => return Err(format!("Unknown token {{{token}}}")),
        }
    }
    name.push_str(rest);
    if name.trim().is_empty() || name.contains(['/', '\\']) || matches!(name.as_str(), "." | "..") {
        return Err("Enter a filename without folders".into());
    }
    crate::fsutil::validate_filename(&name, std::env::consts::OS)?;
    if !indexed && number > 1 {
        name.push_str(&format!("_{number:03}"))
    }
    name.push('.');
    name.push_str(ext);
    crate::fsutil::validate_filename(&name, std::env::consts::OS)?;
    if cfg!(target_os = "linux") && name.len() > 255 {
        return Err("Filename too long".into());
    }
    Ok(name)
}

/// One file keeps the chosen name; several get `_001`, `_002` and so on.
pub fn numbered_paths(path: &Path, files: usize) -> Vec<PathBuf> {
    if files < 2 {
        return vec![path.to_owned()];
    }
    let part = |p: Option<&std::ffi::OsStr>| p.unwrap_or_default().to_string_lossy().into_owned();
    let (stem, ext) = (part(path.file_stem()), part(path.extension()));
    (1..=files)
        .map(|n| path.with_file_name(format!("{stem}_{n:03}.{ext}")))
        .collect()
}

impl AppState {
    pub fn quick_destination<'a>(&'a self, q: &'a QuickExport) -> Option<&'a Path> {
        if q.beside_source {
            self.snapshot.path.as_deref()?.parent().map(|p| {
                if p.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    p
                }
            })
        } else {
            Some(&q.folder)
        }
    }

    pub fn preview_path(
        &mut self,
        q: &QuickExport,
        sel: &[TrimSelection],
    ) -> Result<PathBuf, String> {
        if let Some(prev) = &self.queue.preview
            && prev.sel == sel
            && prev.q == *q
            && prev.jobs == self.queue.count()
            && prev.time.elapsed() < Duration::from_secs(1)
        {
            return prev.result.clone();
        }
        let result = self.quick_path(q, sel);
        self.queue.preview = Some(PreviewName {
            q: q.clone(),
            sel: sel.to_vec(),
            jobs: self.queue.count(),
            time: Instant::now(),
            result: result.clone(),
        });
        result
    }

    pub fn quick_path(&self, q: &QuickExport, sel: &[TrimSelection]) -> Result<PathBuf, String> {
        let dir = self.quick_destination(q).ok_or("Select a folder")?;
        if !dir.is_dir() {
            return Err("Destination unavailable. Browse to an existing folder.".into());
        }
        let ext = if q.custom {
            "mp4".to_owned()
        } else {
            ffmpeg_worker::planner::pick_output_container(
                &sel.first().ok_or("Select a segment to export")?.source_path,
                self.current_probe.as_ref(),
                None,
            )
        };
        let now = chrono::Local::now();
        for number in 1..=999_999 {
            let path = dir.join(filename(
                &q.pattern,
                sel,
                self.playback_origin_us,
                &ext,
                number,
                &now,
            )?);
            if !self.queue.reserved(&path) && !path.try_exists().map_err(|e| e.to_string())? {
                return Ok(path);
            }
        }
        Err("No free sequence number. Change the pattern.".into())
    }

    pub fn choose_folder(&mut self) {
        if self.dialog_open {
            return;
        }
        self.dialog_open = true;
        let tx = self.bg_tx.clone();
        let wake = self.wakeup.clone();
        let folder = self
            .quick_destination(&self.quick_draft)
            .map(Path::to_owned);
        std::thread::spawn(move || {
            let mut picker = rfd::FileDialog::new();
            if let Some(dir) = folder {
                picker = picker.set_directory(dir);
            }
            let _ = tx.send(BgMessage::FolderPicked(picker.pick_folder()));
            wake();
        });
    }

    /// One file with every segment, or a file for each. Shared by every export.
    pub fn set_join(&mut self, join: bool) {
        self.settings.quick.join = join;
        self.quick_draft.join = join;
        self.save_settings();
        self.recompute_export_plan();
    }

    /// Length of the longest file an export would write, which a size limit has to fit.
    pub fn longest_export_us(&self) -> i64 {
        if self.settings.quick.join {
            return self.export_totals().1;
        }
        self.export_selections()
            .iter()
            .map(|s| s.duration_us())
            .max()
            .unwrap_or(0)
    }

    /// Export every included segment with the Quick Export settings: joined, or a file each.
    pub fn quick_export(&mut self) {
        if self.is_audio_only() {
            return;
        }
        let q = self.settings.quick.clone();
        if !q.custom && !self.settings.quality_first_encoding {
            self.ensure_encoders();
        }
        let picked = self.export_selections();
        if picked.is_empty() {
            let err = if self.current_index.is_none() {
                "Frame index unavailable. Wait for indexing and retry."
            } else {
                "Select a segment to export"
            };
            self.queue.error = Some(err.into());
            self.show_toast(err.to_uppercase(), true, None);
            return;
        }
        for spans in self.export_files(picked) {
            let path = match self.quick_path(&q, &spans) {
                Ok(p) => p,
                Err(e) => {
                    self.queue.error = Some(e.clone());
                    self.show_toast(e.to_uppercase(), true, None);
                    break;
                }
            };
            let mut opts = self.current_export_options();
            opts.output_path = path;
            opts.requested_mode = if q.custom {
                RequestedExportMode::Custom(q.quality)
            } else {
                RequestedExportMode::Native
            };
            self.enqueue(spans, opts);
        }
    }

    /// The parts that go into each output file.
    fn export_files(&self, picked: Vec<TrimSelection>) -> Vec<Vec<TrimSelection>> {
        if self.settings.quick.join {
            vec![picked]
        } else {
            picked.into_iter().map(|s| vec![s]).collect()
        }
    }

    pub fn start_export(&mut self) {
        if self.export_running {
            return;
        }
        self.enforce_export_output_extension();
        let files = self.export_files(self.export_selections());
        if files.is_empty() {
            return;
        }
        let paths = numbered_paths(&self.export_output_path, files.len());
        if self.export_output_path.as_os_str().is_empty()
            || paths.iter().any(|p| self.queue.reserved(p) || p.exists())
        {
            self.sheet_error =
                Some("Choose a new destination. This name is already in use.".into());
            return;
        }
        self.export_running = self.queue.count() == 0;
        if !self.export_running {
            self.save_sheet_open = false
        }
        for (spans, path) in files.into_iter().zip(paths) {
            let mut options = self.current_export_options();
            options.output_path = path;
            self.enqueue(spans, options);
        }
    }

    fn enqueue(&mut self, spans: Vec<TrimSelection>, options: ExportOptions) {
        let Some(index) = self.current_index.clone() else {
            return;
        };
        self.queue.error = None;
        self.queue.waiting.push_back(Job {
            spans,
            options,
            index,
            probe: self.current_probe.clone(),
            hardware: self.export_hw_encoders().to_vec(),
        });
        self.run_next();
    }

    fn run_next(&mut self) {
        if self.queue.active.is_some() {
            return;
        }
        let Some(job) = self.queue.waiting.pop_front() else {
            return;
        };
        self.queue.active = Some(job.clone());
        let tools = self.tools.clone();
        let (caps, encs) = (self.capabilities.clone(), self.encoders.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        self.export_cancel = cancel.clone();
        let (ptx, prx) = bounded(64);
        self.export_progress_rx = Some(prx);
        self.export_progress = Some(ExportProgress {
            fraction: 0.,
            speed: String::new(),
            stage: "Preparing".into(),
        });
        let tx = self.bg_tx.clone();
        let wake = self.wakeup.clone();
        self.queue.worker = Some(std::thread::spawn(move || {
            let run = || -> Result<ExportResult, String> {
                let (Some(ffmpeg), Some(ffprobe)) = (tools.ffmpeg, tools.ffprobe) else {
                    return Err("FFmpeg or ffprobe is missing".into());
                };
                let source = job.spans.first().ok_or("Select a segment to export")?;
                let fp = FileFingerprint::from_path(&source.source_path)
                    .map_err(|e| format!("Source unavailable. {e}"))?;
                if fp != source.fingerprint {
                    return Err("Source changed. Reopen it and check the selection.".into());
                }
                if !job
                    .options
                    .output_path
                    .parent()
                    .is_some_and(|d| d.is_dir() || d.as_os_str().is_empty())
                {
                    return Err("Destination folder missing. Restore it and retry.".into());
                }
                ffmpeg_worker::execute_export_spans(
                    &ffmpeg,
                    &ffprobe,
                    &job.spans,
                    &job.index,
                    job.probe.as_ref(),
                    &job.options,
                    &caps,
                    &encs,
                    &job.hardware,
                    Some(&ptx),
                    &cancel,
                )
                .map_err(|e| match e {
                    ffmpeg_worker::ExportError::Io(ref e)
                        if e.kind() == std::io::ErrorKind::PermissionDenied =>
                    {
                        "Destination is not writable. Check folder permissions and retry.".into()
                    }
                    ffmpeg_worker::ExportError::FfmpegFailed { stderr, .. }
                        if !stderr.trim().is_empty() =>
                    {
                        stderr.lines().rev().take(3).collect::<Vec<_>>().join(" · ")
                    }
                    _ => e.to_string(),
                })
            };
            let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
                Ok(res) => res,
                Err(_) => {
                    tracing::error!("export worker thread panicked");
                    Err("Export failed unexpectedly.".into())
                }
            };
            let _ = tx.send(BgMessage::ExportDone(result));
            wake();
        }));
    }

    pub(super) fn finish_job(&mut self, res: Result<ExportResult, String>) {
        let Some(job) = self.queue.active.take() else {
            return;
        };
        let was_cancelled = self.export_cancel.load(Ordering::Acquire);
        self.export_cancel = Arc::new(AtomicBool::new(false));
        self.export_progress = None;
        self.export_progress_rx = None;
        if self.export_running {
            self.save_sheet_open = false;
            self.export_running = false
        }
        let failed = res.is_err();
        let (status, note) = match res {
            Ok(done) => {
                let mut status = format!("SAVED  /  {} FRAMES", done.frame_count);
                if let Some(note) = &done.fallback_note {
                    status.push_str("  /  ");
                    status.push_str(note);
                }
                (status, done.fallback_note)
            }
            Err(msg) if was_cancelled => ("CANCELLED".into(), Some(msg)),
            Err(msg) => (msg.clone(), Some(msg)),
        };
        self.persist.record_export_job(
            job.spans[0].source_path.clone(),
            job.options.output_path.clone(),
            format!("{:?}", job.options.requested_mode),
            if failed { "failed" } else { "ok" },
            note,
        );
        self.queue.record(job, status, failed);
        self.run_next();
    }

    pub fn retry(&mut self, i: usize) {
        if let Some(row) = self.queue.results.remove(i)
            && let Some(job) = row.retry
        {
            self.queue.waiting.push_back(job);
            self.run_next();
        }
    }

    pub fn stop_exports(&mut self) {
        self.cancel_export();
        if let Some(worker) = self.queue.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_core::{CustomSettings, Preset};
    fn fixture() -> (AppState, PathBuf) {
        let mut s = AppState::for_ui_test();
        let dir = std::env::temp_dir().join(format!(
            "vide-queue-{}-{}",
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap()
        ));
        std::fs::create_dir(&dir).unwrap();
        s.tools = discover_tools();
        s.settings.quick = QuickExport {
            configured: true,
            beside_source: false,
            folder: dir.clone(),
            custom: true,
            quality: CustomSettings {
                preset: Preset::Target,
                fps: 30,
                resolution: 720,
                target_kb: 10000,
            },
            ..Default::default()
        };
        (s, dir)
    }

    #[test]
    fn names_reject_traversal_and_resolve_tokens_once() {
        let (mut s, dir) = fixture();
        let tb = media_core::Rational::new(1, 1000).unwrap();
        let source = dir.join("ビデオ_{in}.mkv");
        let frame = |pts| FrameRef {
            index: 0,
            ts: media_core::MediaTimestamp::new(pts, tb),
        };
        let sel = TrimSelection {
            source_path: source.clone(),
            fingerprint: FileFingerprint {
                size: 1,
                modified_unix_secs: 0,
            },
            in_frame: frame(72500),
            out_frame: frame(73999),
            out_exclusive: frame(74000).ts,
        };
        s.snapshot.path = Some(source);
        let now = chrono::Local::now();
        let name = filename(
            "{name}_{index:03}_{in}_{out}_{date}_{time}",
            std::slice::from_ref(&sel),
            0,
            "mp4",
            5,
            &now,
        )
        .unwrap();
        assert_eq!(
            name,
            format!(
                "ビデオ_{{in}}_005_00-01-12-500_00-01-13-999_{}.mp4",
                now.format("%Y-%m-%d_%H-%M-%S")
            )
        );
        for pattern in [
            "",
            "..",
            "../escape",
            "..\\escape",
            "{bad}",
            "{index:099}",
            "{name",
            "}",
            "a/b",
        ] {
            assert!(
                filename(pattern, std::slice::from_ref(&sel), 0, "mp4", 1, &now).is_err(),
                "{pattern}"
            )
        }
        let mut q = s.settings.quick.clone();
        q.folder = dir.join("missing");
        assert!(s.quick_path(&q, std::slice::from_ref(&sel)).is_err());
        std::fs::remove_dir(dir).unwrap();
    }

    fn set_file(s: &mut AppState, path: &Path) {
        let probe = s.tools.ffprobe.as_deref().unwrap();
        s.snapshot.path = Some(path.to_owned());
        s.snapshot.video_width = 180;
        s.snapshot.video_height = 320;
        s.snapshot.duration_secs = 4.;
        s.current_fingerprint = Some(FileFingerprint::from_path(path).unwrap());
        s.current_probe = Some(probe_media(probe, path).unwrap());
        s.current_index = Some(Arc::new(
            build_frame_index(probe, path, &AtomicBool::new(false)).unwrap(),
        ));
        s.cuts = Default::default();
        s.restore_cuts();
    }

    fn drain_queue(s: &mut AppState) {
        let deadline = Instant::now() + Duration::from_secs(120);
        while s.queue.count() > 0 {
            assert!(Instant::now() < deadline);
            s.poll();
            std::thread::sleep(Duration::from_millis(25))
        }
    }

    #[test]
    fn batch_snapshots_survive_switch_retry_and_restart() {
        let (mut s, dir) = fixture();
        let src = dir.join("Bali.mp4");
        let second = dir.join("Other.mp4");
        let db = dir.join("state.db");
        let lib = MediaLibrary::open(&db).unwrap();
        let ff = s.tools.ffmpeg.clone().unwrap();
        assert!(
            std::process::Command::new(&ff)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=s=180x320:r=30:d=4",
                    "-g",
                    "30",
                    "-preset",
                    "ultrafast",
                    "-c:v",
                    "libx264"
                ])
                .arg(&src)
                .status()
                .unwrap()
                .success()
        );
        std::fs::copy(&src, &second).unwrap();
        set_file(&mut s, &src);
        let index = s.current_index.clone().unwrap();
        let ranges = [(2, 28), (33, 69), (72, 118)];
        for marks in ranges {
            s.set_marks(marks);
            s.quick_export()
        }
        assert_eq!(s.queue.count(), 3);
        set_file(&mut s, &second);
        s.settings.quick.quality.preset = Preset::Low;
        s.settings.quick.quality.resolution = 120;
        s.set_marks((40, 49));
        s.quick_export();
        lib.save_settings(&s.settings).unwrap();
        drop(lib);
        drain_queue(&mut s);
        for r in &s.queue.results {
            assert!(r.retry.is_none(), "{:?}: {}", r.path, r.status)
        }
        for (i, (a, b)) in ranges.into_iter().enumerate() {
            let path = dir.join(format!("Bali_clip_{:03}.mp4", i + 1));
            assert!(path.metadata().unwrap().len() <= 10_000_000);
            let report = ffmpeg_worker::verify_frame_identity(
                &ff,
                s.tools.ffprobe.as_ref().unwrap(),
                &src,
                &path,
                &index,
                a,
                b,
            )
            .unwrap();
            assert!(report.passed, "{report:?}");
        }
        let info = probe_media(
            s.tools.ffprobe.as_ref().unwrap(),
            &dir.join("Other_clip_001.mp4"),
        )
        .unwrap();
        assert_eq!(info.video.unwrap().width, 120);
        let reloaded = MediaLibrary::open(&db).unwrap().load_settings();
        assert_eq!(reloaded.quick, s.settings.quick);
        s.settings = reloaded;
        set_file(&mut s, &src);
        assert_eq!(
            s.quick_path(&s.settings.quick, &s.export_selections())
                .unwrap(),
            dir.join("Bali_clip_004.mp4")
        );
        s.set_marks((40, 80));
        s.quick_export();
        s.cancel_export();
        drain_queue(&mut s);
        assert!(!dir.join("Bali_clip_004.mp4").exists());
        s.retry(0);
        drain_queue(&mut s);
        assert!(dir.join("Bali_clip_004.mp4").is_file());
        let original = s.settings.quick.clone();
        s.settings.quick.beside_source = false;
        s.settings.quick.folder = dir.join("not_created");
        s.quick_export();
        assert!(
            s.queue
                .error
                .as_deref()
                .unwrap()
                .contains("Destination unavailable")
        );
        assert_eq!(s.marks(), (40, 80));
        assert_eq!(s.queue.count(), 0);
        s.settings.quick = original;
        std::fs::remove_file(&src).unwrap();
        s.quick_export();
        drain_queue(&mut s);
        assert!(s.queue.results[0].status.contains("Source unavailable"));
        assert_eq!(s.marks(), (40, 80));
        for f in std::fs::read_dir(&dir).unwrap() {
            std::fs::remove_file(f.unwrap().path()).unwrap()
        }
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn cancelling_native_quick_export_clears_progress_and_records_cancelled() {
        let (mut s, dir) = fixture();
        s.settings.quick.custom = false;
        let src = dir.join("NativeCancel.mp4");
        let ff = s.tools.ffmpeg.clone().unwrap();
        assert!(
            std::process::Command::new(&ff)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=s=320x180:r=30:d=4",
                    "-g",
                    "30",
                    "-preset",
                    "ultrafast",
                    "-c:v",
                    "libx264",
                ])
                .arg(&src)
                .status()
                .unwrap()
                .success()
        );
        set_file(&mut s, &src);
        s.set_marks((0, s.current_index.as_ref().unwrap().len() - 1));
        s.quick_export();
        assert!(s.queue.active.is_some());
        assert!(s.export_progress.is_some());
        s.cancel_export();
        assert!(s.export_cancelling());
        let cancel_at = Instant::now();
        drain_queue(&mut s);
        assert!(
            cancel_at.elapsed() < Duration::from_secs(30),
            "cancel stalled for {:?}",
            cancel_at.elapsed()
        );
        assert!(s.queue.active.is_none());
        assert!(s.export_progress.is_none());
        assert!(!s.export_cancelling());
        assert_eq!(s.queue.results[0].status, "CANCELLED");
        assert!(!dir.join("NativeCancel_clip_001.mp4").exists());
        for f in std::fs::read_dir(&dir).unwrap() {
            std::fs::remove_file(f.unwrap().path()).unwrap()
        }
        std::fs::remove_dir(dir).unwrap();
    }
}
