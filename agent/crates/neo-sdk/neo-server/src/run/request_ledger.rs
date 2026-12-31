//! `requestId` admission: a repeat never runs again.

use std::collections::{HashMap, VecDeque};
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use neo_http::TabsScope;
use neo_trace::{EpochMillis, RequestId, RunId, TaskId, TraceError, TraceSink, TraceStore};
use tokio::runtime::Handle;
#[cfg(test)]
use tokio::sync::{Notify, oneshot};
use tokio::time::Instant;

use super::{RunHandle, RunMeta, RunReply, Waiter};
use crate::config::Defaults;
use crate::dispatch::{ErrorCode, OperationError};

/// Decides whether a `run` call runs, so a host's repeat of a `requestId` never runs twice
/// (sdk-traces D14).
///
/// Memory answers first, for runs that are running (a repeat joins) and runs that ended within
/// `Defaults::REPLAY_WINDOW`. The store alone cannot: its writer commits in batches and its
/// request index is not unique, so a second run could be admitted before the first one's row
/// lands. Once the store shows a run's replay, memory keeps only a marker and the store
/// answers, which also covers runs from before a Neo restart. A store read error refuses the
/// call (`neo / trace_unavailable`) rather than risk running it twice.
///
/// Memory lets go of an ended run only once the store has shown it the run: the writer drops a
/// batch it could not commit, and a request whose start record was lost would otherwise run
/// again once its reply expired. Such a request stays as a marker for Neo's life, and
/// `LedgerLimits::max_unrecorded` of them stop new request ids rather than grow without bound.
///
/// The match is D14's: with a `taskId`, an earlier run of that task with the same `requestId`;
/// without one, any run with that `requestId`, except under the `task` tab scope, where only an
/// earlier run without a task matches, so a request with no task never replays the reply of a
/// run that was bound to a task's tabs ([`TaskMatch`]).
pub(crate) struct RequestLedger {
    store: TraceStore,
    trace: TraceSink,
    limits: LedgerLimits,
    /// One std lock, never held across an await.
    entries: Mutex<HashMap<RequestId, Vec<Entry>>>,
    /// Ended runs whose store confirmation is queued for the one background drainer.
    confirms: Mutex<ConfirmQueue>,
    /// Holds the next call between its memory miss and its store lookup, so tests can land
    /// another call's run in that gap.
    #[cfg(test)]
    store_lookup_pause: Mutex<Option<StoreLookupPause>>,
    /// Holds the next confirmation drain before it takes its batch, so tests can queue a
    /// deterministic burst behind one drainer.
    #[cfg(test)]
    confirm_pause: Mutex<Option<StoreLookupPause>>,
    /// Background confirmations still running, for tests that wait for them to drain.
    #[cfg(test)]
    pending_confirms: AtomicUsize,
    #[cfg(test)]
    confirm_idle: Notify,
    #[cfg(test)]
    confirm_flushes: AtomicUsize,
}

/// What the one background confirmation task has left to do.
#[derive(Default)]
struct ConfirmQueue {
    pending: VecDeque<(RequestId, RunId)>,
    running: bool,
}

/// The pause [`RequestLedger::pause_next_store_lookup`] sets: `reached` fires when a call is
/// held, `resume` lets it go on.
#[cfg(test)]
struct StoreLookupPause {
    reached: oneshot::Sender<()>,
    resume: oneshot::Receiver<()>,
}

/// How long memory answers for an ended run, and how many unrecorded requests it holds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LedgerLimits {
    /// `Defaults::REPLAY_WINDOW` in the app.
    pub(crate) replay_window: Duration,
    /// `Defaults::MAX_UNRECORDED_REQUESTS` in the app.
    pub(crate) max_unrecorded: usize,
}

impl Default for LedgerLimits {
    fn default() -> Self {
        Self {
            replay_window: Defaults::REPLAY_WINDOW,
            max_unrecorded: Defaults::MAX_UNRECORDED_REQUESTS,
        }
    }
}

