//! The capture connection: one CDP websocket shared by every running capture, separate from the
//! agent's. It attaches its own flat session per capture (CDP session ids belong to one socket)
//! and routes screencast frames to their capture by that session id.

use crate::{CaptureFailure, CaptureResult};
use browseros_cdp::{CdpEvent, SessionId, TargetedReceiver, TargetedRecvError};
use browseros_core::CdpConnection;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, broadcast};
use tokio_util::sync::CancellationToken;

use super::ports::CaptureTransport;

/// How often the link checks that its socket is still the one its sessions were attached on.
const WATCHDOG_INTERVAL: Duration = Duration::from_secs(1);
/// Frames queued for one capture session before the oldest is dropped
/// (`NEO_SCREENCAST_FRAME_QUEUE`).
const DEFAULT_FRAME_QUEUE_CAPACITY: usize = 8;
/// Approximate serialized bytes queued for one capture session (`NEO_SCREENCAST_FRAME_BYTES`;
/// `0` disables the byte cap).
const DEFAULT_FRAME_QUEUE_BYTES: usize = 8 * 1024 * 1024;

fn configured_queue_capacity() -> usize {
    static VALUE: OnceLock<usize> = OnceLock::new();
    (*VALUE.get_or_init(|| {
        std::env::var("NEO_SCREENCAST_FRAME_QUEUE")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(DEFAULT_FRAME_QUEUE_CAPACITY)
    }))
    .max(1)
}

fn configured_queue_bytes() -> usize {
    static VALUE: OnceLock<usize> = OnceLock::new();
    *VALUE.get_or_init(|| {
        let Ok(raw) = std::env::var("NEO_SCREENCAST_FRAME_BYTES") else {
            return DEFAULT_FRAME_QUEUE_BYTES;
        };
        let trimmed = raw.trim().to_ascii_lowercase();
        [
            ("gib", 1024 * 1024 * 1024),
            ("gb", 1024 * 1024 * 1024),
            ("g", 1024 * 1024 * 1024),
            ("mib", 1024 * 1024),
            ("mb", 1024 * 1024),
            ("m", 1024 * 1024),
            ("kib", 1024),
            ("kb", 1024),
            ("k", 1024),
            ("", 1),
        ]
        .into_iter()
        .find_map(|(suffix, multiplier)| {
            trimmed.strip_suffix(suffix).and_then(|digits| {
                digits
                    .trim_end()
                    .parse::<usize>()
                    .ok()
                    .and_then(|value| value.checked_mul(multiplier))
            })
        })
        .unwrap_or(DEFAULT_FRAME_QUEUE_BYTES)
    })
}

fn frame_value_bytes(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(0, |encoded| encoded.len())
}

/// Aggregate screencast frame-queue counters shared by every session slot on one link.
#[derive(Debug, Default)]
struct FrameStats {
    queued_frames: AtomicUsize,
    queued_bytes: AtomicUsize,
    dropped: AtomicU64,
}

/// A capture session's bounded latest-frame mailbox. Frames are latest-only for viewers, so a
/// full or over-budget queue drops the oldest before retaining the newest.
struct FrameSlot {
    state: Mutex<FrameSlotState>,
    notify: Notify,
    capacity: usize,
    max_bytes: usize,
    stats: Arc<FrameStats>,
}

struct FrameSlotState {
    queue: VecDeque<(Value, usize)>,
    bytes: usize,
    closed: bool,
}

impl FrameSlot {
    fn new(stats: Arc<FrameStats>) -> Arc<Self> {
        Self::with_limits(
            stats,
            configured_queue_capacity(),
            configured_queue_bytes(),
        )
    }

