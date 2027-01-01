//! The screenshot jobs between the trace writer and the camera, and how each job's result comes
//! back.
//!
//! ```text
//!  op ends (rule) ─▶ writer ─ ShotJob {op, tab, path, answer} ─▶ ShotJobs ─▶ camera
//!  run ends ─▶ writer: a job per touched tab whose last op got none ─┘          │ writes the
//!                      and that has no job out on it                            │ JPEG at path
//!  writer ◀─ ShotAnswer::send(Shot), or its drop ◀───────────────────────────────┘
//!    stores the answer's state in its next batch, and marks the run complete once the run has
//!    ended and none of its jobs is unanswered
//! ```
//!
//! Every job gets exactly one answer, and the type enforces it: [`ShotAnswer::send`] consumes the
//! answer, and an answer dropped unsent answers [`Shot::Dropped`]. A job the camera drops,
//! gives up on, never reads, or loses to a panic still answers. The writer holds a run
//! incomplete until every job it made for the run is answered, so one lost answer would hold the
//! run incomplete for the life of the process.
//!
//! The queue is bounded (`NEO_TRACE_SCREENSHOT_QUEUE`, default 64; `NEO_TRACE_BOUNDS=legacy` or
//! capacity 0 restores the unbounded queue). A job the writer cannot enqueue because the camera
//! is behind answers [`Shot::Dropped`] immediately, so a burst of per-operation screenshots
//! cannot grow writer memory and still settles its run.
//!
//! Answers travel on the writer's own command queue, behind whatever was sent before them, so a
//! flush after an answer finds it stored.

use crate::{OperationId, ReplayPictures, ReplayWriter, TraceSink};
use browseros_core::TabId;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use tokio::sync::mpsc;

/// Jobs a bounded queue holds before a new job answers `Dropped` instead.
const DEFAULT_CAPACITY: usize = 64;

/// Shared queue gauges, read through [`ShotQueue`] or the writer's counters.
pub(crate) struct ShotQueueStats {
    depth: AtomicUsize,
    capacity: usize,
    dropped: AtomicU64,
}

impl ShotQueueStats {
    fn new(capacity: usize) -> Self {
        Self {
            depth: AtomicUsize::new(0),
            capacity,
            dropped: AtomicU64::new(0),
        }
    }

    pub(crate) fn depth(&self) -> usize {
        self.depth.load(Ordering::Relaxed)
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    fn sent(&self) {
        self.depth.fetch_add(1, Ordering::Relaxed);
    }

    fn received(&self) {
        let _ = self
            .depth
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |depth| {
                depth.checked_sub(1)
            });
    }

    fn refused(&self) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }

    fn drained(&self) {
        self.depth.store(0, Ordering::Relaxed);
    }
}

/// The queue between the writer ([`ShotQueue`], given to
/// [`spawn_writer`](crate::spawn_writer)) and the camera ([`ShotJobs`]). Bounded by default
/// (`NEO_TRACE_SCREENSHOT_QUEUE`, 64 jobs): the writer never waits on the camera, and a job that
/// does not fit answers [`Shot::Dropped`] at once. `NEO_TRACE_BOUNDS=legacy` or a capacity of
/// `0` keeps the old unbounded queue.
#[must_use]
pub fn screenshot_queue() -> (ShotQueue, ShotJobs) {
    screenshot_queue_with_capacity(configured_capacity())
}

/// The bounded queue with an explicit capacity; `0` builds the legacy unbounded queue. Kept
/// crate-visible so tests can exercise a small bound without touching process environment.
pub(crate) fn screenshot_queue_with_capacity(capacity: usize) -> (ShotQueue, ShotJobs) {
    let stats = Arc::new(ShotQueueStats::new(capacity));
    if capacity == 0 {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            ShotQueue {
                jobs: ShotSender::Unbounded(tx),
                replay: None,
                stats: Arc::clone(&stats),
            },
            ShotJobs {
                jobs: ShotReceiver::Unbounded(rx),
                stats,
            },
        )
    } else {
        let (tx, rx) = mpsc::channel(capacity);
        (
            ShotQueue {
                jobs: ShotSender::Bounded(tx),
                replay: None,
                stats: Arc::clone(&stats),
            },
            ShotJobs {
                jobs: ShotReceiver::Bounded(rx),
                stats,
            },
        )
    }
}