/// One run of a request id, as memory knows it.
struct Entry {
    task: Option<TaskId>,
    run: RunId,
    state: EntryState,
    /// When a run that ended stops answering from memory; `None` while it runs.
    until: Option<Instant>,
}

enum EntryState {
    /// Running: a repeat joins it.
    Running(Arc<RunHandle>),
    /// Ended, and its replay is not in the store (not yet, its batch was lost, or it crashed):
    /// a repeat gets this reply until `until`. `recorded` once the store has shown the run,
    /// so that after `until` the store refuses a repeat and memory can let go.
    Finished {
        reply: Arc<RunReply>,
        recorded: bool,
    },
    /// Ended, and the store has the run: the store answers. Kept without the reply until the
    /// window ends, so a call whose own store lookup ran before this run's row landed still
    /// finds it here.
    Stored,
    /// Ended, its reply expired, and the store never showed the run: this marker is the only
    /// proof the request ran, so a repeat is refused, for Neo's life.
    Unrecorded,
}

/// What the store showed of an ended run.
enum Kept {
    /// Its replay: the store answers a repeat in full.
    Replay,
    /// Its row without a replay (the run crashed, or its end was lost): the store refuses a
    /// repeat as a duplicate.
    Row,
}

/// What admission decided.
pub(crate) enum Admission {
    /// Run it: the ticket holds the request id's place until the run's reply is out.
    Fresh(RunTicket),
    /// The same request is running: wait for its reply.
    Join(Waiter),
    /// The same request ended within the window: its reply, `id` included.
    Replay(Arc<RunReply>),
    /// The same request ended before the window: refused, naming that run.
    Duplicate(RunId),
    /// The store could not be read, so the call is refused rather than risk a second run.
    Unavailable(OperationError),
}

/// The right to run one call, held by its run task, which publishes the reply through it.
/// Every path publishes: `finish` after the run, `release` for a call refused before it ran,
/// and `Drop` (the run task unwound) a crashed reply, so waiters always get an answer and a
/// crashed request never runs a second time.
#[must_use]
pub(crate) struct RunTicket {
    handle: Arc<RunHandle>,
    /// `None` without a `requestId`: nothing to remember.
    place: Option<Place>,
    published: bool,
}

/// A request id's entry in the ledger.
struct Place {
    ledger: Arc<RequestLedger>,
    request: RequestId,
}

/// A memory hit.
enum Found {
    Answer(Admission),
    /// Ended and flushed: the store has its replay.
    Stored(RunId),
}

/// How many ended runs one confirmation batch may query at once. The trace store's SQLite pool
/// has four connections, so the pool itself bounds the parallel reads; this cap only keeps a
/// large wave from holding a future per run.
const CONFIRM_READS: usize = 16;

/// Resets the drainer's `running` flag if the background task unwinds, and starts a successor
/// for anything queued behind it. Disarmed on the normal empty-queue exit.
struct DrainGuard {
    ledger: Arc<RequestLedger>,
    armed: bool,
}

impl Drop for DrainGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut confirms = self.ledger.confirm_lock();
        confirms.running = false;
        if confirms.pending.is_empty() {
            return;
        }
        let Ok(runtime) = Handle::try_current() else {
            return;
        };
        confirms.running = true;
        let ledger = Arc::clone(&self.ledger);
        drop(confirms);
        runtime.spawn(async move { ledger.drain_confirmations().await });
    }
}

impl RequestLedger {
    /// The ledger over the process's one trace store and writer.
    #[must_use]
    pub(crate) fn new(store: TraceStore, trace: TraceSink, limits: LedgerLimits) -> Arc<Self> {
        Arc::new(Self {
            store,
            trace,
            limits,
            entries: Mutex::default(),
            confirms: Mutex::default(),
            #[cfg(test)]
            store_lookup_pause: Mutex::default(),
            #[cfg(test)]
            confirm_pause: Mutex::default(),
            #[cfg(test)]
            pending_confirms: AtomicUsize::new(0),
            #[cfg(test)]
            confirm_idle: Notify::new(),
            #[cfg(test)]
            confirm_flushes: AtomicUsize::new(0),
        })
    }

