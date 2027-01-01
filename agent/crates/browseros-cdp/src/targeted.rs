//! Event methods taken on dedicated channels instead of the client's shared broadcast ring.
//!
//! A consumer takes a method here for one of two reasons. The event may be large and frequent
//! (`Page.screencastFrame`), so it should be freed once read instead of holding a slot in the
//! broadcast ring. Or the consumer must not lose one to the ring's lag semantics.
//!
//! **Every subscriber of a method gets each of its events.** Independent features read the same
//! method, so each gets its own copy. A subscriber must not steal an event from another feature;
//! dropping one receiver leaves the others subscribed.
//!
//! **While a method has a live subscriber, the broadcast does not carry it.** A reader of such a
//! method has to subscribe here too; filtering the broadcast for it reads nothing. Once every
//! receiver of the method is dropped, the broadcast carries it again.
//!
//! **Each method counts the events it handed to subscribers.** A reader that numbers what its
//! receiver took ([`TargetedEvents::subscribe_counted`]) can tell, from the count read after a
//! command's reply, when it has seen every event of the method that came before that reply.
//!
//! Two receiver flavours share the router. [`TargetedEvents::subscribe`] keeps the original
//! unbounded channel for compatibility with existing transports and test doubles.
//! [`TargetedEvents::subscribe_bounded`] returns a [`TargetedReceiver`] whose queue is capped by
//! event count and approximate payload bytes (per subscriber and across the router). When a
//! bounded subscriber cannot keep up, it is closed and its receiver observes a typed
//! [`TargetedRecvError::Lagged`] with the number of dropped events before [`TargetedRecvError::Closed`],
//! so the reader loop never blocks and memory never grows past the configured budget. An event
//! that no live subscriber accepts because one lagged is still counted as delivered to the
//! method's targeted route (it does not fall back to the broadcast while a subscriber existed),
//! so the lag count stays aligned with [`TargetedEvents::delivered`].

use crate::{CdpEvent, limits::CdpLimits};
use std::{
    collections::{HashMap, VecDeque},
    fmt,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};
use tokio::sync::{Notify, mpsc};

/// Events queued for one bounded targeted subscriber before it is closed as lagged.
pub const DEFAULT_TARGETED_QUEUE_EVENTS: usize = 256;
/// Approximate payload bytes queued for one bounded targeted subscriber.
pub const DEFAULT_TARGETED_QUEUE_BYTES: usize = 8 * 1024 * 1024;
/// Approximate payload bytes queued across every bounded targeted subscriber.
pub const DEFAULT_TARGETED_TOTAL_BYTES: usize = 64 * 1024 * 1024;

/// Why a bounded subscriber was dropped, as counts for metrics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TargetedDropReasons {
    pub events_cap: u64,
    pub bytes_cap: u64,
    pub global_cap: u64,
}

/// A snapshot of the targeted router's retained queues and drops.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TargetedStats {
    /// Live subscribers of both kinds (legacy unbounded and bounded).
    pub subscribers: usize,
    pub bounded_subscribers: usize,
    /// Events currently queued in bounded subscriber queues.
    pub queued_events: usize,
    /// Approximate payload bytes currently queued in bounded subscriber queues.
    pub queued_bytes: usize,
    /// Bounded subscribers closed because their queue could not accept the next event.
    pub dropped_subscribers: u64,
    /// Events lost from bounded subscriber queues (queued events discarded at close plus the
    /// event that overflowed the queue).
    pub dropped_events: u64,
    /// Approximate payload bytes of the dropped events.
    pub dropped_bytes: u64,
    pub drop_reasons: TargetedDropReasons,
}

/// The result of receiving from a [`TargetedReceiver`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetedRecvError {
    /// The subscriber was closed because its bounded queue could not keep up. `dropped` is the
    /// number of events it did not receive (queued events discarded plus the overflow event).
    /// The next receive returns [`TargetedRecvError::Closed`].
    Lagged { dropped: u64 },
    /// The subscription is over: the client is gone or the queue was closed.
    Closed,
}

/// The result of a non-blocking receive from a [`TargetedReceiver`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetedTryRecvError {
    Empty,
    Lagged { dropped: u64 },
    Closed,
}