    fn with_limits(stats: Arc<FrameStats>, capacity: usize, max_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FrameSlotState {
                queue: VecDeque::new(),
                bytes: 0,
                closed: false,
            }),
            notify: Notify::new(),
            capacity: capacity.max(1),
            max_bytes,
            stats,
        })
    }

    fn push(&self, value: Value) {
        let bytes = frame_value_bytes(&value);
        let mut dropped = 0usize;
        let mut removed_bytes = 0usize;
        {
            let mut state = lock(&self.state);
            if state.closed {
                return;
            }
            if self.max_bytes > 0 && bytes > self.max_bytes {
                // One frame larger than the whole stream budget is not retained.
                self.stats.dropped.fetch_add(1, Ordering::Relaxed);
                drop(state);
                self.notify.notify_one();
                return;
            }
            while state.queue.len() >= self.capacity {
                if let Some((_, old_bytes)) = state.queue.pop_front() {
                    state.bytes = state.bytes.saturating_sub(old_bytes);
                    removed_bytes = removed_bytes.saturating_add(old_bytes);
                    dropped += 1;
                }
            }
            while self.max_bytes > 0
                && !state.queue.is_empty()
                && state.bytes.saturating_add(bytes) > self.max_bytes
            {
                if let Some((_, old_bytes)) = state.queue.pop_front() {
                    state.bytes = state.bytes.saturating_sub(old_bytes);
                    removed_bytes = removed_bytes.saturating_add(old_bytes);
                    dropped += 1;
                }
            }
            state.queue.push_back((value, bytes));
            state.bytes = state.bytes.saturating_add(bytes);
            self.stats.queued_frames.fetch_add(1, Ordering::Relaxed);
            self.stats.queued_bytes.fetch_add(bytes, Ordering::Relaxed);
            if dropped > 0 {
                self.stats
                    .queued_frames
                    .fetch_sub(dropped, Ordering::Relaxed);
                self.stats
                    .queued_bytes
                    .fetch_sub(removed_bytes, Ordering::Relaxed);
                self.stats.dropped.fetch_add(
                    u64::try_from(dropped).unwrap_or(u64::MAX),
                    Ordering::Relaxed,
                );
            }
        }
        self.notify.notify_one();
    }

    fn pop(&self) -> Option<Value> {
        let mut state = lock(&self.state);
        let (value, bytes) = state.queue.pop_front()?;
        state.bytes = state.bytes.saturating_sub(bytes);
        self.stats.queued_frames.fetch_sub(1, Ordering::Relaxed);
        self.stats.queued_bytes.fetch_sub(bytes, Ordering::Relaxed);
        Some(value)
    }

    fn close(&self) {
        let mut state = lock(&self.state);
        if state.closed {
            return;
        }
        state.closed = true;
        let drained = state.queue.len();
        let bytes = state.bytes;
        state.queue.clear();
        state.bytes = 0;
        if drained > 0 {
            self.stats
                .queued_frames
                .fetch_sub(drained, Ordering::Relaxed);
            self.stats.queued_bytes.fetch_sub(bytes, Ordering::Relaxed);
        }
        drop(state);
        // Wake a current waiter and store a permit for a reader that checked `closed` just
        // before this call and has not awaited `notified` yet.
        self.notify.notify_waiters();
        self.notify.notify_one();
    }

    async fn recv(&self) -> Option<Value> {
        loop {
            if let Some(value) = self.pop() {
                return Some(value);
            }
            if lock(&self.state).closed {
                return None;
            }
            self.notify.notified().await;
        }
    }
}

/// A capture's frame receiver. Frames are latest-only; dropping the receiver stops reading and
/// [`Link::release`] or a detach closes the slot.
pub(super) struct FrameReceiver {
    slot: Arc<FrameSlot>,
}

impl FrameReceiver {
    pub(super) async fn recv(&mut self) -> Option<Value> {
        self.slot.recv().await
    }
}

pub(super) struct Link {
    cdp: Arc<dyn CdpConnection>,
    /// Flat session ids are valid only on the socket generation they were attached on.
    epoch: u64,
    frames: Mutex<HashMap<String, Arc<FrameSlot>>>,
    frame_stats: Arc<FrameStats>,
    detached: Mutex<HashMap<String, CancellationToken>>,
    /// Cancelled once the socket dropped or reconnected: every capture on it must end, and the
    /// hub opens a new link for the next one.
    pub(super) broken: CancellationToken,
}