    /// Holds the next call that misses memory before its store lookup. Returns the signal that
    /// it is held and the sender that resumes it.
    #[cfg(test)]
    pub(crate) fn pause_next_store_lookup(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (reached, held) = oneshot::channel();
        let (resume, resumed) = oneshot::channel();
        *self
            .store_lookup_pause
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(StoreLookupPause {
            reached,
            resume: resumed,
        });
        (held, resume)
    }

    #[cfg(test)]
    async fn pause_if_asked(&self) {
        let pause = self
            .store_lookup_pause
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(pause) = pause {
            let _held = pause.reached.send(());
            let _resumed = pause.resume.await;
        }
    }

    /// Holds the next confirmation drain before it takes its queue. Returns the reached signal
    /// and the sender that resumes it, as [`Self::pause_next_store_lookup`].
    #[cfg(test)]
    pub(crate) fn pause_next_confirmation(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (reached, held) = oneshot::channel();
        let (resume, resumed) = oneshot::channel();
        *self
            .confirm_pause
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(StoreLookupPause {
            reached,
            resume: resumed,
        });
        (held, resume)
    }

    #[cfg(test)]
    async fn pause_confirm_if_asked(&self) {
        let pause = self
            .confirm_pause
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(pause) = pause {
            let _held = pause.reached.send(());
            let _resumed = pause.resume.await;
        }
    }

    /// Admits one call, which becomes run `handle` if it runs. `scope` is the tab scope setting
    /// as this call read it: it decides what a request without a task may repeat.
    pub(crate) async fn admit(
        self: &Arc<Self>,
        meta: &RunMeta,
        handle: &Arc<RunHandle>,
        scope: TabsScope,
    ) -> Admission {
        let Some(request) = meta.request_id.as_ref() else {
            return Admission::Fresh(RunTicket::untracked(handle));
        };
        let task = meta.task_id.as_ref();
        let matched = TaskMatch::of(task, scope);
        // 1. Memory, for running and recent runs.
        if let Some(found) = self.find(request, matched) {
            return self.answer(found).await;
        }
        #[cfg(test)]
        self.pause_if_asked().await;
        // 2. The store, with no lock held: runs past memory's window, or from before a restart.
        let stored = match matched {
            TaskMatch::Of(task) => self.store.run_by_request(request, Some(task)).await,
            TaskMatch::Untasked => self.store.run_by_untasked_request(request).await,
            TaskMatch::Any => self.store.run_by_request(request, None).await,
        };
        match stored {
            Ok(Some(first)) => {
                // The row may be a run admitted after step 1 whose start committed during the
                // lookup. Memory still has it, running (the repeat joins it) or just ended (it
                // replays); the store answers only for a run memory has let go of.
                let found = self
                    .find(request, matched)
                    .unwrap_or(Found::Stored(first.id));
                return self.answer(found).await;
            }
            Ok(None) => {}
            Err(error) => return Admission::Unavailable(unreadable(&error)),
        }
        // 3. Memory again, under the lock that claims the id: two concurrent first calls both
        //    passed step 2, and the second to get here finds the first one running.
        match self.claim(request, task, matched, handle) {
            Ok(ticket) => Admission::Fresh(ticket),
            Err(found) => self.answer(found).await,
        }
    }

    fn find(&self, request: &RequestId, matched: TaskMatch<'_>) -> Option<Found> {
        let mut entries = self.lock();
        prune(&mut entries, Instant::now());
        find_in(&entries, request, matched)
    }

    /// Records `handle` as running `request`, unless a match got there first.
    fn claim(
        self: &Arc<Self>,
        request: &RequestId,
        task: Option<&TaskId>,
        matched: TaskMatch<'_>,
        handle: &Arc<RunHandle>,
    ) -> Result<RunTicket, Found> {
        let mut entries = self.lock();
        let unrecorded = prune(&mut entries, Instant::now());
        if let Some(found) = find_in(&entries, request, matched) {
            return Err(found);
        }
        if unrecorded >= self.limits.max_unrecorded {
            return Err(Found::Answer(Admission::Unavailable(too_many_unrecorded(
                unrecorded,
            ))));
        }
        entries.entry(request.clone()).or_default().push(Entry {
            task: task.cloned(),
            run: handle.id(),
            state: EntryState::Running(Arc::clone(handle)),
            until: None,
        });
        Ok(RunTicket {
            handle: Arc::clone(handle),
            place: Some(Place {
                ledger: Arc::clone(self),
                request: request.clone(),
            }),
            published: false,
        })
    }