/// A targeted event subscriber returned by [`TargetedEvents::subscribe_bounded`]. It may wrap
/// the bounded queue or, for transports that opt out with `targeted_bounded = false`, a legacy
/// unbounded channel, so callers handle both through one typed interface.
pub struct TargetedReceiver {
    inner: ReceiverInner,
}

enum ReceiverInner {
    Legacy(Option<mpsc::UnboundedReceiver<CdpEvent>>),
    Bounded(Arc<BoundedQueue>),
}

impl fmt::Debug for TargetedReceiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TargetedReceiver")
            .field("bounded", &matches!(self.inner, ReceiverInner::Bounded(_)))
            .finish()
    }
}

impl TargetedReceiver {
    /// Wraps a legacy unbounded receiver so transports that keep the old channel can still
    /// satisfy the bounded interface (no budget applies to this variant).
    #[must_use]
    pub fn legacy(receiver: mpsc::UnboundedReceiver<CdpEvent>) -> Self {
        Self {
            inner: ReceiverInner::Legacy(Some(receiver)),
        }
    }

    fn bounded(queue: Arc<BoundedQueue>) -> Self {
        Self {
            inner: ReceiverInner::Bounded(queue),
        }
    }

    /// The next event of the method, or a typed lag/close signal.
    pub async fn recv(&mut self) -> Result<CdpEvent, TargetedRecvError> {
        match &mut self.inner {
            ReceiverInner::Legacy(receiver) => match receiver {
                Some(receiver) => receiver.recv().await.ok_or(TargetedRecvError::Closed),
                None => Err(TargetedRecvError::Closed),
            },
            ReceiverInner::Bounded(queue) => queue.recv().await,
        }
    }

    /// Non-blocking receive, for tests and callers draining after a fence.
    pub fn try_recv(&mut self) -> Result<CdpEvent, TargetedTryRecvError> {
        match &mut self.inner {
            ReceiverInner::Legacy(receiver) => match receiver {
                Some(receiver) => match receiver.try_recv() {
                    Ok(event) => Ok(event),
                    Err(mpsc::error::TryRecvError::Empty) => Err(TargetedTryRecvError::Empty),
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        Err(TargetedTryRecvError::Closed)
                    }
                },
                None => Err(TargetedTryRecvError::Closed),
            },
            ReceiverInner::Bounded(queue) => queue.try_recv(),
        }
    }
}

impl Drop for TargetedReceiver {
    fn drop(&mut self) {
        if let ReceiverInner::Bounded(queue) = &self.inner {
            queue.receiver_dropped();
        }
    }
}

/// Approximate serialized payload size of one event. Used for queue and broadcast accounting,
/// where an exact serialization per event would cost more than the memory it measures and add a
/// second allocation of every payload. The estimate is the event method/session plus the JSON
/// value sizes (strings, keys, array/object punctuation and per-node overhead) with a small
/// envelope allowance.
#[must_use]
pub(crate) fn event_bytes(event: &CdpEvent) -> usize {
    let mut size = event.method.len().saturating_add(64).saturating_add(
        event
            .session_id
            .as_ref()
            .map_or(0, |id| id.as_str().len() + 16),
    );
    size = size.saturating_add(value_bytes(&event.params));
    size
}

fn value_bytes(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::Null => 4,
        serde_json::Value::Bool(_) => 5,
        serde_json::Value::Number(_) => 8,
        serde_json::Value::String(text) => text.len().saturating_add(2),
        serde_json::Value::Array(items) => items
            .iter()
            .fold(2_usize.saturating_add(items.len()), |acc, item| {
                acc.saturating_add(value_bytes(item))
            }),
        serde_json::Value::Object(map) => {
            map.iter()
                .fold(2_usize.saturating_add(map.len()), |acc, (key, value)| {
                    acc.saturating_add(key.len())
                        .saturating_add(3)
                        .saturating_add(value_bytes(value))
                })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DropReason {
    EventsCap,
    BytesCap,
    GlobalCap,
}

#[derive(Debug, Default)]
struct Accounting {
    queued_events: AtomicUsize,
    queued_bytes: AtomicUsize,
    dropped_subscribers: AtomicU64,
    dropped_events: AtomicU64,
    dropped_bytes: AtomicU64,
    events_cap: AtomicU64,
    bytes_cap: AtomicU64,
    global_cap: AtomicU64,
}

#[derive(Debug, Clone, Copy)]
struct QueueLimits {
    events: usize,
    bytes: usize,
    total_bytes: usize,
}

struct QueueState {
    events: VecDeque<(CdpEvent, usize)>,
    bytes: usize,
    lagged: Option<u64>,
    closed: bool,
    receiver_dropped: bool,
}

struct BoundedQueue {
    limits: QueueLimits,
    accounting: Arc<Accounting>,
    state: Mutex<QueueState>,
    wake: Notify,
}

impl fmt::Debug for BoundedQueue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        f.debug_struct("BoundedQueue")
            .field("queued", &state.events.len())
            .field("bytes", &state.bytes)
            .field("closed", &state.closed)
            .finish()
    }
}

