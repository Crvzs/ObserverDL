//! Dynamic work-stealing byte-range segment scheduler.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use observerdl_core::model::SegmentState;

/// Work unit assigned to a single HTTP segment worker.
#[derive(Debug, Clone)]
pub struct SegmentWork {
    /// Stable segment index in the scheduler and SQLite `segments` table.
    pub index: u32,
    /// Inclusive starting byte offset of the segment.
    pub start_byte: u64,
    /// Shared inclusive ending byte offset; may shrink atomically if split by an idle worker.
    pub end_byte: Arc<AtomicU64>,
    /// Inclusive byte offset where fetching should begin (`start_byte + downloaded_bytes`).
    pub resume_from: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SegmentStatus {
    Pending,
    Active,
    Done,
}

struct SegmentEntry {
    index: u32,
    start_byte: u64,
    end_byte: Arc<AtomicU64>,
    downloaded_bytes: u64,
    status: SegmentStatus,
}

struct SchedulerInner {
    segments: Vec<SegmentEntry>,
    min_split_bytes: u64,
}

/// Thread-safe byte-range scheduler supporting initial partitioning, crash-resume,
/// failure requeuing, and midpoint work-stealing splits.
pub struct SegmentScheduler {
    inner: Mutex<SchedulerInner>,
}

impl SegmentScheduler {
    /// Creates a fresh scheduler partitioning `[0, total_bytes - 1]` across up to
    /// `initial_workers` segments, respecting `min_split_bytes`.
    pub fn new(total_bytes: u64, min_split_bytes: u64, initial_workers: usize) -> Self {
        let min_split = min_split_bytes.max(1);
        let mut segments = Vec::new();

        if total_bytes > 0 {
            let max_parts = (total_bytes / min_split).max(1) as usize;
            let parts = initial_workers.max(1).min(max_parts);
            let base = total_bytes / parts as u64;
            let remainder = total_bytes % parts as u64;

            let mut offset = 0u64;
            for i in 0..parts {
                let len = base + u64::from((i as u64) < remainder);
                let end = offset + len - 1;
                segments.push(SegmentEntry {
                    index: i as u32,
                    start_byte: offset,
                    end_byte: Arc::new(AtomicU64::new(end)),
                    downloaded_bytes: 0,
                    status: SegmentStatus::Pending,
                });
                offset = end + 1;
            }
        }

        Self {
            inner: Mutex::new(SchedulerInner {
                segments,
                min_split_bytes: min_split,
            }),
        }
    }

    /// Rebuilds a scheduler from persisted SQLite [`SegmentState`] checkpoints.
    pub fn from_saved(mut segments: Vec<SegmentState>, min_split_bytes: u64) -> Self {
        segments.sort_by_key(|s| s.index);
        let entries = segments
            .into_iter()
            .map(|seg| {
                let max_len = seg
                    .end_byte
                    .saturating_sub(seg.start_byte)
                    .saturating_add(1);
                let downloaded = seg.downloaded_bytes.min(max_len);
                let status = if seg.done || downloaded >= max_len {
                    SegmentStatus::Done
                } else {
                    SegmentStatus::Pending
                };
                SegmentEntry {
                    index: seg.index,
                    start_byte: seg.start_byte,
                    end_byte: Arc::new(AtomicU64::new(seg.end_byte)),
                    downloaded_bytes: downloaded,
                    status,
                }
            })
            .collect();

        Self {
            inner: Mutex::new(SchedulerInner {
                segments: entries,
                min_split_bytes: min_split_bytes.max(1),
            }),
        }
    }

    /// Assigns the next pending segment, or splits the largest active segment at its
    /// midpoint if it has at least `2 * min_split_bytes` remaining.
    pub fn next_work(&self) -> Option<SegmentWork> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        for seg in &mut inner.segments {
            if seg.status == SegmentStatus::Pending {
                let end = seg.end_byte.load(Ordering::SeqCst);
                let resume_from = seg.start_byte.saturating_add(seg.downloaded_bytes);
                if resume_from > end {
                    seg.status = SegmentStatus::Done;
                    continue;
                }
                seg.status = SegmentStatus::Active;
                return Some(SegmentWork {
                    index: seg.index,
                    start_byte: seg.start_byte,
                    end_byte: Arc::clone(&seg.end_byte),
                    resume_from,
                });
            }
        }

        let min_two_halves = inner.min_split_bytes.saturating_mul(2);
        let mut best_pos: Option<usize> = None;
        let mut best_remaining = 0u64;

        for (pos, seg) in inner.segments.iter().enumerate() {
            if seg.status != SegmentStatus::Active {
                continue;
            }
            let cursor = seg.start_byte.saturating_add(seg.downloaded_bytes);
            let end = seg.end_byte.load(Ordering::SeqCst);
            let remaining = if end >= cursor { end - cursor + 1 } else { 0 };
            if remaining >= min_two_halves && remaining > best_remaining {
                best_remaining = remaining;
                best_pos = Some(pos);
            }
        }