    async fn answer(&self, found: Found) -> Admission {
        match found {
            Found::Answer(admission) => admission,
            Found::Stored(run) => self.stored(run).await,
        }
    }

    /// A run the store has: its replay within the window, else a duplicate naming it. A
    /// replay that no longer decodes (written by another Neo version) is a duplicate too.
    async fn stored(&self, run: RunId) -> Admission {
        match self.store.replay(run, EpochMillis::now()).await {
            Ok(Some(replay)) => match serde_json::from_value::<RunReply>(replay) {
                Ok(reply) => Admission::Replay(Arc::new(reply)),
                Err(error) => {
                    tracing::warn!(%error, %run, "a stored replay does not decode; refusing the repeat");
                    Admission::Duplicate(run)
                }
            },
            Ok(None) => Admission::Duplicate(run),
            Err(error) => Admission::Unavailable(unreadable(&error)),
        }
    }

    /// The run ended with `reply`, and its end record is on its way to the writer. Memory
    /// answers repeats with the reply until the store shows the run's replay, then the store
    /// does.
    fn ended(self: &Arc<Self>, request: &RequestId, run: RunId, reply: Arc<RunReply>) {
        {
            let mut entries = self.lock();
            if let Some(entry) = entry_of(&mut entries, request, run) {
                entry.state = EntryState::Finished {
                    reply,
                    recorded: false,
                };
                entry.until = Some(Instant::now() + self.limits.replay_window);
            }
        }
        // A ticket dropped while the runtime itself shuts down has no runtime to spawn on, and
        // `tokio::spawn` would panic inside that unwind. The process is ending; nothing to keep.
        let Ok(runtime) = Handle::try_current() else {
            return;
        };
        #[cfg(test)]
        self.pending_confirms.fetch_add(1, Ordering::SeqCst);
        let start = {
            let mut confirms = self.confirm_lock();
            confirms.pending.push_back((request.clone(), run));
            if confirms.running {
                false
            } else {
                confirms.running = true;
                true
            }
        };
        if !start {
            return;
        }
        let ledger = Arc::clone(self);
        runtime.spawn(async move { ledger.drain_confirmations().await });
    }

    fn confirm_lock(&self) -> MutexGuard<'_, ConfirmQueue> {
        self.confirms.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes every finished run waiting in the queue into one wave and hands that wave to its
    /// own flush+read task, so a burst shares one flush while a run that ends later starts its
    /// wave without waiting behind an earlier flush or its store reads.
    async fn drain_confirmations(self: &Arc<Self>) {
        let mut guard = DrainGuard {
            ledger: Arc::clone(self),
            armed: true,
        };
        loop {
            #[cfg(test)]
            self.pause_confirm_if_asked().await;
            let batch: Vec<(RequestId, RunId)> = {
                let mut confirms = self.confirm_lock();
                if confirms.pending.is_empty() {
                    confirms.running = false;
                    guard.armed = false;
                    return;
                }
                confirms.pending.drain(..).collect()
            };
            if let Ok(runtime) = Handle::try_current() {
                let ledger = Arc::clone(self);
                runtime.spawn(async move { ledger.confirm_batch(batch).await });
            } else {
                self.confirm_batch(batch).await;
            }
        }
    }

    async fn confirm_batch(&self, batch: Vec<(RequestId, RunId)>) {
        if let Err(error) = self.trace.flush().await {
            tracing::warn!(
                %error,
                runs = batch.len(),
                "the trace lost a batch; checking what it kept of the runs"
            );
        }
        #[cfg(test)]
        self.confirm_flushes.fetch_add(1, Ordering::SeqCst);
        self.apply_kept_batch(batch).await;
    }