impl BoundedQueue {
    fn new(accounting: Arc<Accounting>, limits: QueueLimits) -> Arc<Self> {
        Arc::new(Self {
            limits,
            accounting,
            state: Mutex::new(QueueState {
                events: VecDeque::new(),
                bytes: 0,
                lagged: None,
                closed: false,
                receiver_dropped: false,
            }),
            wake: Notify::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, QueueState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_gone(&self) -> bool {
        let state = self.lock();
        state.closed || state.receiver_dropped || state.lagged.is_some()
    }

    /// Queues one event, or closes the subscriber as lagged when a cap would be exceeded. On a
    /// closed queue or overflow the event is handed back so the router can offer it to the
    /// broadcast if no other subscriber took it.
    fn push(&self, event: CdpEvent, bytes: usize) -> Result<(), (CdpEvent, Option<DropReason>)> {
        let mut state = self.lock();
        if state.closed || state.receiver_dropped || state.lagged.is_some() {
            return Err((event, None));
        }
        let reason = if self.limits.events > 0 && state.events.len() >= self.limits.events {
            Some(DropReason::EventsCap)
        } else if self.limits.bytes > 0 && state.bytes.saturating_add(bytes) > self.limits.bytes {
            Some(DropReason::BytesCap)
        } else if self.limits.total_bytes > 0
            && self
                .accounting
                .queued_bytes
                .load(Ordering::Acquire)
                .saturating_add(bytes)
                > self.limits.total_bytes
        {
            Some(DropReason::GlobalCap)
        } else {
            None
        };
        if let Some(reason) = reason {
            let queued_events = state.events.len() as u64;
            let queued_bytes = state.bytes as u64;
            let dropped_events = queued_events.saturating_add(1);
            let dropped_bytes = queued_bytes.saturating_add(bytes as u64);
            state.events.clear();
            self.accounting
                .queued_events
                .fetch_sub(queued_events as usize, Ordering::AcqRel);
            self.accounting
                .queued_bytes
                .fetch_sub(queued_bytes as usize, Ordering::AcqRel);
            state.bytes = 0;
            state.lagged = Some(dropped_events);
            state.closed = true;
            self.accounting
                .dropped_subscribers
                .fetch_add(1, Ordering::Relaxed);
            self.accounting
                .dropped_events
                .fetch_add(dropped_events, Ordering::Relaxed);
            self.accounting
                .dropped_bytes
                .fetch_add(dropped_bytes, Ordering::Relaxed);
            match reason {
                DropReason::EventsCap => &self.accounting.events_cap,
                DropReason::BytesCap => &self.accounting.bytes_cap,
                DropReason::GlobalCap => &self.accounting.global_cap,
            }
            .fetch_add(1, Ordering::Relaxed);
            self.wake.notify_one();
            return Err((event, Some(reason)));
        }
        state.events.push_back((event, bytes));
        state.bytes = state.bytes.saturating_add(bytes);
        self.accounting.queued_events.fetch_add(1, Ordering::AcqRel);
        self.accounting
            .queued_bytes
            .fetch_add(bytes, Ordering::AcqRel);
        self.wake.notify_one();
        Ok(())
    }

    fn pop_front(&self, state: &mut QueueState) -> Option<CdpEvent> {
        let (event, bytes) = state.events.pop_front()?;
        state.bytes = state.bytes.saturating_sub(bytes);
        self.accounting.queued_events.fetch_sub(1, Ordering::AcqRel);
        self.accounting
            .queued_bytes
            .fetch_sub(bytes, Ordering::AcqRel);
        Some(event)
    }

    async fn recv(&self) -> Result<CdpEvent, TargetedRecvError> {
        loop {
            let notified = self.wake.notified();
            {
                let mut state = self.lock();
                if let Some(event) = self.pop_front(&mut state) {
                    return Ok(event);
                }
                if let Some(dropped) = state.lagged.take() {
                    return Err(TargetedRecvError::Lagged { dropped });
                }
                if state.closed || state.receiver_dropped {
                    return Err(TargetedRecvError::Closed);
                }
            }
            notified.await;
        }
    }

    fn try_recv(&self) -> Result<CdpEvent, TargetedTryRecvError> {
        let mut state = self.lock();
        if let Some(event) = self.pop_front(&mut state) {
            return Ok(event);
        }
        if let Some(dropped) = state.lagged.take() {
            return Err(TargetedTryRecvError::Lagged { dropped });
        }
        if state.closed || state.receiver_dropped {
            return Err(TargetedTryRecvError::Closed);
        }
        Err(TargetedTryRecvError::Empty)
    }

    fn receiver_dropped(&self) {
        let mut state = self.lock();
        state.receiver_dropped = true;
        state.closed = true;
        let queued_events = state.events.len();
        let queued_bytes = state.bytes;
        state.events.clear();
        state.bytes = 0;
        self.accounting
            .queued_events
            .fetch_sub(queued_events, Ordering::AcqRel);
        self.accounting
            .queued_bytes
            .fetch_sub(queued_bytes, Ordering::AcqRel);
        state.lagged = None;
    }

    /// The router is gone: the receiver drains whatever is already queued, then observes close.
    fn sender_dropped(&self) {
        let mut state = self.lock();
        state.closed = true;
        drop(state);
        self.wake.notify_one();
    }
}

/// The sender half of one bounded subscriber, stored in [`TargetedEvents`]. Dropping it closes
/// the receiver after its queued events drain.
struct BoundedSender {
    queue: Arc<BoundedQueue>,
}

impl fmt::Debug for BoundedSender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("BoundedSender").field(&self.queue).finish()
    }
}

impl Drop for BoundedSender {
    fn drop(&mut self) {
        self.queue.sender_dropped();
    }
}

enum Subscriber {
    Legacy(mpsc::UnboundedSender<CdpEvent>),
    Bounded(BoundedSender),
    /// Test-only stand-in for a receiver that closes after the `retain` prune and before
    /// `send` acquires its queue lock.
    #[cfg(test)]
    ClosedDuringSend,
}

impl Subscriber {
    fn is_gone(&self) -> bool {
        match self {
            Self::Legacy(sender) => sender.is_closed(),
            Self::Bounded(sender) => sender.queue.is_gone(),
            #[cfg(test)]
            Self::ClosedDuringSend => false,
        }
    }