fn bounds_legacy() -> bool {
    std::env::var("NEO_TRACE_BOUNDS")
        .is_ok_and(|value| value.trim().eq_ignore_ascii_case("legacy"))
}

fn configured_capacity() -> usize {
    const NAME: &str = "NEO_TRACE_SCREENSHOT_QUEUE";
    match std::env::var(NAME) {
        Ok(raw) => match parse_capacity(&raw) {
            Some(capacity) => capacity,
            None => {
                tracing::warn!(
                    value = %raw,
                    "NEO_TRACE_SCREENSHOT_QUEUE is not a job count; using the default"
                );
                if bounds_legacy() { 0 } else { DEFAULT_CAPACITY }
            }
        },
        Err(_) if bounds_legacy() => 0,
        Err(_) => DEFAULT_CAPACITY,
    }
}

/// A configured capacity: a plain count, `0` for the legacy unbounded queue.
fn parse_capacity(raw: &str) -> Option<usize> {
    raw.trim().parse::<usize>().ok()
}

enum ShotSender {
    Unbounded(mpsc::UnboundedSender<ShotJob>),
    Bounded(mpsc::Sender<ShotJob>),
}

enum ShotReceiver {
    Unbounded(mpsc::UnboundedReceiver<ShotJob>),
    Bounded(mpsc::Receiver<ShotJob>),
}

/// The writer's end of the queue.
pub struct ShotQueue {
    jobs: ShotSender,
    replay: Option<ReplayPictures>,
    stats: Arc<ShotQueueStats>,
}

impl ShotQueue {
    /// Route pictures to a host instead of keeping files beside the SDK trace.
    #[must_use]
    pub fn for_replay(mut self, pictures: ReplayPictures) -> Self {
        self.replay = Some(pictures);
        self
    }

    /// The configured job capacity; `0` means the legacy unbounded queue.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.stats.capacity()
    }

    /// Jobs currently waiting for the camera.
    #[must_use]
    pub fn depth(&self) -> usize {
        self.stats.depth()
    }

    /// Jobs refused because the queue was full or the camera had stopped.
    #[must_use]
    pub fn dropped_total(&self) -> u64 {
        self.stats.dropped()
    }

    pub(crate) fn stats_handle(&self) -> Arc<ShotQueueStats> {
        Arc::clone(&self.stats)
    }

    /// Hands `job` to the camera. A full queue, a closed camera or a gone replay route answers
    /// `Dropped` immediately: the answer travels on the writer's queue, so the run still
    /// settles and the writer never blocks.
    pub(crate) fn send(&self, mut job: ShotJob) {
        match &self.jobs {
            ShotSender::Unbounded(tx) => {
                if !prepare_replay(&self.replay, &mut job) {
                    self.stats.refused();
                    return;
                }
                match tx.send(job) {
                    Ok(()) => self.stats.sent(),
                    Err(_) => self.stats.refused(),
                }
            }
            ShotSender::Bounded(tx) => match tx.try_reserve() {
                Ok(permit) => {
                    if !prepare_replay(&self.replay, &mut job) {
                        self.stats.refused();
                        return;
                    }
                    self.stats.sent();
                    permit.send(job);
                }
                Err(mpsc::error::TrySendError::Full(_)) => {
                    self.stats.refused();
                    job.answer.send(Shot::Dropped);
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    self.stats.refused();
                    drop(job);
                }
            },
        }
    }
}

fn prepare_replay(replay: &Option<ReplayPictures>, job: &mut ShotJob) -> bool {
    let Some(pictures) = replay else {
        return true;
    };
    let Some(writer) = pictures.register(job.op) else {
        return false;
    };
    job.answer.replay = Some(writer);
    true
}