    async fn apply_kept_batch(&self, batch: Vec<(RequestId, RunId)>) {
        let reads: Vec<(RequestId, RunId, Result<Option<Kept>, TraceError>)> =
            futures_util::stream::iter(batch)
                .map(|(request, run)| async move {
                    let kept = self.kept(run).await;
                    (request, run, kept)
                })
                .buffer_unordered(CONFIRM_READS)
                .collect()
                .await;
        for (request, run, kept) in reads {
            match kept {
                Ok(Some(kept)) => self.apply_kept(&request, run, kept),
                Ok(None) => {
                    tracing::warn!(%run, "the trace lost the run's start; memory refuses its requestId for Neo's life");
                }
                Err(error) => {
                    tracing::warn!(%error, %run, "the trace cannot show the run; memory refuses its requestId for Neo's life");
                }
            }
            #[cfg(test)]
            self.finish_confirmation();
        }
    }

    /// Lets memory rely on what the store showed of an ended run.
    fn apply_kept(&self, request: &RequestId, run: RunId, kept: Kept) {
        let mut entries = self.lock();
        let Some(entry) = entry_of(&mut entries, request, run) else {
            return;
        };
        match (kept, &mut entry.state) {
            (Kept::Replay, _) | (Kept::Row, EntryState::Unrecorded) => {
                entry.state = EntryState::Stored;
            }
            (Kept::Row, EntryState::Finished { recorded, .. }) => *recorded = true,
            (Kept::Row, EntryState::Running(_) | EntryState::Stored) => {}
        }
    }

