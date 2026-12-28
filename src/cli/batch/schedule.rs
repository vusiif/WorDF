//! Batch admission based on estimated memory per document.
//! License: GPL-3.0-or-later

use std::fs::{self, OpenOptions};
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use wordf::format::{
    MAX_DOCX_ENTRIES, MAX_DOCX_TOTAL_UNCOMPRESSED_BYTES, MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS,
    MAX_INPUT_BYTES, ZIP_MAGIC,
};
use zip::ZipArchive;

use super::image_memory::{DrawingExtents, Png};
use super::paths::BatchItemPlan;

const MIB: u64 = 1024 * 1024;
const WORKER_OVERHEAD: u64 = 16 * MIB;
const IMAGE_HEADER_BYTES: u64 = 64 * 1024;

fn estimate_docx_memory(path: &Path) -> Option<u64> {
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    let file_bytes = metadata.len();
    if !metadata.is_file() || file_bytes > MAX_INPUT_BYTES as u64 {
        return None;
    }
    let mut reader = BufReader::new(file);
    let mut magic = [0; ZIP_MAGIC.len()];
    reader.read_exact(&mut magic).ok()?;
    if magic != ZIP_MAGIC {
        return None;
    }

    let mut archive = ZipArchive::new(reader).ok()?;
    if archive.len() > MAX_DOCX_ENTRIES {
        return None;
    }
    let mut expanded_bytes = 0u64;
    let mut other_image_bytes = 0u64;
    let mut pngs = Vec::new();
    let mut drawings = DrawingExtents::new();
    let mut prefix = Vec::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index).ok()?;
        let entry_size = entry.size();
        expanded_bytes = expanded_bytes.checked_add(entry_size)?;
        if expanded_bytes > MAX_DOCX_TOTAL_UNCOMPRESSED_BYTES {
            return None;
        }

        // Probe every part. Image relationships need not target word/media.
        let is_xml = entry
            .name()
            .ok()?
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("xml"));
        prefix.clear();
        entry
            .take(IMAGE_HEADER_BYTES)
            .read_to_end(&mut prefix)
            .ok()?;
        if let Ok(image_type) = imagesize::image_type(&prefix) {
            let dimensions = imagesize::blob_size(&prefix).ok()?;
            let pixels = dimensions.width.checked_mul(dimensions.height)?;
            if pixels > MAX_IMAGE_PIXELS
                || dimensions.width > MAX_IMAGE_DIMENSION
                || dimensions.height > MAX_IMAGE_DIMENSION
            {
                return None;
            }
            if matches!(image_type, imagesize::ImageType::Png) {
                pngs.push(Png {
                    width: dimensions.width as u64,
                    height: dimensions.height as u64,
                    depth: *prefix.get(24)?,
                });
            } else {
                other_image_bytes += pixels as u64 * 8;
            }
        } else if is_xml {
            drawings.observe_xml(&prefix, prefix.len() as u64 == entry_size);
        }
    }
    Some(
        WORKER_OVERHEAD
            + 2 * file_bytes
            + 2 * expanded_bytes
            + drawings.png_bytes(&pngs, other_image_bytes),
    )
}

#[derive(Default)]
struct ScheduleState {
    next: usize,
    reserved: u64,
}

pub(super) struct Schedule<'a> {
    total: usize,
    limit: u64,
    costs: Vec<u64>,
    interrupted: &'a AtomicBool,
    state: Mutex<ScheduleState>,
    released: Condvar,
}

impl<'a> Schedule<'a> {
    pub(super) fn new(
        items: &[BatchItemPlan],
        limit: Option<u64>,
        interrupted: &'a AtomicBool,
    ) -> Self {
        let costs = limit.map_or_else(Vec::new, |limit| {
            items
                .iter()
                .take_while(|_| !interrupted.load(Ordering::Relaxed))
                .map(|item| {
                    // Treat opaque inputs and documents larger than the budget as exclusive jobs.
                    estimate_docx_memory(&item.input_path)
                        .unwrap_or(limit)
                        .min(limit)
                })
                .collect()
        });
        Self {
            total: items.len(),
            limit: limit.unwrap_or_default(),
            costs,
            interrupted,
            state: Mutex::default(),
            released: Condvar::new(),
        }
    }

    pub(super) fn next(&self, mut budget_wait: Option<&mut Duration>) -> Option<Slot<'_, 'a>> {
        let mut state = self.state.lock().unwrap();
        while state.next < self.total && !self.interrupted.load(Ordering::Relaxed) {
            let index = state.next;
            let cost = self.costs.get(index).copied().unwrap_or_default();
            if cost <= self.limit - state.reserved {
                state.next += 1;
                state.reserved += cost;
                return Some(Slot {
                    schedule: self,
                    index,
                    cost,
                });
            }
            let started = budget_wait.as_ref().map(|_| Instant::now());
            state = self.released.wait(state).unwrap();
            if let Some((elapsed, started)) = budget_wait.as_deref_mut().zip(started) {
                *elapsed += started.elapsed();
            }
        }
        None
    }
}

pub(super) struct Slot<'a, 'interrupt> {
    schedule: &'a Schedule<'interrupt>,
    pub(super) index: usize,
    cost: u64,
}

impl Drop for Slot<'_, '_> {
    fn drop(&mut self) {
        if self.cost != 0 {
            self.schedule.state.lock().unwrap().reserved -= self.cost;
            self.schedule.released.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn full_budget_job_waits_for_all_reservations() {
        let schedule = Schedule {
            total: 4,
            limit: 100,
            costs: vec![60, 40, 100, 10],
            interrupted: &AtomicBool::new(false),
            state: Mutex::default(),
            released: Condvar::new(),
        };

        thread::scope(|scope| {
            let first = schedule.next(None).unwrap();
            let second = schedule.next(None).unwrap();
            assert_eq!((first.index, second.index), (0, 1));

            let (started, pending) = mpsc::channel();
            let (claimed, result) = mpsc::channel();
            let schedule = &schedule;
            scope.spawn(move || {
                started.send(()).unwrap();
                let exclusive = schedule.next(None).unwrap();
                claimed.send(exclusive.index).unwrap();
            });

            pending.recv().unwrap();
            drop(first);
            let before_release = result.recv_timeout(Duration::from_millis(25));
            drop(second);
            assert_eq!(before_release, Err(mpsc::RecvTimeoutError::Timeout));
            assert_eq!(result.recv().unwrap(), 2);
        });

        assert_eq!(schedule.next(None).unwrap().index, 3);
        assert!(schedule.next(None).is_none());
    }

    #[test]
    fn interruption_prevents_a_waiting_worker_from_claiming_the_next_job() {
        let interrupted = AtomicBool::new(false);
        let schedule = Schedule {
            total: 2,
            limit: 100,
            costs: vec![100, 100],
            interrupted: &interrupted,
            state: Mutex::default(),
            released: Condvar::new(),
        };

        thread::scope(|scope| {
            let active = schedule.next(None).unwrap();
            let (started, pending) = mpsc::channel();
            let schedule = &schedule;
            let waiting = scope.spawn(move || {
                started.send(()).unwrap();
                schedule.next(None).is_none()
            });

            pending.recv().unwrap();
            interrupted.store(true, Ordering::Relaxed);
            drop(active);
            assert!(waiting.join().unwrap());
        });
        assert_eq!(schedule.state.lock().unwrap().next, 1);
    }
}