/// A capture's own CDP session on one tab.
pub(super) struct Attached {
    pub(super) id: SessionId,
    /// Cancelled when the browser detaches the session, which is how a closed tab shows up.
    pub(super) detached: CancellationToken,
}

impl Link {
    pub(super) async fn open(
        transport: &dyn CaptureTransport,
        shutdown: CancellationToken,
    ) -> CaptureResult<Arc<Self>> {
        let cdp = transport.connect().await?;
        // Frames bypass the client's broadcast ring: at several per second and up to ~100 KB
        // each, that ring would hold hundreds of them.
        let frames = cdp.events_targeted_bounded("Page.screencastFrame");
        let events = cdp.events();
        let link = Arc::new(Self {
            epoch: cdp.connection_epoch(),
            cdp,
            frames: Mutex::new(HashMap::new()),
            frame_stats: Arc::new(FrameStats::default()),
            detached: Mutex::new(HashMap::new()),
            broken: shutdown.child_token(),
        });
        tokio::spawn(route_frames(link.clone(), frames));
        tokio::spawn(watch_detaches(link.clone(), events));
        tokio::spawn(watchdog(link.clone()));
        Ok(link)
    }

    pub(super) async fn attach(&self, target_id: &str) -> CaptureResult<Attached> {
        let reply = self
            .call(
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
                None,
            )
            .await?;
        let id = reply
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| CaptureFailure::new("attachToTarget returned no sessionId".into()))?;
        let detached = self.broken.child_token();
        lock(&self.detached).insert(id.to_string(), detached.clone());
        Ok(Attached {
            id: SessionId::from(id),
            detached,
        })
    }

    /// Screencast frames for one attached session. Register before starting the screencast.
    pub(super) fn frames(&self, session: &Attached) -> FrameReceiver {
        let slot = FrameSlot::new(Arc::clone(&self.frame_stats));
        let previous = lock(&self.frames).insert(session.id.0.clone(), Arc::clone(&slot));
        if let Some(previous) = previous {
            previous.close();
        }
        FrameReceiver { slot }
    }

    /// Drops a session's frame mailbox and wakes its reader, e.g. on detach or release.
    fn close_frames(&self, session_id: &str) {
        if let Some(slot) = lock(&self.frames).remove(session_id) {
            slot.close();
        }
    }

    fn close_all_frames(&self) {
        let slots: Vec<Arc<FrameSlot>> = lock(&self.frames).drain().map(|(_, slot)| slot).collect();
        for slot in slots {
            slot.close();
        }
    }

    /// Current aggregate frame-queue depth (frames, bytes) and dropped-frame count.
    pub(super) fn frame_queue_stats(&self) -> (usize, usize, u64) {
        (
            self.frame_stats.queued_frames.load(Ordering::Relaxed),
            self.frame_stats.queued_bytes.load(Ordering::Relaxed),
            self.frame_stats.dropped.load(Ordering::Relaxed),
        )
    }

    pub(super) async fn send(
        &self,
        method: &str,
        params: Value,
        session: &Attached,
    ) -> CaptureResult<Value> {
        self.call(method, params, Some(&session.id)).await
    }

    /// Forgets the session and detaches it; best effort, the tab may already be gone.
    pub(super) async fn release(&self, session: &Attached) {
        self.close_frames(&session.id.0);
        lock(&self.detached).remove(&session.id.0);
        let _ = self
            .call(
                "Target.detachFromTarget",
                json!({ "sessionId": session.id.0 }),
                None,
            )
            .await;
    }

    async fn call(
        &self,
        method: &str,
        params: Value,
        session: Option<&SessionId>,
    ) -> CaptureResult<Value> {
        self.cdp
            .send(method, params, session)
            .await
            .map_err(|error| CaptureFailure::new(format!("{method}: {error}")))
    }
}