    #[cfg(test)]
    fn finish_confirmation(&self) {
        if self.pending_confirms.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.confirm_idle.notify_waiters();
        }
    }

    /// Waits until every background confirmation queued so far has updated memory.
    #[cfg(test)]
    pub(crate) async fn wait_confirmations(&self) {
        loop {
            let idle = self.confirm_idle.notified();
            tokio::pin!(idle);
            idle.as_mut().enable();
            if self.pending_confirms.load(Ordering::SeqCst) == 0 {
                return;
            }
            idle.await;
        }
    }

    #[cfg(test)]
    pub(crate) fn confirm_flushes(&self) -> usize {
        self.confirm_flushes.load(Ordering::SeqCst)
    }

    async fn kept(&self, run: RunId) -> Result<Option<Kept>, TraceError> {
        if self.store.replay(run, EpochMillis::now()).await?.is_some() {
            return Ok(Some(Kept::Replay));
        }
        Ok(self.store.run_summary(run).await?.map(|_| Kept::Row))
    }

    /// A call refused before it ran: its id is free for the retry that should run.
    fn forget(&self, request: &RequestId, run: RunId) {
        let mut entries = self.lock();
        if let Some(runs) = entries.get_mut(request) {
            runs.retain(|entry| entry.run != run);
            if runs.is_empty() {
                entries.remove(request);
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<RequestId, Vec<Entry>>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl RunTicket {
    fn untracked(handle: &Arc<RunHandle>) -> Self {
        Self {
            handle: Arc::clone(handle),
            place: None,
            published: false,
        }
    }

    /// Publishes the run's reply: the waiters get it, and repeats within the window replay it.
    /// The run's end record must already be on its way to the writer.
    pub(crate) fn finish(mut self, reply: Arc<RunReply>) {
        self.published = true;
        self.handle.finish(Arc::clone(&reply));
        if let Some(place) = self.place.take() {
            place.ledger.ended(&place.request, self.handle.id(), reply);
        }
    }

    /// Publishes the reply of a call refused before it ran, and frees its request id: nothing
    /// ran, so a retry should.
    pub(crate) fn release(mut self, reply: Arc<RunReply>) {
        self.published = true;
        self.handle.finish(reply);
        if let Some(place) = self.place.take() {
            place.ledger.forget(&place.request, self.handle.id());
        }
    }
}

impl Drop for RunTicket {
    fn drop(&mut self) {
        if self.published {
            return;
        }
        // The run task unwound (its guard has recorded the run's end as a crash). Its ops may
        // have sent anything, so the request id answers with the crash, never with a new run.
        let crashed = Arc::new(self.handle.crashed());
        self.handle.finish(Arc::clone(&crashed));
        if let Some(place) = self.place.take() {
            place
                .ledger
                .ended(&place.request, self.handle.id(), crashed);
        }
    }
}

/// Which earlier runs with the same `requestId` a call may repeat.
#[derive(Clone, Copy, Debug)]
enum TaskMatch<'a> {
    /// The call carries this task: only that task's runs.
    Of(&'a TaskId),
    /// The call carries no task under the `task` tab scope: only runs without a task, so it
    /// never replays a reply a run bound to a task's tabs gave.
    Untasked,
    /// The call carries no task under the `browser` tab scope: any run, as before task scope.
    Any,
}

impl<'a> TaskMatch<'a> {
    fn of(task: Option<&'a TaskId>, scope: TabsScope) -> Self {
        match (task, scope) {
            (Some(task), _) => Self::Of(task),
            (None, TabsScope::Task) => Self::Untasked,
            (None, TabsScope::Browser) => Self::Any,
        }
    }

    fn admits(self, run_task: Option<&TaskId>) -> bool {
        match self {
            Self::Of(task) => run_task == Some(task),
            Self::Untasked => run_task.is_none(),
            Self::Any => true,
        }
    }
}

fn find_in(
    entries: &HashMap<RequestId, Vec<Entry>>,
    request: &RequestId,
    matched: TaskMatch<'_>,
) -> Option<Found> {
    // The earliest match, as the store's lookup returns the earliest run.
    let entry = entries
        .get(request)?
        .iter()
        .find(|entry| matched.admits(entry.task.as_ref()))?;
    Some(match &entry.state {
        EntryState::Running(handle) => Found::Answer(Admission::Join(handle.waiter())),
        EntryState::Finished { reply, .. } => Found::Answer(Admission::Replay(Arc::clone(reply))),
        EntryState::Stored => Found::Stored(entry.run),
        EntryState::Unrecorded => Found::Answer(Admission::Duplicate(entry.run)),
    })
}

fn entry_of<'a>(
    entries: &'a mut HashMap<RequestId, Vec<Entry>>,
    request: &RequestId,
    run: RunId,
) -> Option<&'a mut Entry> {
    entries
        .get_mut(request)?
        .iter_mut()
        .find(|entry| entry.run == run)
}

/// Lets go of the runs whose reply expired and that the store has, keeps an expired run the
/// store never showed as a marker without its reply, and counts those markers.
fn prune(entries: &mut HashMap<RequestId, Vec<Entry>>, now: Instant) -> usize {
    let mut unrecorded = 0;
    entries.retain(|_, runs| {
        runs.retain_mut(|entry| {
            if entry.until.is_some_and(|until| until <= now) {
                match entry.state {
                    EntryState::Finished {
                        recorded: false, ..
                    } => entry.state = EntryState::Unrecorded,
                    EntryState::Unrecorded => {}
                    EntryState::Running(_)
                    | EntryState::Finished { recorded: true, .. }
                    | EntryState::Stored => return false,
                }
            }
            if matches!(entry.state, EntryState::Unrecorded) {
                unrecorded += 1;
            }
            true
        });
        !runs.is_empty()
    });
    unrecorded
}

fn too_many_unrecorded(unrecorded: usize) -> OperationError {
    OperationError::neo(
        ErrorCode::TRACE_UNAVAILABLE,
        format_args!(
            "Neo's trace lost the records of {unrecorded} earlier requests, so it cannot promise \
             this requestId runs once; it did not run the call"
        ),
    )
}

fn unreadable(error: &TraceError) -> OperationError {
    OperationError::neo(
        ErrorCode::TRACE_UNAVAILABLE,
        format_args!(
            "Neo cannot read its trace to check this requestId, so it did not run the call: {error}"
        ),
    )
}
