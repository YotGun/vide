use crossbeam_channel::{Receiver, Sender, bounded};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::{Duration, Instant};

/// Supported media file extensions matching Design Doc Section 9.2.
pub const MEDIA_EXTENSIONS: &[&str] = &[
    // Video
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "mpg", "mpeg", "ts", "m2ts", "mts", "3gp", "flv",
    "ogv", "vob", "wmv", "asf", "rmvb", "divx", // Audio
    "mp3", "m4a", "aac", "wav", "flac", "ogg", "opus", "aiff", "aif", "alac", "wma",
];

pub fn is_media_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    MEDIA_EXTENSIONS.contains(&lower.as_str())
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with('.'))
}

/// Natural, case-insensitive comparator matching Windows Explorer ordering (Section 4.1):
/// `clip2.mp4` comes before `clip10.mp4`.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();

    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ac), Some(bc)) if ac.is_ascii_digit() && bc.is_ascii_digit() => {
                let mut a_digits = String::new();
                while let Some(&c) = ai.peek() {
                    if c.is_ascii_digit() {
                        a_digits.push(c);
                        ai.next();
                    } else {
                        break;
                    }
                }
                let mut b_digits = String::new();
                while let Some(&c) = bi.peek() {
                    if c.is_ascii_digit() {
                        b_digits.push(c);
                        bi.next();
                    } else {
                        break;
                    }
                }

                let a_trim = a_digits.trim_start_matches('0');
                let b_trim = b_digits.trim_start_matches('0');
                let ord = a_trim
                    .len()
                    .cmp(&b_trim.len())
                    .then_with(|| a_trim.cmp(b_trim));
                if ord != Ordering::Equal {
                    return ord;
                }
                // Tie-break on leading zero count (e.g., "01" vs "1")
                let len_ord = a_digits.len().cmp(&b_digits.len());
                if len_ord != Ordering::Equal {
                    return len_ord;
                }
            }
            (Some(ac), Some(bc)) => {
                ai.next();
                bi.next();
                let a_low = ac.to_lowercase();
                let b_low = bc.to_lowercase();
                let ord = a_low.cmp(b_low);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

fn canonical_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn file_name_str(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// Enumerate media files in `dir`, naturally sorted, skipping hidden files and subfolders.
pub fn scan_media_folder(dir: &Path) -> Vec<PathBuf> {
    try_scan_media_folder(dir).unwrap_or_default()
}

/// `scan_media_folder`, telling a folder that can't be read apart from an empty one.
fn try_scan_media_folder(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let read_dir = std::fs::read_dir(dir)?;
    let mut items: Vec<(String, PathBuf)> = read_dir
        .filter_map(|res| res.ok())
        .filter_map(|entry| {
            let path = entry.path();
            let ft = entry.file_type().ok()?;
            if !ft.is_file() {
                return None;
            }
            if !is_media_file(&path) || is_hidden(&path) {
                return None;
            }
            Some((file_name_str(&path), path))
        })
        .collect();

    items.sort_by(|(an, _), (bn, _)| natural_cmp(an, bn));
    Ok(items.into_iter().map(|(_, p)| p).collect())
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderOrder {
    #[default]
    Name,
    Date,
    Size,
    Shuffle(u64),
}

fn order_files(entries: &mut [PathBuf], order: FolderOrder) {
    match order {
        FolderOrder::Name => {
            entries.sort_by(|a, b| natural_cmp(&file_name_str(a), &file_name_str(b)))
        }
        FolderOrder::Date => entries.sort_by_cached_key(|p| {
            std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok())
        }),
        FolderOrder::Size => {
            entries.sort_by_cached_key(|p| std::cmp::Reverse(p.metadata().ok().map(|m| m.len())))
        }
        FolderOrder::Shuffle(seed) => entries.sort_by_cached_key(|p| {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::hash::DefaultHasher::new();
            (seed, p).hash(&mut hasher);
            hasher.finish()
        }),
    }
}

/// Events produced by live folder watching or async initial enumeration.
#[derive(Debug, Clone)]
pub enum FolderEvent {
    Sorted(u64, FolderOrder, Vec<PathBuf>),
    Enumerated {
        dir: PathBuf,
        entries: Vec<PathBuf>,
        /// A rescan of the folder already open (watcher, focus), not its first listing.
        refresh: bool,
    },
    DirectoryChanged {
        dir: PathBuf,
    },
}

/// Implicit folder playlist with live file watching (Design Doc Section 4).
pub struct FolderContext {
    pub order: FolderOrder,
    pub sorting: bool,
    dir: Option<PathBuf>,
    entries: Vec<PathBuf>,
    current: Option<PathBuf>,
    /// Cached index of `current` inside `entries` so per-frame UI queries do ZERO syscalls.
    cached_index: Option<usize>,
    /// Monotonic generation bumped whenever `entries` or `current` changes.
    generation: u64,
    /// True if built from an explicit multi-file list instead of a folder.
    explicit_list: bool,
    watcher: Option<RecommendedWatcher>,
    watcher_stop: Arc<AtomicBool>,
    event_rx: Receiver<FolderEvent>,
    event_tx: Sender<FolderEvent>,
    last_refresh: Instant,
    monitor_available: bool,
    /// Called when a background scan finishes, so an idle UI picks the result up.
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for FolderContext {
    fn default() -> Self {
        Self::new()
    }
}

impl FolderContext {
    pub fn new() -> Self {
        let (event_tx, event_rx) = bounded(16);
        Self {
            order: Default::default(),
            sorting: false,
            dir: None,
            entries: Vec::new(),
            current: None,
            cached_index: None,
            generation: 0,
            explicit_list: false,
            watcher: None,
            watcher_stop: Arc::new(AtomicBool::new(false)),
            event_rx,
            event_tx,
            last_refresh: Instant::now(),
            monitor_available: false,
            wake: None,
        }
    }

    /// Wake the UI after background folder scans and watcher events.
    pub fn set_wakeup(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.wake = Some(wake);
    }

    pub fn select(&mut self, path: &Path) {
        if let Some(item) = self.entries.iter().find(|p| p.as_path() == path) {
            self.current = Some(item.clone());
            self.recompute_cached_index();
        }
    }

    pub fn sort(&mut self, order: FolderOrder) {
        self.order = order;
        self.sorting = true;
        let mut items = self.entries.clone();
        let generation = self.generation;
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            order_files(&mut items, order);
            let _ = tx.send(FolderEvent::Sorted(generation, order, items));
            if let Some(wake) = wake {
                wake()
            }
        });
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn recompute_cached_index(&mut self) {
        self.cached_index = self.current.as_ref().and_then(|cur| {
            // Fast path: direct PathBuf equality avoids any filesystem syscall
            if let Some(pos) = self.entries.iter().position(|p| p == cur) {
                return Some(pos);
            }
            // Fallback: canonicalized comparison only when direct match misses (e.g. casing/symlinks)
            let cur_key = canonical_key(cur);
            self.entries
                .iter()
                .position(|p| canonical_key(p) == cur_key)
        });
        self.generation = self.generation.wrapping_add(1);
    }

    /// Open a single file and asynchronously build its folder context (never blocks playback).
    pub fn open_file(&mut self, path: PathBuf) {
        let same_dir = self
            .dir
            .as_ref()
            .zip(path.parent())
            .is_some_and(|(cur_dir, new_dir)| {
                !self.explicit_list
                    && (cur_dir == new_dir || canonical_key(cur_dir) == canonical_key(new_dir))
            });

        self.current = Some(path.clone());
        if same_dir {
            self.recompute_cached_index();
            // Ensure path is present even if freshly created
            if self.cached_index.is_none() {
                self.entries.push(path);
                self.entries
                    .sort_by(|a, b| natural_cmp(&file_name_str(a), &file_name_str(b)));
                self.recompute_cached_index();
            }
            return;
        }

        self.order = FolderOrder::Name;
        self.sorting = false;
        self.explicit_list = false;
        self.stop_watcher();

        let Some(parent) = path.parent().map(Path::to_path_buf) else {
            self.dir = None;
            self.entries = vec![path];
            self.recompute_cached_index();
            return;
        };

        self.dir = Some(parent.clone());
        self.entries = vec![path];
        self.recompute_cached_index();

        // Async enumeration so opening the file never waits for a 10,000-file folder (Section 4.1).
        let tx = self.event_tx.clone();
        let dir_clone = parent.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let Ok(entries) = try_scan_media_folder(&dir_clone) else {
                return;
            };
            let _ = tx.send(FolderEvent::Enumerated {
                dir: dir_clone,
                entries,
                refresh: false,
            });
            if let Some(w) = wake {
                w();
            }
        });

        self.start_watcher(&parent);
    }

    /// Open an explicit list of files (e.g., multiple files dropped or passed on CLI).
    pub fn open_explicit_list(&mut self, mut paths: Vec<PathBuf>) {
        self.stop_watcher();
        self.order = FolderOrder::Name;
        self.sorting = false;
        self.explicit_list = true;
        self.dir = None;
        paths.retain(|p| p.is_file());
        self.current = paths.first().cloned();
        self.entries = paths;
        self.recompute_cached_index();
    }

    /// Poll background enumeration and debounced folder-watch events.
    /// Returns `true` if the current file disappeared from the folder.
    pub fn poll_events(&mut self) -> bool {
        let mut need_rescan = false;
        let mut current_removed = false;

        while let Ok(ev) = self.event_rx.try_recv() {
            match ev {
                FolderEvent::Sorted(generation, order, entries) => {
                    if order == self.order && self.sorting {
                        if self.generation == generation {
                            self.sorting = false;
                            self.apply_new_entries(entries);
                        } else {
                            self.sort(order)
                        }
                    }
                }
                FolderEvent::Enumerated {
                    dir,
                    entries,
                    refresh,
                } => {
                    if self.dir.as_ref() == Some(&dir) && !self.explicit_list {
                        let removed = self.apply_new_entries(entries);
                        current_removed |= refresh && removed;
                        if self.order != FolderOrder::Name {
                            self.sort(self.order)
                        }
                    }
                }
                FolderEvent::DirectoryChanged { dir } => {
                    if self.dir.as_ref() == Some(&dir) && !self.explicit_list {
                        need_rescan = true;
                    }
                }
            }
        }

        if need_rescan && self.last_refresh.elapsed() >= Duration::from_millis(200) {
            self.refresh_now();
        }
        current_removed
    }

    /// Refresh folder contents immediately (e.g., on window focus when monitor is unavailable).
    pub fn refresh_on_focus(&mut self) -> bool {
        if self.explicit_list || self.monitor_available {
            return false;
        }
        self.refresh_now()
    }

    /// Rescan the folder on a worker thread (a network folder can take seconds); the result
    /// arrives through `poll_events`, which reports a removed current file. Returns `false`.
    pub fn refresh_now(&mut self) -> bool {
        let Some(dir) = self.dir.clone() else {
            return false;
        };
        self.last_refresh = Instant::now();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            // A folder that can't be read right now (a network drive dropping out) says nothing
            // about the files in it: keep the last listing.
            let Ok(entries) = try_scan_media_folder(&dir) else {
                return;
            };
            let _ = tx.send(FolderEvent::Enumerated {
                dir,
                entries,
                refresh: true,
            });
            if let Some(w) = wake {
                w();
            }
        });
        false
    }

    /// Returns `true` when this listing is the one the current file went missing in; later ones
    /// without it aren't news.
    fn apply_new_entries(&mut self, entries: Vec<PathBuf>) -> bool {
        let had_current = self.current.is_some();
        let prev_idx = self.cached_index;
        self.entries = entries;
        self.recompute_cached_index();

        if !had_current {
            return false;
        }
        if self.cached_index.is_some() {
            return false;
        }
        // Current file disappeared: keep nearest neighbour available (Section 4.1).
        if let Some(old_i) = prev_idx
            && !self.entries.is_empty()
        {
            let nearest = old_i.min(self.entries.len() - 1);
            self.current = Some(self.entries[nearest].clone());
            self.cached_index = Some(nearest);
            self.generation = self.generation.wrapping_add(1);
        }
        prev_idx.is_some()
    }

    /// Drop a file vide itself deleted, without waiting for a rescan (explicit lists are never
    /// rescanned). The current file is unchanged unless it was the one removed.
    pub fn forget(&mut self, path: &Path) {
        let before = self.entries.len();
        self.entries.retain(|p| p != path);
        if self.entries.len() != before {
            if self.current.as_deref() == Some(path) {
                self.current = None;
            }
            self.recompute_cached_index();
            self.generation = self.generation.wrapping_add(1);
        }
    }

    pub fn current(&self) -> Option<&PathBuf> {
        self.current.as_ref()
    }

    pub fn entries(&self) -> &[PathBuf] {
        &self.entries
    }

    /// O(1) zero-syscall cached index lookup.
    pub fn current_index(&self) -> Option<usize> {
        self.cached_index
    }

    pub fn previous(&self, wrap: bool) -> Option<&PathBuf> {
        if self.entries.len() < 2 {
            return None;
        }
        let idx = self.current_index()?;
        if idx > 0 {
            self.entries.get(idx - 1)
        } else if wrap {
            self.entries.last()
        } else {
            None
        }
    }

    pub fn next(&self, wrap: bool) -> Option<&PathBuf> {
        if self.entries.len() < 2 {
            return None;
        }
        let idx = self.current_index()?;
        if idx + 1 < self.entries.len() {
            self.entries.get(idx + 1)
        } else if wrap {
            self.entries.first()
        } else {
            None
        }
    }

    pub fn prev_tooltip(&self, wrap: bool) -> Option<String> {
        self.previous(wrap)
            .map(|p| format!("Previous: {}", file_name_str(p)))
    }

    pub fn next_tooltip(&self, wrap: bool) -> Option<String> {
        self.next(wrap)
            .map(|p| format!("Next: {}", file_name_str(p)))
    }

    pub fn position_display(&self) -> Option<String> {
        let idx = self.current_index()?;
        if self.entries.len() <= 1 {
            return None;
        }
        Some(format!("{} / {}", idx + 1, self.entries.len()))
    }

    fn start_watcher(&mut self, dir: &Path) {
        let stop = Arc::new(AtomicBool::new(false));
        self.watcher_stop = stop.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let dir_owned = dir.to_path_buf();

        let (raw_tx, raw_rx) = bounded::<()>(8);
        let watcher_res = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if res.is_ok() {
                let _ = raw_tx.try_send(());
            }
        });

        match watcher_res {
            Ok(mut w) => {
                if w.watch(dir, RecursiveMode::NonRecursive).is_ok() {
                    self.watcher = Some(w);
                    self.monitor_available = true;
                    // Debounce thread (~200 ms per Section 4.1). Sleeps until an event; ends
                    // when the watcher (and with it `raw_tx`) is dropped.
                    std::thread::spawn(move || {
                        while !stop.load(AtomicOrdering::Relaxed) {
                            match raw_rx.recv() {
                                Ok(()) => {
                                    // Coalesce burst of FS events over 200ms
                                    let deadline = Instant::now() + Duration::from_millis(200);
                                    while let Some(rem) =
                                        deadline.checked_duration_since(Instant::now())
                                    {
                                        if raw_rx.recv_timeout(rem).is_err() {
                                            break;
                                        }
                                    }
                                    if !stop.load(AtomicOrdering::Relaxed) {
                                        let _ = tx.try_send(FolderEvent::DirectoryChanged {
                                            dir: dir_owned.clone(),
                                        });
                                        if let Some(w) = &wake {
                                            w();
                                        }
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                    });
                } else {
                    self.monitor_available = false;
                }
            }
            Err(_) => {
                self.monitor_available = false;
            }
        }
    }

    fn stop_watcher(&mut self) {
        self.watcher_stop.store(true, AtomicOrdering::Relaxed);
        self.watcher = None;
        self.monitor_available = false;
    }
}

impl Drop for FolderContext {
    fn drop(&mut self) {
        self.stop_watcher();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorting_preserves_the_current_file_and_ignores_superseded_results() {
        let mut folder = FolderContext::new();
        let root = std::env::temp_dir().join(format!("vide-sort-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let items = ["clip10.mp4", "clip2.mp4", "clip3.mp4"].map(|p| root.join(p));
        for (i, path) in items.iter().enumerate() {
            std::fs::write(path, vec![0; i + 1]).unwrap();
        }
        folder.open_explicit_list(items.to_vec());
        folder.select(&items[1]);
        let wait = |folder: &mut FolderContext| {
            let deadline = Instant::now() + Duration::from_secs(3);
            while folder.sorting {
                folder.poll_events();
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(folder.current(), Some(&items[1]));
            assert_eq!(folder.entries()[folder.current_index().unwrap()], items[1]);
        };
        folder.sort(FolderOrder::Size);
        wait(&mut folder);
        assert_eq!(folder.entries()[0], items[2]);
        folder.sort(FolderOrder::Date);
        folder.sort(FolderOrder::Shuffle(123));
        wait(&mut folder);
        let shuffled = folder.entries().to_vec();
        folder.sort(FolderOrder::Name);
        wait(&mut folder);
        assert_eq!(folder.entries()[0], items[1]);
        folder.sort(FolderOrder::Shuffle(123));
        wait(&mut folder);
        assert_eq!(folder.entries(), shuffled);
        for path in items {
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn a_missing_current_file_is_reported_once_and_an_unreadable_folder_never() {
        let root = std::env::temp_dir().join(format!("vide-removed-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let file = root.join("only.mp4");
        std::fs::write(&file, b"x").unwrap();

        let mut folder = FolderContext::new();
        folder.dir = Some(root.clone());
        folder.entries = vec![file.clone()];
        folder.current = Some(file.clone());
        folder.recompute_cached_index();
        let refresh = |folder: &mut FolderContext| {
            folder.refresh_now();
            let deadline = Instant::now() + Duration::from_millis(300);
            let mut removed = 0;
            while Instant::now() < deadline {
                removed += folder.poll_events() as u32;
                std::thread::sleep(Duration::from_millis(5));
            }
            removed
        };
        assert_eq!(refresh(&mut folder), 0);

        std::fs::remove_file(&file).unwrap();
        assert_eq!(refresh(&mut folder), 1);
        assert_eq!(refresh(&mut folder), 0, "reported again");
        // Put back (an editor replacing it), it is the current file again.
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(refresh(&mut folder), 0);
        assert_eq!(folder.current_index(), Some(0));

        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(refresh(&mut folder), 0, "unreadable folder");
        assert_eq!(folder.current_index(), Some(0));
    }

    #[test]
    fn natural_sort_matches_explorer_ordering() {
        let mut names = vec![
            "clip10.mp4",
            "clip2.mp4",
            "Clip1.mp4",
            "clip20.mp4",
            "clip3.mp4",
            "alpha_02.mkv",
            "alpha_10.mkv",
            "alpha_1.mkv",
        ];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            vec![
                "alpha_1.mkv",
                "alpha_02.mkv",
                "alpha_10.mkv",
                "Clip1.mp4",
                "clip2.mp4",
                "clip3.mp4",
                "clip10.mp4",
                "clip20.mp4",
            ]
        );
    }

    #[test]
    fn natural_sort_handles_huge_numbers_without_overflow() {
        assert_eq!(
            natural_cmp(
                "vid_999999999999999999999999.mp4",
                "vid_1000000000000000000000000.mp4"
            ),
            Ordering::Less
        );
    }

    #[test]
    fn folder_context_arrows_hide_at_ends_and_wrap_when_enabled() {
        let mut ctx = FolderContext::new();
        ctx.entries = vec![
            PathBuf::from("a.mp4"),
            PathBuf::from("b.mp4"),
            PathBuf::from("c.mp4"),
        ];
        ctx.current = Some(PathBuf::from("a.mp4"));
        ctx.recompute_cached_index();
        assert!(ctx.previous(false).is_none());
        assert_eq!(ctx.previous(true), Some(&PathBuf::from("c.mp4")));
        assert_eq!(ctx.next(false), Some(&PathBuf::from("b.mp4")));

        ctx.current = Some(PathBuf::from("c.mp4"));
        ctx.recompute_cached_index();
        assert!(ctx.next(false).is_none());
        assert_eq!(ctx.next(true), Some(&PathBuf::from("a.mp4")));
        assert_eq!(ctx.previous(false), Some(&PathBuf::from("b.mp4")));
    }

    /// After a delete, vide has already moved on to the next file; forgetting the deleted one
    /// keeps that file current and closes the gap.
    #[test]
    fn forget_removes_a_deleted_entry_and_keeps_current() {
        let mut ctx = FolderContext::new();
        ctx.entries = vec![
            PathBuf::from("a.mp4"),
            PathBuf::from("b.mp4"),
            PathBuf::from("c.mp4"),
        ];
        ctx.current = Some(PathBuf::from("c.mp4"));
        ctx.recompute_cached_index();
        ctx.forget(Path::new("b.mp4"));
        assert_eq!(ctx.entries().len(), 2);
        assert_eq!(ctx.current_index(), Some(1));
        assert_eq!(ctx.previous(false), Some(&PathBuf::from("a.mp4")));

        ctx.forget(Path::new("c.mp4"));
        assert!(ctx.current().is_none());
        assert!(ctx.current_index().is_none());
    }
}