    #[allow(clippy::result_large_err)]
    fn send(&self, event: CdpEvent, bytes: usize) -> Result<(), (CdpEvent, Option<DropReason>)> {
        match self {
            Self::Legacy(sender) => sender.send(event).map_err(|error| (error.0, None)),
            Self::Bounded(sender) => sender.queue.push(event, bytes),
            #[cfg(test)]
            Self::ClosedDuringSend => Err((event, None)),
        }
    }
}

/// Each method's subscribers, oldest first.
type Subscribers = HashMap<String, Vec<Subscriber>>;

/// The subscribers and each method's count of events they took, under one lock, so a counted
/// subscription and its base come together.
struct Routes {
    subscribers: Subscribers,
    delivered: HashMap<String, u64>,
    dropped_by_method: HashMap<String, TargetedDropReasons>,
}

/// The targeted subscribers of one connection's event methods. [`crate::CdpClient`] routes
/// every event through [`Self::deliver`] before its broadcast; test transports that do the same
/// route events exactly as a browser connection does.
pub struct TargetedEvents {
    limits: QueueLimits,
    accounting: Arc<Accounting>,
    bounded_enabled: bool,
    routes: Mutex<Routes>,
}

impl fmt::Debug for TargetedEvents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TargetedEvents")
            .field("stats", &self.stats())
            .finish()
    }
}