/// The camera's end of the queue. Dropping it drops every waiting job, and each answers
/// `Dropped`.
pub struct ShotJobs {
    jobs: ShotReceiver,
    stats: Arc<ShotQueueStats>,
}

impl ShotJobs {
    /// The next job; `None` once the writer has stopped.
    pub async fn recv(&mut self) -> Option<ShotJob> {
        let job = match &mut self.jobs {
            ShotReceiver::Unbounded(rx) => rx.recv().await,
            ShotReceiver::Bounded(rx) => rx.recv().await,
        };
        if job.is_some() {
            self.stats.received();
        }
        job
    }

    /// A job if one is waiting, so the camera can take in everything queued before it picks.
    pub fn try_recv(&mut self) -> Option<ShotJob> {
        let job = match &mut self.jobs {
            ShotReceiver::Unbounded(rx) => rx.try_recv().ok(),
            ShotReceiver::Bounded(rx) => rx.try_recv().ok(),
        };
        if job.is_some() {
            self.stats.received();
        }
        job
    }
}

impl Drop for ShotJobs {
    fn drop(&mut self) {
        self.stats.drained();
    }
}

/// One screenshot to take: the page in `tab` as it is now, stored at `path` as `op`'s.
#[derive(Debug)]
pub struct ShotJob {
    /// The operation the screenshot belongs to.
    pub op: OperationId,
    /// The tab to capture.
    pub tab: TabId,
    /// Where the camera writes the JPEG (`screenshots/<run>/<seq>.jpg` beside `trace.db`).
    pub path: PathBuf,
    /// How the camera reports what became of the job.
    pub answer: ShotAnswer,
}

/// What became of one job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shot {
    /// The JPEG is at the job's path.
    Taken {
        /// Its size, which the disk cap counts.
        bytes_len: u64,
    },
    /// The host owns the JPEG. The trace has no file to retain or expire.
    Transferred,
    /// No picture: too many newer jobs waited on its tab, the tab closed, or the capture failed
    /// or timed out on every attempt. Nothing was written, and the operation keeps no screenshot.
    Dropped,
    /// No picture on purpose: the tab took a host's private typing (claw-sdk's fill), whose
    /// values a picture would show, so the camera captured nothing or threw its capture away.
    /// Nothing was written; the operation's row records `withheld` in the picture's place.
    Withheld,
}

/// A job's reply. Exactly one [`Shot`] reaches the writer per answer: the one sent, or `Dropped`
/// when the answer is dropped unsent.
pub struct ShotAnswer {
    op: OperationId,
    /// `None` once answered.
    sink: Option<TraceSink>,
    replay: Option<ReplayWriter>,
}

impl ShotAnswer {
    pub(crate) fn new(op: OperationId, sink: TraceSink) -> Self {
        Self {
            op,
            sink: Some(sink),
            replay: None,
        }
    }

    /// The embedded host takes the JPEG directly. Standalone jobs use their file path.
    pub fn replay(&mut self) -> Option<ReplayWriter> {
        self.replay.take()
    }

    /// Reports what became of the job.
    pub fn send(mut self, shot: Shot) {
        self.answer(shot);
    }

    fn answer(&mut self, shot: Shot) {
        if let Some(sink) = self.sink.take() {
            sink.screenshot_answered(self.op, shot);
        }
    }
}

impl Drop for ShotAnswer {
    fn drop(&mut self) {
        self.answer(Shot::Dropped);
    }
}

impl fmt::Debug for ShotAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShotAnswer")
            .field("op", &self.op)
            .field("answered", &self.sink.is_none())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_CAPACITY, parse_capacity};

    #[test]
    fn a_configured_capacity_parses_counts_and_rejects_nonsense() {
        assert_eq!(parse_capacity("64"), Some(64));
        assert_eq!(parse_capacity(" 1 "), Some(1));
        assert_eq!(parse_capacity("0"), Some(0));
        assert_eq!(parse_capacity("-1"), None);
        assert_eq!(parse_capacity("lots"), None);
        assert_eq!(parse_capacity(""), None);
        assert_eq!(DEFAULT_CAPACITY, 64);
    }
}