async fn route_frames(link: Arc<Link>, mut frames: TargetedReceiver) {
    loop {
        let received = tokio::select! {
            () = link.broken.cancelled() => {
                link.close_all_frames();
                return;
            }
            event = frames.recv() => event,
        };
        let event = match received {
            Ok(event) => event,
            Err(TargetedRecvError::Lagged { dropped }) => {
                // A bounded frame subscriber that fell behind closes after reporting how many
                // frames it lost. Frames are latest-only for viewers; resubscribing resumes
                // delivery at the next frame without blocking the CDP reader.
                link.frame_stats
                    .dropped
                    .fetch_add(dropped, Ordering::Relaxed);
                frames = link.cdp.events_targeted_bounded("Page.screencastFrame");
                continue;
            }
            Err(TargetedRecvError::Closed) => {
                link.close_all_frames();
                link.broken.cancel();
                return;
            }
        };
        let Some(session_id) = event.session_id else {
            continue;
        };
        let slot = lock(&link.frames).get(&session_id.0).cloned();
        if let Some(slot) = slot {
            slot.push(event.params);
        }
    }
}

async fn watch_detaches(link: Arc<Link>, mut events: broadcast::Receiver<Arc<CdpEvent>>) {
    loop {
        let event = tokio::select! {
            () = link.broken.cancelled() => {
                link.close_all_frames();
                return;
            }
            event = events.recv() => event,
        };
        match event {
            Ok(event) if event.method == "Target.detachedFromTarget" => {
                let session_id = event.params.get("sessionId").and_then(Value::as_str);
                if let Some(id) = session_id {
                    link.close_frames(id);
                    if let Some(token) = lock(&link.detached).remove(id) {
                        token.cancel();
                    }
                }
            }
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => {
                link.close_all_frames();
                link.broken.cancel();
                return;
            }
        }
    }
}

async fn watchdog(link: Arc<Link>) {
    let mut tick = tokio::time::interval(WATCHDOG_INTERVAL);
    loop {
        tokio::select! {
            () = link.broken.cancelled() => return,
            _ = tick.tick() => {}
        }
        if !link.cdp.is_connected() || link.cdp.connection_epoch() != link.epoch {
            link.close_all_frames();
            link.broken.cancel();
            return;
        }
    }
}

/// A poisoned map only means another task panicked mid-insert; the map itself is still usable.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}


#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn frame_slot_drops_oldest_at_capacity_and_counts_it() {
        let stats = Arc::new(FrameStats::default());
        let slot = FrameSlot::with_limits(Arc::clone(&stats), 2, 0);
        slot.push(json!({ "n": 1 }));
        slot.push(json!({ "n": 2 }));
        slot.push(json!({ "n": 3 }));
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 1);
        assert_eq!(stats.queued_frames.load(Ordering::Relaxed), 2);
        let first = slot.recv().await.unwrap();
        let second = slot.recv().await.unwrap();
        assert_eq!(first["n"], 2);
        assert_eq!(second["n"], 3);
        assert_eq!(stats.queued_frames.load(Ordering::Relaxed), 0);
        assert_eq!(stats.queued_bytes.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn frame_slot_bound_bytes_and_close_clean_up_stats() {
        let stats = Arc::new(FrameStats::default());
        let slot = FrameSlot::with_limits(Arc::clone(&stats), 8, 64);
        slot.push(json!({ "data": "a".repeat(30) }));
        slot.push(json!({ "data": "b".repeat(30) }));
        let bytes_before = stats.queued_bytes.load(Ordering::Relaxed);
        assert!(bytes_before <= 64 || stats.queued_frames.load(Ordering::Relaxed) == 1);
        slot.push(json!({ "data": "c".repeat(30) }));
        assert!(stats.queued_bytes.load(Ordering::Relaxed) <= 64);
        assert!(stats.dropped.load(Ordering::Relaxed) >= 1);
        // A single frame over the whole stream budget is refused without retaining it.
        slot.push(json!({ "data": "z".repeat(200) }));
        assert!(stats.dropped.load(Ordering::Relaxed) >= 2);
        assert!(stats.queued_bytes.load(Ordering::Relaxed) <= 64);
        slot.close();
        assert_eq!(stats.queued_frames.load(Ordering::Relaxed), 0);
        assert_eq!(stats.queued_bytes.load(Ordering::Relaxed), 0);
        assert!(slot.recv().await.is_none());
    }
}