impl Default for TargetedEvents {
    fn default() -> Self {
        Self::new(CdpLimits::default())
    }
}

impl TargetedEvents {
    /// A router bounded by `limits`.
    #[must_use]
    pub fn new(limits: CdpLimits) -> Self {
        Self {
            limits: QueueLimits {
                events: limits.targeted_queue_events,
                bytes: limits.targeted_queue_bytes,
                total_bytes: limits.targeted_total_bytes,
            },
            accounting: Arc::new(Accounting::default()),
            bounded_enabled: limits.targeted_bounded,
            routes: Mutex::new(Routes {
                subscribers: HashMap::new(),
                delivered: HashMap::new(),
                dropped_by_method: HashMap::new(),
            }),
        }
    }

    /// Whether bounded subscriptions are enabled for this router.
    #[must_use]
    pub fn bounded_enabled(&self) -> bool {
        self.bounded_enabled
    }

    /// A new legacy subscriber of `method` on an unbounded channel. It gets every later event of
    /// that method until its receiver is dropped, alongside any other subscriber of the method.
    #[must_use]
    pub fn subscribe(&self, method: &str) -> mpsc::UnboundedReceiver<CdpEvent> {
        self.subscribe_counted(method).0
    }

    /// [`Self::subscribe`], with the count of `method`'s events subscribers took before this
    /// one existed, which it will never receive ([`Self::delivered`]).
    #[must_use]
    pub fn subscribe_counted(&self, method: &str) -> (mpsc::UnboundedReceiver<CdpEvent>, u64) {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut routes = self.routes();
        let before = routes.delivered.get(method).copied().unwrap_or(0);
        let senders = routes.subscribers.entry(method.to_owned()).or_default();
        // Subscribers that came and went with no event in between would otherwise pile up.
        senders.retain(|sender| !sender.is_gone());
        senders.push(Subscriber::Legacy(tx));
        (rx, before)
    }

    /// A new bounded subscriber of `method`. It gets later events of that method until its
    /// receiver is dropped or its queue overflows the configured event/byte budget, at which
    /// point it closes with a typed [`TargetedRecvError::Lagged`].
    #[must_use]
    pub fn subscribe_bounded(&self, method: &str) -> TargetedReceiver {
        self.subscribe_bounded_counted(method).0
    }

    /// [`Self::subscribe_bounded`], with the event count before this subscriber existed.
    #[must_use]
    pub fn subscribe_bounded_counted(&self, method: &str) -> (TargetedReceiver, u64) {
        if !self.bounded_enabled {
            let (receiver, before) = self.subscribe_counted(method);
            return (TargetedReceiver::legacy(receiver), before);
        }
        let queue = BoundedQueue::new(Arc::clone(&self.accounting), self.limits.clone());
        let mut routes = self.routes();
        let before = routes.delivered.get(method).copied().unwrap_or(0);
        let senders = routes.subscribers.entry(method.to_owned()).or_default();
        senders.retain(|sender| !sender.is_gone());
        senders.push(Subscriber::Bounded(BoundedSender {
            queue: Arc::clone(&queue),
        }));
        (TargetedReceiver::bounded(queue), before)
    }

    /// How many of `method`'s events subscribers took, ever. Each counts once however many
    /// subscribers got it; one the broadcast carried instead is not counted.
    #[must_use]
    pub fn delivered(&self, method: &str) -> u64 {
        self.routes().delivered.get(method).copied().unwrap_or(0)
    }

    /// How many bounded subscribers of `method` were dropped for each reason.
    #[must_use]
    pub fn dropped_for(&self, method: &str) -> TargetedDropReasons {
        self.routes()
            .dropped_by_method
            .get(method)
            .copied()
            .unwrap_or_default()
    }