        let pos = best_pos?;
        let next_index = inner
            .segments
            .iter()
            .map(|s| s.index)
            .max()
            .map_or(0, |m| m + 1);

        let (mid, old_end) = {
            let victim = &inner.segments[pos];
            let cursor = victim.start_byte.saturating_add(victim.downloaded_bytes);
            let old_end = victim.end_byte.load(Ordering::SeqCst);
            let remaining = old_end - cursor + 1;
            let mid = cursor + (remaining / 2);
            victim.end_byte.store(mid - 1, Ordering::SeqCst);
            (mid, old_end)
        };

        let new_end = Arc::new(AtomicU64::new(old_end));
        inner.segments.push(SegmentEntry {
            index: next_index,
            start_byte: mid,
            end_byte: Arc::clone(&new_end),
            downloaded_bytes: 0,
            status: SegmentStatus::Active,
        });

        Some(SegmentWork {
            index: next_index,
            start_byte: mid,
            end_byte: new_end,
            resume_from: mid,
        })
    }

    /// Advances the durable byte count recorded for segment `index`.
    pub fn record_progress(&self, index: u32, delta: u64) {
        if delta == 0 {
            return;
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(seg) = inner.segments.iter_mut().find(|s| s.index == index) {
            let end = seg.end_byte.load(Ordering::SeqCst);
            let max_len = end.saturating_sub(seg.start_byte).saturating_add(1);
            seg.downloaded_bytes = seg.downloaded_bytes.saturating_add(delta).min(max_len);
        }
    }

    /// Marks segment `index` as completed.
    pub fn mark_done(&self, index: u32) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(seg) = inner.segments.iter_mut().find(|s| s.index == index) {
            seg.status = SegmentStatus::Done;
        }
    }

    /// Returns an incomplete segment back to `Pending` so another attempt resumes from
    /// `start_byte + downloaded_bytes`.
    pub fn requeue_remaining(&self, index: u32) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(seg) = inner.segments.iter_mut().find(|s| s.index == index) {
            if seg.status == SegmentStatus::Done {
                return;
            }
            let end = seg.end_byte.load(Ordering::SeqCst);
            let max_len = end.saturating_sub(seg.start_byte).saturating_add(1);
            if seg.downloaded_bytes >= max_len {
                seg.status = SegmentStatus::Done;
            } else {
                seg.status = SegmentStatus::Pending;
            }
        }
    }

    /// Returns a consistent checkpoint snapshot of all segments.
    pub fn snapshot(&self) -> Vec<SegmentState> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner
            .segments
            .iter()
            .map(|s| SegmentState {
                index: s.index,
                start_byte: s.start_byte,
                end_byte: s.end_byte.load(Ordering::SeqCst),
                downloaded_bytes: s.downloaded_bytes,
                done: s.status == SegmentStatus::Done,
            })
            .collect()
    }

    /// Returns `true` if any segment is currently `Pending` and waiting for a worker.
    pub(crate) fn has_pending(&self) -> bool {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner
            .segments
            .iter()
            .any(|s| s.status == SegmentStatus::Pending)
    }

    /// Returns `true` when every segment has reached `Done`.
    pub(crate) fn is_all_done(&self) -> bool {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner
            .segments
            .iter()
            .all(|s| s.status == SegmentStatus::Done)
    }

    /// Returns the total number of downloaded bytes across all segments.
    pub(crate) fn total_downloaded(&self) -> u64 {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.segments.iter().map(|s| s.downloaded_bytes).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scheduler_splits_largest_active_segment_and_resumes() {
        let sched = SegmentScheduler::new(4_000, 500, 1);
        let w0 = sched.next_work().expect("initial work");
        assert_eq!(w0.index, 0);
        assert_eq!(w0.start_byte, 0);
        assert_eq!(w0.end_byte.load(Ordering::SeqCst), 3_999);

        sched.record_progress(w0.index, 1_000);

        let w1 = sched.next_work().expect("split second half");
        assert_eq!(w1.index, 1);
        assert_eq!(w0.end_byte.load(Ordering::SeqCst), 2_499);
        assert_eq!(w1.start_byte, 2_500);
        assert_eq!(w1.end_byte.load(Ordering::SeqCst), 3_999);

        // Requeue w1 after partial progress and verify resume offset.
        sched.record_progress(w1.index, 300);
        sched.requeue_remaining(w1.index);
        let resumed = sched.next_work().expect("requeued work");
        assert_eq!(resumed.index, 1);
        assert_eq!(resumed.resume_from, 2_800);

        let snap = sched.snapshot();
        let rebuilt = SegmentScheduler::from_saved(snap, 500);
        let next = rebuilt.next_work().expect("resumed from snapshot");
        assert_eq!(next.resume_from, 1_000);
    }
}
