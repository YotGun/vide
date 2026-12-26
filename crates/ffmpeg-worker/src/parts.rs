//! Files that exports are put together from, kept for the next one.
//!
//! An exact cut spends nearly all of its time on the few frames before the first keyframe, and
//! which ones those are is known as soon as the marks are set. [`crate::prepare_export`] encodes
//! them then, and the export finds them here.
use crate::executor::ExportError;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tempfile::TempDir;

/// Finished parts to keep. Each is at most a few seconds of video.
const KEEP: usize = 8;

#[derive(Default)]
pub struct PartCache {
    parts: Mutex<Vec<Part>>,
    changed: Condvar,
}

struct Part {
    /// Everything the files depend on.
    key: String,
    /// How far the one who makes it is, as the bits of a fraction.
    progress: Arc<AtomicU32>,
    /// Its folder, when it is finished. Deleted when nobody uses it any more.
    folder: Option<Arc<TempDir>>,
}

impl PartCache {
    fn lock(&self) -> MutexGuard<'_, Vec<Part>> {
        self.parts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The folder with the part `key`. If there is none, `make` fills a new one; if somebody is
    /// about to do that already, wait for them.
    pub(crate) fn get(
        &self,
        key: &str,
        cancel: &AtomicBool,
        on_progress: &dyn Fn(f32),
        make: impl FnOnce(&Path, &dyn Fn(f32)) -> Result<(), ExportError>,
    ) -> Result<Arc<TempDir>, ExportError> {
        let progress = Arc::new(AtomicU32::new(0));
        let mut parts = self.lock();
        while let Some(part) = parts.iter().find(|p| p.key == key) {
            if let Some(folder) = &part.folder {
                return Ok(folder.clone());
            }
            if cancel.load(Ordering::Acquire) {
                return Err(ExportError::Cancelled);
            }
            on_progress(f32::from_bits(part.progress.load(Ordering::Relaxed)));
            let wait = self.changed.wait_timeout(parts, Duration::from_millis(25));
            parts = wait.unwrap_or_else(PoisonError::into_inner).0;
        }
        parts.push(Part {
            key: key.to_owned(),
            progress: progress.clone(),
            folder: None,
        });
        drop(parts);

        // However this ends, nobody may wait for it any longer.
        let unfinished = Unfinished { cache: self, key };
        let folder = tempfile::Builder::new().prefix("vide-part-").tempdir()?;
        make(folder.path(), &|done| {
            progress.store(done.to_bits(), Ordering::Relaxed);
            on_progress(done);
        })?;
        let folder = Arc::new(folder);
        let mut parts = self.lock();
        if let Some(part) = parts.iter_mut().find(|p| p.key == key) {
            part.folder = Some(folder.clone());
        }
        let finished = parts.iter().filter(|p| p.folder.is_some()).count();
        if finished > KEEP
            && let Some(oldest) = parts.iter().position(|p| p.folder.is_some())
        {
            parts.remove(oldest);
        }
        drop(parts);
        drop(unfinished);
        Ok(folder)
    }
}

/// Takes a part that never got finished out of the cache again.
struct Unfinished<'a> {
    cache: &'a PartCache,
    key: &'a str,
}

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        let mut parts = self.cache.lock();
        parts.retain(|p| p.key != self.key || p.folder.is_some());
        drop(parts);
        self.cache.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn get(cache: &PartCache, key: &str, made: &AtomicUsize) -> Result<Arc<TempDir>, ExportError> {
        cache.get(key, &AtomicBool::new(false), &|_| {}, |folder, _| {
            std::thread::sleep(Duration::from_millis(30));
            made.fetch_add(1, Ordering::Relaxed);
            std::fs::write(folder.join("part"), key)?;
            Ok(())
        })
    }

    #[test]
    fn a_part_is_made_once_for_everyone_who_wants_it() {
        let (cache, made) = (PartCache::default(), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let folder = get(&cache, "a", &made).unwrap();
                    let text = std::fs::read_to_string(folder.path().join("part")).unwrap();
                    assert_eq!(text, "a");
                });
            }
        });
        assert_eq!(made.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_failed_part_is_made_again() {
        let (cache, made) = (PartCache::default(), AtomicUsize::new(0));
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let failing = scope.spawn(|| {
                cache.get("a", &cancel, &|_| {}, |_, _| {
                    std::thread::sleep(Duration::from_millis(60));
                    Err(ExportError::Cancelled)
                })
            });
            std::thread::sleep(Duration::from_millis(20));
            // Waits for the first one, then has to do it itself.
            assert!(get(&cache, "a", &made).is_ok());
            assert!(failing.join().unwrap().is_err());
        });
        assert_eq!(made.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn the_oldest_parts_are_deleted_once_nobody_uses_them() {
        let (cache, made) = (PartCache::default(), AtomicUsize::new(0));
        let used = get(&cache, "0", &made).unwrap();
        let unused = get(&cache, "1", &made).unwrap().path().to_path_buf();
        for i in 2..KEEP + 2 {
            get(&cache, &i.to_string(), &made).unwrap();
        }
        assert!(used.path().join("part").exists());
        assert!(!unused.exists());
        let path = used.path().to_path_buf();
        drop(used);
        assert!(!path.exists());
        assert_eq!(cache.lock().len(), KEEP);
        let last = get(&cache, &(KEEP + 1).to_string(), &made).unwrap();
        let path = last.path().to_path_buf();
        drop(last);
        assert!(path.exists());
        drop(cache);
        assert!(!path.exists());
    }
}