    /// A snapshot of retained bounded queues and drop counters.
    #[must_use]
    pub fn stats(&self) -> TargetedStats {
        let routes = self.routes();
        let (mut subscribers, mut bounded_subscribers) = (0, 0);
        for senders in routes.subscribers.values() {
            for sender in senders {
                if sender.is_gone() {
                    continue;
                }
                subscribers += 1;
                if matches!(sender, Subscriber::Bounded(_)) {
                    bounded_subscribers += 1;
                }
            }
        }
        let account = &self.accounting;
        TargetedStats {
            subscribers,
            bounded_subscribers,
            queued_events: account.queued_events.load(Ordering::Acquire),
            queued_bytes: account.queued_bytes.load(Ordering::Acquire),
            dropped_subscribers: account.dropped_subscribers.load(Ordering::Relaxed),
            dropped_events: account.dropped_events.load(Ordering::Relaxed),
            dropped_bytes: account.dropped_bytes.load(Ordering::Relaxed),
            drop_reasons: TargetedDropReasons {
                events_cap: account.events_cap.load(Ordering::Relaxed),
                bytes_cap: account.bytes_cap.load(Ordering::Relaxed),
                global_cap: account.global_cap.load(Ordering::Relaxed),
            },
        }
    }

    /// Hands `event` to every live subscriber of its method and forgets those whose receiver is
    /// gone. Gives the event back when no subscriber took it, for the caller to broadcast.
    pub fn deliver(&self, event: CdpEvent) -> Option<CdpEvent> {
        let bytes = event_bytes(&event);
        self.deliver_sized(event, bytes)
    }

    /// [`Self::deliver`] with the approximate payload bytes already computed by the caller.
    pub(crate) fn deliver_sized(&self, event: CdpEvent, bytes: usize) -> Option<CdpEvent> {
        let mut routes = self.routes();
        let Routes {
            subscribers,
            delivered,
            dropped_by_method,
        } = &mut *routes;
        let method = event.method.clone();
        let Some(senders) = subscribers.get_mut(&event.method) else {
            return Some(event);
        };
        senders.retain(|sender| !sender.is_gone());
        if senders.is_empty() {
            subscribers.remove(&event.method);
            return Some(event);
        }
        let last = senders.len() - 1;
        let mut event = Some(event);
        let mut taken = false;
        let mut lagged_refusal = false;
        for (index, sender) in senders.iter().enumerate() {
            let outgoing = if index == last {
                event.take().expect("last subscriber still holds the event")
            } else {
                event
                    .as_ref()
                    .expect("event stays owned until the last subscriber")
                    .clone()
            };
            match sender.send(outgoing, bytes) {
                Ok(()) => taken = true,
                Err((returned, reason)) => {
                    if let Some(reason) = reason {
                        lagged_refusal = true;
                        let drops = dropped_by_method.entry(method.clone()).or_default();
                        match reason {
                            DropReason::EventsCap => drops.events_cap += 1,
                            DropReason::BytesCap => drops.bytes_cap += 1,
                            DropReason::GlobalCap => drops.global_cap += 1,
                        }
                    }
                    if index == last {
                        event = Some(returned);
                    }
                }
            }
        }
        if senders.is_empty() {
            subscribers.remove(&method);
        }
        // A closed receiver is gone, not lagged: when no live subscriber took the event, hand
        // it back to the broadcast instead of silently discarding it. A lagged refusal stays
        // dropped and counted as delivered so the subscriber's drop count remains aligned with
        // `delivered`, keeping the target watcher's progress fence from passing early or
        // stalling after resubscribing.
        if !taken {
            if !lagged_refusal {
                debug_assert!(
                    event.is_some(),
                    "the last subscriber returns a refused event to the router"
                );
                return event;
            }
            drop(event);
        }
        *delivered.entry(method).or_default() += 1;
        None
    }

    /// Never held across an await. A panic while it was held cannot leave the map half-updated,
    /// so a poisoned lock is still usable.
    fn routes(&self) -> MutexGuard<'_, Routes> {
        self.routes.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Subscriber, TargetedEvents, TargetedRecvError, TargetedTryRecvError, event_bytes};
    use crate::CdpEvent;

    const CALLED: &str = "Runtime.bindingCalled";

    fn called() -> CdpEvent {
        CdpEvent {
            method: CALLED.to_owned(),
            params: json!({}),
            session_id: None,
        }
    }

    fn sized(value: usize) -> CdpEvent {
        CdpEvent {
            method: CALLED.to_owned(),
            params: json!({ "value": "x".repeat(value) }),
            session_id: None,
        }
    }

    #[test]
    fn tests_that_a_counted_subscription_starts_after_the_events_subscribers_took() {
        let routes = TargetedEvents::default();
        assert!(
            routes.deliver(called()).is_some(),
            "with no subscriber the broadcast carries it, and the method counts nothing"
        );
        let (mut first, before) = routes.subscribe_counted(CALLED);
        assert_eq!(before, 0);
        assert!(routes.deliver(called()).is_none());
        let (mut second, before) = routes.subscribe_counted(CALLED);
        assert_eq!(before, 1, "the event the first subscriber took");
        assert!(routes.deliver(called()).is_none());
        assert_eq!(
            routes.delivered(CALLED),
            2,
            "one count per event, however many subscribers got it"
        );
        assert!(first.try_recv().is_ok() && first.try_recv().is_ok());
        assert!(second.try_recv().is_ok() && second.try_recv().is_err());
        assert_eq!(routes.delivered("Page.screencastFrame"), 0);
    }

    #[test]
    fn a_receiver_closed_during_delivery_returns_the_event_to_the_broadcast() {
        let routes = TargetedEvents::default();
        {
            let mut state = routes.routes();
            state
                .subscribers
                .insert(CALLED.to_owned(), vec![Subscriber::ClosedDuringSend]);
        }
        let returned = routes.deliver(called());
        assert!(
            returned.is_some(),
            "a closed receiver must hand the event back to the broadcast"
        );
        assert_eq!(
            routes.delivered(CALLED),
            0,
            "an event the broadcast carries instead is not counted as delivered"
        );
    }

    #[test]
    fn bounded_subscribers_receive_until_and_past_their_budget() {
        let limits = default_limits();
        let routes = TargetedEvents::new(limits);
        let (mut first, before) = routes.subscribe_bounded_counted(CALLED);
        assert_eq!(before, 0);
        let (mut second, _) = routes.subscribe_bounded_counted(CALLED);
        assert!(routes.deliver(called()).is_none());
        assert_eq!(routes.delivered(CALLED), 1);
        assert!(first.try_recv().is_ok());
        assert!(second.try_recv().is_ok());
        assert_eq!(first.try_recv(), Err(TargetedTryRecvError::Empty));
        let stats = routes.stats();
        assert_eq!(stats.bounded_subscribers, 2);
        assert_eq!(stats.queued_events, 0);
        assert_eq!(stats.dropped_subscribers, 0);
        assert!(event_bytes(&called()) >= 64);
    }

    #[tokio::test]
    async fn a_slow_bounded_subscriber_is_closed_with_a_typed_lag_signal() {
        let mut limits = default_limits();
        limits.targeted_queue_events = 3;
        limits.targeted_total_bytes = 1024 * 1024;
        let routes = TargetedEvents::new(limits);
        let mut slow = routes.subscribe_bounded(CALLED);
        let mut fast = routes.subscribe_bounded(CALLED);
        for value in 0..5_u64 {
            let event = sized(32);
            assert!(routes.deliver(event).is_none());
            let got = fast
                .try_recv()
                .unwrap_or_else(|err| panic!("fast subscriber missed event {value}: {err:?}"));
            assert_eq!(got.method, CALLED);
        }
        assert_eq!(
            slow.try_recv(),
            Err(TargetedTryRecvError::Lagged { dropped: 4 }),
            "the 3 queued events were discarded and the 4th was refused"
        );
        assert_eq!(slow.try_recv(), Err(TargetedTryRecvError::Closed));
        assert_eq!(
            slow.recv().await,
            Err(TargetedRecvError::Closed),
            "typed close stays closed"
        );
        let stats = routes.stats();
        assert_eq!(stats.dropped_subscribers, 1);
        assert_eq!(stats.queued_events, 0);
        assert_eq!(stats.queued_bytes, 0);
        assert_eq!(stats.drop_reasons.events_cap, 1);
        assert_eq!(stats.dropped_events, 4);
        assert_eq!(routes.dropped_for(CALLED).events_cap, 1);
        assert_eq!(routes.stats().bounded_subscribers, 1, "fast stays live");
    }

    #[tokio::test]
    async fn a_subscriber_over_its_byte_budget_is_closed_before_memory_grows() {
        let mut limits = default_limits();
        limits.targeted_queue_events = 64;
        // Each event of the chosen size is ~300 bytes; two fit in 700, the third does not.
        limits.targeted_queue_bytes = 700;
        limits.targeted_total_bytes = 1024 * 1024;
        let routes = TargetedEvents::new(limits);
        let mut slow = routes.subscribe_bounded(CALLED);
        let sized_event = sized(200);
        assert!(event_bytes(&sized_event) > 280);
        assert!(event_bytes(&sized_event) * 2 < 700);
        assert!(routes.deliver(sized_event.clone()).is_none());
        assert!(routes.deliver(sized_event.clone()).is_none());
        let stats = routes.stats();
        assert_eq!(stats.queued_events, 2);
        assert!(stats.queued_bytes <= 700);
        assert!(routes.deliver(sized_event).is_none());
        let stats = routes.stats();
        assert_eq!(stats.queued_events, 0, "overflow releases the queue");
        assert_eq!(stats.queued_bytes, 0);
        assert_eq!(
            slow.recv().await,
            Err(TargetedRecvError::Lagged { dropped: 3 })
        );
        assert_eq!(slow.recv().await, Err(TargetedRecvError::Closed));
        assert_eq!(routes.stats().drop_reasons.bytes_cap, 1);
    }

    #[tokio::test]
    async fn the_router_wide_byte_budget_closes_the_next_subscriber() {
        let mut limits = default_limits();
        limits.targeted_queue_events = 64;
        limits.targeted_queue_bytes = 1024 * 1024;
        // Each sized(300) event is just under 400 bytes: one fits, two copies do not.
        limits.targeted_total_bytes = 900;
        let routes = TargetedEvents::new(limits);
        let mut first = routes.subscribe_bounded(CALLED);
        let sized_event = sized(300);
        assert!(event_bytes(&sized_event) < 450);
        assert!(routes.deliver(sized_event.clone()).is_none());
        let after_one = routes.stats().queued_bytes;
        assert!(
            after_one * 2 <= 900 && after_one * 3 > 900,
            "two copies fit in the total, three do not"
        );
        let mut second = routes.subscribe_bounded(CALLED);
        // Fits in first's queue and in the router total, but the copy for second would push
        // the router-wide retained bytes past the total budget.
        assert!(routes.deliver(sized_event).is_none());
        let stats = routes.stats();
        assert!(stats.queued_bytes <= 900);
        assert_eq!(stats.drop_reasons.global_cap, 1);
        assert_eq!(stats.dropped_subscribers, 1);
        assert_eq!(routes.dropped_for(CALLED).global_cap, 1);
        assert_eq!(
            second.recv().await,
            Err(TargetedRecvError::Lagged { dropped: 1 })
        );
        assert_eq!(second.recv().await, Err(TargetedRecvError::Closed));
        // The first subscriber keeps its two events and stays live.
        assert!(first.try_recv().is_ok());
        assert!(first.try_recv().is_ok());
        assert_eq!(first.try_recv(), Err(TargetedTryRecvError::Empty));
    }

    #[test]
    fn disabling_bounded_mode_falls_back_to_the_legacy_channel() {
        let mut limits = default_limits();
        limits.targeted_bounded = false;
        let routes = TargetedEvents::new(limits);
        assert!(!routes.bounded_enabled());
        let mut receiver = routes.subscribe_bounded(CALLED);
        assert!(routes.deliver(called()).is_none());
        assert!(receiver.try_recv().is_ok());
        let stats = routes.stats();
        assert_eq!(stats.subscribers, 1);
        assert_eq!(stats.bounded_subscribers, 0);
    }

    #[test]
    fn closing_the_router_closes_bounded_receivers() {
        let routes = TargetedEvents::default();
        let mut receiver = routes.subscribe_bounded(CALLED);
        assert!(routes.deliver(called()).is_none());
        drop(routes);
        assert!(receiver.try_recv().is_ok());
        assert_eq!(receiver.try_recv(), Err(TargetedTryRecvError::Closed));
    }

    fn default_limits() -> crate::CdpLimits {
        crate::CdpLimits::default()
    }
}
